//! Bringing a scan up to date after files changed, without scanning
//! everything again.
//!
//! Changes name folders. A folder whose own entries changed is listed again:
//! its files are read fresh, subfolders that are still there keep what the
//! scan found in them, and new subfolders are scanned whole. A folder marked
//! for a full rescan is scanned again whole. Everything else is copied from
//! the old tree. Sizes, counts and dates are added up again on the way, and
//! items moved to the bin drop out.
//!
//! Hard links: a file the old tree counted as another link's copy stays a
//! copy. New files are matched only with each other, so a new hard link to
//! a file elsewhere may be counted twice until the next full scan.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::scan::{self, Progress, RawDir, ScanError, Walk};
use crate::sys::{self, Kind};
use crate::tree::{self, NONE, Node, NodeId, Tree};
use crate::watch::Change;

/// How much of a folder to read again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mode {
    /// Its own entries.
    List,
    /// Everything in it.
    Whole,
}

/// A refreshed tree, and where each node of the old one went.
pub struct Refreshed {
    pub tree: Tree,
    moved: Vec<NodeId>,
}

impl Refreshed {
    /// The node of the new tree that `old` became, if it is still there.
    pub fn new_id(&self, old: NodeId) -> Option<NodeId> {
        self.moved.get(old as usize).copied().filter(|&n| n != NONE)
    }
}

/// Brings `tree` up to date with `changes`. Fails only when the scanned
/// folder itself is gone or its volume cannot be read; `Change::Lost` is
/// left to the caller.
pub fn refresh(tree: &Tree, changes: &[Change]) -> Result<Refreshed, ScanError> {
    let fail = |e: anyhow::Error| ScanError::Failed(e);
    let root = tree.root_path();
    let dirty = dirty(tree, changes);
    let vol = sys::volume_info(root).map_err(|e| {
        fail(anyhow::Error::new(e).context(format!("cannot read the volume of {}", root.display())))
    })?;
    let pool = scan::pool(scan::default_threads()).map_err(|e| fail(e.into()))?;
    let progress = Progress::new();
    let walk = Walk {
        vol,
        progress: &progress,
        skipped: Mutex::new(Vec::new()),
        live: false,
    };
    let mut r = Rebuild {
        tree,
        dirty: &dirty,
        walk: &walk,
        pool: &pool,
        nodes: Vec::with_capacity(tree.len()),
        moved: vec![NONE; tree.len()],
    };
    if r.node(0, NONE).is_none() {
        return Err(fail(anyhow::anyhow!("{} is gone", root.display())));
    }
    Ok(Refreshed {
        tree: Tree::from_nodes(r.nodes, root.to_path_buf()),
        moved: r.moved,
    })
}

/// The folders to read again, from what changed.
fn dirty(tree: &Tree, changes: &[Change]) -> HashMap<NodeId, Mode> {
    let mut out: HashMap<NodeId, Mode> = HashMap::new();
    for change in changes {
        let (path, whole) = match change {
            Change::Folder(p) => (p, false),
            Change::Tree(p) => (p, true),
            Change::Lost => continue,
        };
        let Some((mut id, exact)) = tree.locate(path) else {
            continue;
        };
        // Something the scan has not seen is found by listing the nearest
        // folder it has.
        let mut mode = if whole && exact {
            Mode::Whole
        } else {
            Mode::List
        };
        if !tree.is_plain_dir(id) {
            let flags = tree.node(id).flags;
            if !exact && flags & (tree::LINK | tree::OTHER_VOLUME) != 0 {
                // Inside a link or another volume: not part of this scan.
                continue;
            }
            // A file or link changed, or became a folder: list its folder.
            let Some(parent) = tree.parent(id) else {
                continue;
            };
            (id, mode) = (parent, Mode::List);
        }
        while tree.is_removed(id) {
            let Some(parent) = tree.parent(id) else {
                break;
            };
            (id, mode) = (parent, Mode::List);
        }
        let m = out.entry(id).or_insert(mode);
        *m = (*m).max(mode);
    }
    out
}

/// Adds up a freshly walked folder, matching hard links inside it.
fn settle(raw: &mut RawDir) {
    let shared = scan::shared_ids(raw);
    scan::settle(raw, &shared, &mut HashSet::new());
}

/// A folder's last change in seconds since 1970, or `None` when it is gone
/// or no longer a plain folder.
fn dir_modified(path: &Path) -> Option<i64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_dir() {
        return None;
    }
    Some(
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64),
    )
}

/// Builds the new node list, depth first like a scan's.
struct Rebuild<'a> {
    tree: &'a Tree,
    dirty: &'a HashMap<NodeId, Mode>,
    walk: &'a Walk<'a>,
    pool: &'a rayon::ThreadPool,
    nodes: Vec<Node>,
    /// For each old node, the new one (or `NONE`).
    moved: Vec<NodeId>,
}

