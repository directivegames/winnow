//! The result of a scan: every folder and file under the scanned folder, in
//! one flat list.
//!
//! Nodes are stored depth first, so a folder's whole subtree is one range of
//! the list, which makes "the largest files under this folder" one pass over
//! a slice. The node list is shared and never changes; items moved to the bin
//! after the scan are recorded beside it, so a `Tree` is cheap to clone for
//! work on another thread.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A node's index in its [`Tree`].
pub type NodeId = u32;

pub(crate) const NONE: NodeId = NodeId::MAX;

pub(crate) const DIR: u8 = 1;
/// A folder that could not be read: its contents are missing.
pub(crate) const UNREADABLE: u8 = 2;
/// A symbolic link, junction or mount point, not followed.
pub(crate) const LINK: u8 = 4;
/// Another hard link to a file counted elsewhere in the tree.
pub(crate) const HARD_LINK: u8 = 8;
/// A folder on another volume, not entered.
pub(crate) const OTHER_VOLUME: u8 = 16;

#[derive(Debug, Clone)]
pub struct Node {
    /// Shared, so a refreshed tree copies names without allocating.
    pub(crate) name: Arc<OsStr>,
    /// Bytes on disk, with hard-linked files counted once.
    pub(crate) size: u64,
    /// Files at or under this node (1 for a file).
    pub(crate) files: u64,
    /// Seconds since 1970. For a folder, the newest change inside it.
    pub(crate) modified: i64,
    pub(crate) parent: NodeId,
    pub(crate) first_child: NodeId,
    pub(crate) next_sibling: NodeId,
    /// One past the last node of this subtree.
    pub(crate) end: NodeId,
    pub(crate) flags: u8,
}

/// Why a node looks the way it does, for the UI to explain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    None,
    Unreadable,
    Link,
    HardLink,
    OtherVolume,
}

#[derive(Debug, Clone)]
pub struct Tree {
    nodes: Arc<Vec<Node>>,
    /// The scanned folder, as the user named it.
    root_path: PathBuf,
    /// Folders the scan could not read (the first few hundred).
    skipped: Arc<Vec<PathBuf>>,
    skipped_count: u64,
    /// Roots of subtrees moved to the bin since the scan.
    removed: HashSet<NodeId>,
    /// Bytes and files taken away from a folder by removals under it.
    taken: HashMap<NodeId, (u64, u64)>,
}

impl Tree {
    pub(crate) fn new(
        nodes: Vec<Node>,
        root_path: PathBuf,
        skipped: Vec<PathBuf>,
        skipped_count: u64,
    ) -> Self {
        Self {
            nodes: Arc::new(nodes),
            root_path,
            skipped: Arc::new(skipped),
            skipped_count,
            removed: HashSet::new(),
            taken: HashMap::new(),
        }
    }

    pub fn root(&self) -> NodeId {
        0
    }

    pub fn root_path(&self) -> &Path {
        &self.root_path
    }

    /// How many folders the scan could not read.
    pub fn skipped_count(&self) -> u64 {
        self.skipped_count
    }

    /// The folders the scan could not read (at most a few hundred).
    pub fn skipped(&self) -> &[PathBuf] {
        &self.skipped
    }

    /// All nodes, including removed ones.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub(crate) fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    /// Whether `id` is a folder the scan went into: not a link, not another
    /// volume.
    pub(crate) fn is_plain_dir(&self, id: NodeId) -> bool {
        let f = self.node(id).flags;
        f & DIR != 0 && f & (LINK | OTHER_VOLUME) == 0
    }

    /// Whether `id` itself (not a folder above it) was moved to the bin.
    pub(crate) fn is_removed_root(&self, id: NodeId) -> bool {
        self.removed.contains(&id)
    }