impl Rebuild<'_> {
    /// Adds the old node `old` under `parent`, read again where it changed.
    /// `None` when it is gone.
    fn node(&mut self, old: NodeId, parent: NodeId) -> Option<NodeId> {
        let tree = self.tree;
        if tree.is_removed_root(old) {
            return None;
        }
        let n = tree.node(old);
        if !tree.is_plain_dir(old) {
            return Some(self.leaf(
                n.name.clone(),
                n.flags,
                n.size,
                n.modified,
                parent,
                Some(old),
            ));
        }
        match self.dirty.get(&old) {
            Some(Mode::Whole) => self.whole(old, parent),
            Some(Mode::List) => self.list(old, parent),
            None => {
                let id = self.push_dir(old, n.flags, parent);
                let mut prev = None;
                for c in tree.raw_children(old) {
                    if let Some(n) = self.node(c, id) {
                        self.link(id, &mut prev, n);
                    }
                }
                self.finish(id, n.modified);
                Some(id)
            }
        }
    }

    /// Scans the old folder `old` again, whole.
    fn whole(&mut self, old: NodeId, parent: NodeId) -> Option<NodeId> {
        let path = self.tree.path(old);
        let modified = dir_modified(&path)?;
        let name = self.tree.node(old).name.clone();
        let walk = self.walk;
        let mut raw = self.pool.install(|| walk.dir(&path, name, modified));
        self.keep_copies(&mut raw, old);
        settle(&mut raw);
        let id = scan::lay_out(raw, parent, &mut self.nodes);
        self.map_names(old, id);
        Some(id)
    }

    /// Lists the old folder `old` again, keeping what is in subfolders that
    /// are still there.
    fn list(&mut self, old: NodeId, parent: NodeId) -> Option<NodeId> {
        let path = self.tree.path(old);
        let modified = dir_modified(&path)?;
        let Ok(entries) = sys::read_dir(&path, &self.walk.vol) else {
            let id = self.push_dir(old, tree::DIR | tree::UNREADABLE, parent);
            self.finish(id, modified);
            return Some(id);
        };
        let id = self.push_dir(old, tree::DIR, parent);
        let tree = self.tree;
        let before: HashMap<&OsStr, NodeId> = tree
            .raw_children(old)
            .filter(|&c| !tree.is_removed_root(c))
            .map(|c| (&*tree.node(c).name, c))
            .collect();
        let mut prev = None;
        for e in entries {
            let was = before.get(e.name.as_os_str()).copied();
            let new = match e.kind {
                Kind::Dir => match was.filter(|&w| tree.is_plain_dir(w)) {
                    Some(w) => self.node(w, id),
                    None => {
                        let walk = self.walk;
                        let sub = path.join(&e.name);
                        let mut raw = self
                            .pool
                            .install(|| walk.dir(&sub, e.name.as_os_str().into(), e.modified));
                        settle(&mut raw);
                        Some(scan::lay_out(raw, id, &mut self.nodes))
                    }
                },
                Kind::File => {
                    // A copy of a hard link stays a copy.
                    let copy = was.is_some_and(|w| tree.node(w).flags & tree::HARD_LINK != 0);
                    let (flags, size) = if copy {
                        (tree::HARD_LINK, 0)
                    } else {
                        (0, e.size)
                    };
                    Some(self.leaf(e.name.as_os_str().into(), flags, size, e.modified, id, was))
                }
                Kind::Link => Some(self.leaf(
                    e.name.as_os_str().into(),
                    tree::LINK,
                    0,
                    e.modified,
                    id,
                    was,
                )),
                Kind::OtherVolume => Some(self.leaf(
                    e.name.as_os_str().into(),
                    tree::OTHER_VOLUME | tree::DIR,
                    0,
                    e.modified,
                    id,
                    was,
                )),
            };
            if let Some(n) = new {
                self.link(id, &mut prev, n);
            }
        }
        self.finish(id, modified);
        Some(id)
    }

    /// Starts a folder node for the old folder `old`; `finish` completes it.
    fn push_dir(&mut self, old: NodeId, flags: u8, parent: NodeId) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node {
            name: self.tree.node(old).name.clone(),
            size: 0,
            files: 0,
            modified: 0,
            parent,
            first_child: NONE,
            next_sibling: NONE,
            end: 0,
            flags,
        });
        self.moved[old as usize] = id;
        id
    }

    /// Adds a file, link or other volume.
    fn leaf(
        &mut self,
        name: Arc<OsStr>,
        flags: u8,
        size: u64,
        modified: i64,
        parent: NodeId,
        old: Option<NodeId>,
    ) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(Node {
            name,
            size,
            files: u64::from(flags & tree::DIR == 0),
            modified,
            parent,
            first_child: NONE,
            next_sibling: NONE,
            end: id + 1,
            flags,
        });
        if let Some(old) = old {
            self.moved[old as usize] = id;
        }
        id
    }

    fn link(&mut self, parent: NodeId, prev: &mut Option<NodeId>, child: NodeId) {
        match *prev {
            None => self.nodes[parent as usize].first_child = child,
            Some(p) => self.nodes[p as usize].next_sibling = child,
        }
        *prev = Some(child);
    }

    /// Adds up a folder's children, once they are all in.
    fn finish(&mut self, id: NodeId, own_modified: i64) {
        let (mut size, mut files, mut modified) = (0u64, 0u64, own_modified);
        let mut c = self.nodes[id as usize].first_child;
        while c != NONE {
            let n = &self.nodes[c as usize];
            size += n.size;
            files += n.files;
            modified = modified.max(n.modified);
            c = n.next_sibling;
        }
        let end = self.nodes.len() as NodeId;
        let n = &mut self.nodes[id as usize];
        (n.size, n.files, n.modified, n.end) = (size, files, modified, end);
    }

    /// Marks the files of a fresh walk that the old tree had as hard-link
    /// copies, by name.
    fn keep_copies(&self, raw: &mut RawDir, old: NodeId) {
        let tree = self.tree;
        if !tree
            .subtree(old)
            .any(|i| tree.node(i).flags & tree::HARD_LINK != 0)
        {
            return;
        }
        fn mark(tree: &Tree, raw: &mut RawDir, old: NodeId) {
            let before: HashMap<&OsStr, NodeId> = tree
                .raw_children(old)
                .map(|c| (&*tree.node(c).name, c))
                .collect();
            for f in Arc::make_mut(&mut raw.others) {
                if let Some(&c) = before.get(&*f.name)
                    && tree.node(c).flags & tree::HARD_LINK != 0
                {
                    f.flags |= tree::HARD_LINK;
                }
            }
            for d in &mut raw.dirs {
                if let Some(&c) = before.get(&*d.name)
                    && tree.is_plain_dir(c)
                {
                    mark(tree, d, c);
                }
            }
        }
        mark(tree, raw, old);
    }

    /// Records where the old subtree `old` went after it was scanned again
    /// as `new`, by name.
    fn map_names(&mut self, old: NodeId, new: NodeId) {
        self.moved[old as usize] = new;
        if !self.tree.is_plain_dir(old) {
            return;
        }
        let mut after: HashMap<&OsStr, NodeId> = HashMap::new();
        let mut c = self.nodes[new as usize].first_child;
        while c != NONE {
            let n = &self.nodes[c as usize];
            after.insert(&n.name, c);
            c = n.next_sibling;
        }
        let pairs: Vec<(NodeId, NodeId)> = self
            .tree
            .raw_children(old)
            .filter_map(|o| after.get(&*self.tree.node(o).name).map(|&n| (o, n)))
            .collect();
        for (o, n) in pairs {
            self.map_names(o, n);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::tests::{file, scan_ok};
    use crate::tree::Note;
    use std::fs;
    use std::path::PathBuf;

    fn id(tree: &Tree, root: &Path, rel: &str) -> NodeId {
        tree.find(&root.join(rel))
            .unwrap_or_else(|| panic!("{rel} is not in the tree"))
    }

    /// Every folder's numbers are the sums of its children's.
    fn assert_consistent(tree: &Tree) {
        for i in tree.subtree(tree.root()) {
            if tree.is_dir(i) && !tree.is_removed(i) {
                let kids = tree.children(i);
                let size: u64 = kids.iter().map(|&c| tree.size(c)).sum();
                let files: u64 = kids.iter().map(|&c| tree.files(c)).sum();
                assert_eq!(tree.size(i), size, "{}", tree.path(i).display());
                assert_eq!(tree.files(i), files, "{}", tree.path(i).display());
                for c in kids {
                    assert_eq!(tree.parent(c), Some(i));
                    assert!(tree.is_within(c, i));
                }
            }
        }
    }

    /// The tree a fresh scan finds, as (path, size, files), for comparing.
    fn summary(tree: &Tree) -> Vec<(PathBuf, u64, u64)> {
        let mut out: Vec<_> = tree
            .subtree(tree.root())
            .filter(|&i| !tree.is_removed(i))
            .map(|i| (tree.path(i), tree.size(i), tree.files(i)))
            .collect();
        out.sort();
        out
    }

    #[test]
    fn listing_a_folder_again_matches_a_fresh_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        file(root, "a/keep.bin", 100_000);
        file(root, "a/gone.bin", 50_000);
        file(root, "a/sub/deep.bin", 70_000);
        file(root, "b/other.bin", 30_000);
        let tree = scan_ok(root);
        let deep = id(&tree, root, "a/sub/deep.bin");
        let other = id(&tree, root, "b/other.bin");

        fs::remove_file(root.join("a/gone.bin")).unwrap();
        file(root, "a/keep.bin", 400_000);
        file(root, "a/new/inside.bin", 20_000);
        let done = refresh(&tree, &[Change::Folder(root.join("a"))]).unwrap();

        assert_consistent(&done.tree);
        assert_eq!(summary(&done.tree), summary(&scan_ok(root)));
        // Nodes keep their place by path.
        assert_eq!(
            done.new_id(deep),
            Some(id(&done.tree, root, "a/sub/deep.bin"))
        );
        assert_eq!(
            done.new_id(other),
            Some(id(&done.tree, root, "b/other.bin"))
        );
        let gone = tree.find(&root.join("a/gone.bin")).unwrap();
        assert_eq!(done.new_id(gone), None);
    }

    #[test]
    fn a_folder_scanned_again_whole_picks_up_deep_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        file(root, "a/b/c/one.bin", 100_000);
        file(root, "z.bin", 10_000);
        let tree = scan_ok(root);
        file(root, "a/b/c/two.bin", 200_000);
        fs::create_dir_all(root.join("a/b/empty")).unwrap();

        // Listing only "a" does not see inside "a/b/c".
        let shallow = refresh(&tree, &[Change::Folder(root.join("a"))]).unwrap();
        assert_ne!(summary(&shallow.tree), summary(&scan_ok(root)));

        let whole = refresh(&tree, &[Change::Tree(root.join("a"))]).unwrap();
        assert_consistent(&whole.tree);
        assert_eq!(summary(&whole.tree), summary(&scan_ok(root)));
        let one = tree.find(&root.join("a/b/c/one.bin")).unwrap();
        assert_eq!(
            whole.new_id(one),
            Some(id(&whole.tree, root, "a/b/c/one.bin"))
        );
    }

    #[test]
    fn changes_to_paths_the_scan_has_not_seen_list_the_nearest_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        file(root, "a/x.bin", 10_000);
        let tree = scan_ok(root);
        // A new folder with things already in it, as when one is moved in.
        file(root, "a/moved/in/deep.bin", 90_000);
        let done = refresh(
            &tree,
            &[
                Change::Folder(root.join("a/moved/in")),
                Change::Tree(root.join("a/moved")),
            ],
        )
        .unwrap();
        assert_consistent(&done.tree);
        assert_eq!(summary(&done.tree), summary(&scan_ok(root)));
        // Changes outside the scan are ignored.
        let outside = refresh(&tree, &[Change::Folder(PathBuf::from("/elsewhere"))]).unwrap();
        assert_eq!(outside.tree.len(), tree.len());
    }

    #[test]
    fn items_moved_to_the_bin_stay_out_and_a_deleted_folder_drops_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        file(root, "a/trashed/t.bin", 50_000);
        file(root, "a/kept.bin", 10_000);
        file(root, "b/deleted/d.bin", 20_000);
        let mut tree = scan_ok(root);
        tree.remove(id(&tree, root, "a/trashed"));
        fs::remove_dir_all(root.join("a/trashed")).unwrap();
        fs::remove_dir_all(root.join("b/deleted")).unwrap();
        let done = refresh(&tree, &[Change::Folder(root.join("b"))]).unwrap();
        assert_consistent(&done.tree);
        assert_eq!(summary(&done.tree), summary(&scan_ok(root)));
    }

    #[test]
    fn a_hard_link_copy_stays_a_copy_when_its_folder_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        file(root, "a/data.bin", 300_000);
        fs::create_dir_all(root.join("b")).unwrap();
        fs::hard_link(root.join("a/data.bin"), root.join("b/link.bin")).unwrap();
        let tree = scan_ok(root);
        let total = tree.size(tree.root());
        let copy = ["a/data.bin", "b/link.bin"]
            .into_iter()
            .find(|rel| tree.note(id(&tree, root, rel)) == Note::HardLink)
            .unwrap();
        let folder = root.join(copy).parent().unwrap().to_path_buf();
        for change in [Change::Folder(folder.clone()), Change::Tree(folder)] {
            let done = refresh(&tree, std::slice::from_ref(&change)).unwrap();
            assert_eq!(done.tree.size(done.tree.root()), total, "{change:?}");
            assert_eq!(done.tree.note(id(&done.tree, root, copy)), Note::HardLink);
        }
    }

    #[test]
    fn a_scanned_folder_that_is_gone_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("r");
        file(&root, "f.bin", 10);
        let tree = scan_ok(&root);
        fs::remove_dir_all(&root).unwrap();
        assert!(refresh(&tree, &[Change::Folder(root.clone())]).is_err());
    }
}