    /// The node's children as stored, removed ones included.
    pub(crate) fn raw_children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(
            Some(self.node(id).first_child).filter(|&c| c != NONE),
            |&c| Some(self.node(c).next_sibling).filter(|&n| n != NONE),
        )
    }

    /// The node's own name; the root's is the scanned path.
    pub fn name(&self, id: NodeId) -> &OsStr {
        if id == 0 {
            self.root_path.as_os_str()
        } else {
            &self.node(id).name
        }
    }

    pub fn is_dir(&self, id: NodeId) -> bool {
        self.node(id).flags & DIR != 0
    }

    pub fn note(&self, id: NodeId) -> Note {
        let f = self.node(id).flags;
        if f & UNREADABLE != 0 {
            Note::Unreadable
        } else if f & LINK != 0 {
            Note::Link
        } else if f & HARD_LINK != 0 {
            Note::HardLink
        } else if f & OTHER_VOLUME != 0 {
            Note::OtherVolume
        } else {
            Note::None
        }
    }

    pub fn size(&self, id: NodeId) -> u64 {
        let taken = self.taken.get(&id).map_or(0, |t| t.0);
        self.node(id).size.saturating_sub(taken)
    }

    pub fn files(&self, id: NodeId) -> u64 {
        let taken = self.taken.get(&id).map_or(0, |t| t.1);
        self.node(id).files.saturating_sub(taken)
    }

    pub fn modified(&self, id: NodeId) -> i64 {
        self.node(id).modified
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        let p = self.node(id).parent;
        (p != NONE).then_some(p)
    }

    /// The node and its folders up to the root, nearest first.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |&n| self.parent(n))
    }

    /// Whether `id` is `ancestor` or inside it.
    pub fn is_within(&self, id: NodeId, ancestor: NodeId) -> bool {
        ancestor <= id && id < self.node(ancestor).end
    }

    /// The nodes of `id`'s subtree, `id` first, as one range.
    pub fn subtree(&self, id: NodeId) -> std::ops::Range<NodeId> {
        id..self.node(id).end
    }

    /// Whether the node, or a folder it is in, was moved to the bin.
    pub fn is_removed(&self, id: NodeId) -> bool {
        !self.removed.is_empty() && self.ancestors(id).any(|n| self.removed.contains(&n))
    }

    /// The children that are still there, largest first.
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut c = self.node(id).first_child;
        while c != NONE {
            if !self.removed.contains(&c) {
                out.push(c);
            }
            c = self.node(c).next_sibling;
        }
        // Removals and refreshes can change the order of what is left.
        if !out.is_sorted_by_key(|&c| std::cmp::Reverse(self.size(c))) {
            out.sort_by_key(|&c| std::cmp::Reverse(self.size(c)));
        }
        out
    }

    /// The full path of a node.
    pub fn path(&self, id: NodeId) -> PathBuf {
        let mut names: Vec<&OsStr> = self
            .ancestors(id)
            .take_while(|&n| n != 0)
            .map(|n| self.name(n))
            .collect();
        names.reverse();
        let mut path = self.root_path.clone();
        path.extend(names);
        path
    }

    /// The node at `path`, if the scan saw it and it is still there.
    pub fn find(&self, path: &Path) -> Option<NodeId> {
        let rest = path.strip_prefix(&self.root_path).ok()?;
        let mut id = 0;
        for part in rest.components() {
            let mut c = self.node(id).first_child;
            loop {
                if c == NONE {
                    return None;
                }
                if *self.node(c).name == *part.as_os_str() {
                    break;
                }
                c = self.node(c).next_sibling;
            }
            id = c;
        }
        (!self.is_removed(id)).then_some(id)
    }

    /// The deepest node on the way to `path`, and whether it is `path`
    /// itself. `None` when `path` is not under the scanned folder.
    pub(crate) fn locate(&self, path: &Path) -> Option<(NodeId, bool)> {
        let rest = path.strip_prefix(&self.root_path).ok()?;
        let mut id = 0;
        for part in rest.components() {
            match self
                .raw_children(id)
                .find(|&c| *self.node(c).name == *part.as_os_str())
            {
                Some(c) => id = c,
                None => return Some((id, false)),
            }
        }
        Some((id, true))
    }

    /// A tree built by a refresh. The unreadable folders are found from the
    /// nodes, which mark them.
    pub(crate) fn from_nodes(nodes: Vec<Node>, root_path: PathBuf) -> Self {
        let mut tree = Self::new(nodes, root_path, Vec::new(), 0);
        let unreadable: Vec<NodeId> = (0..tree.len() as NodeId)
            .filter(|&i| tree.node(i).flags & UNREADABLE != 0)
            .collect();
        tree.skipped_count = unreadable.len() as u64;
        tree.skipped = Arc::new(
            unreadable
                .iter()
                .take(crate::scan::SKIPPED_KEPT)
                .map(|&i| tree.path(i))
                .collect(),
        );
        tree
    }

    /// Records that `id` was moved to the bin: it and everything in it drop
    /// out, and its folders shrink by its size.
    pub fn remove(&mut self, id: NodeId) {
        if id == 0 || self.is_removed(id) {
            return;
        }
        let (size, files) = (self.size(id), self.files(id));
        self.removed.insert(id);
        let mut p = self.parent(id);
        while let Some(n) = p {
            let t = self.taken.entry(n).or_default();
            t.0 += size;
            t.1 += files;
            p = self.parent(n);
        }
    }
}
