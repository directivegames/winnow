//! Scanning a folder: a parallel walk on a pool of threads, with live
//! progress and cancellation.
//!
//! The walk never follows symbolic links, junctions or mount points, never
//! enters another volume, counts every hard-linked file once, and goes past
//! folders it cannot read (they are counted and listed in the result).

use std::collections::HashSet;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rayon::prelude::*;

use crate::sys::{self, Kind, VolumeInfo};
use crate::tree::{self, Node, NodeId, Tree};

/// At most this many unreadable folders are kept by path.
pub(crate) const SKIPPED_KEPT: usize = 500;

/// Shared between a scan and whoever watches it: progress counters and the
/// cancel switch. Reading it never blocks the scan.
#[derive(Debug, Default)]
pub struct Progress {
    files: AtomicU64,
    dirs: AtomicU64,
    bytes: AtomicU64,
    skipped: AtomicU64,
    cancel: AtomicBool,
    current: Mutex<PathBuf>,
}

/// A copy of the counters at one moment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgressView {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub skipped: u64,
    /// A folder the scan was reading lately.
    pub current: PathBuf,
}

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }

    /// Asks the scan to stop. It returns [`ScanError::Cancelled`] soon after.
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    pub fn view(&self) -> ProgressView {
        ProgressView {
            files: self.files.load(Relaxed),
            dirs: self.dirs.load(Relaxed),
            bytes: self.bytes.load(Relaxed),
            skipped: self.skipped.load(Relaxed),
            current: self.current.lock().map(|p| p.clone()).unwrap_or_default(),
        }
    }
}

#[derive(Debug)]
pub enum ScanError {
    Cancelled,
    Failed(anyhow::Error),
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::Cancelled => f.write_str("the scan was cancelled"),
            ScanError::Failed(err) => write!(f, "{err:#}"),
        }
    }
}

impl std::error::Error for ScanError {}

/// What a finished scan reports besides the tree.
#[derive(Debug, Clone)]
pub struct Scan {
    pub tree: Tree,
    /// The whole scan, from start to a finished tree.
    pub seconds: f64,
    /// Listing the folders, the part that waits on the disk.
    pub walk_seconds: f64,
}

/// A folder as the walk found it, before it is laid out as a [`Tree`].
pub(crate) struct RawDir {
    pub(crate) name: OsString,
    pub(crate) flags: u8,
    pub(crate) size: u64,
    pub(crate) files: u64,
    pub(crate) modified: i64,
    pub(crate) dirs: Vec<RawDir>,
    pub(crate) others: Vec<RawFile>,
}

pub(crate) struct RawFile {
    pub(crate) name: OsString,
    pub(crate) flags: u8,
    pub(crate) size: u64,
    pub(crate) modified: i64,
    /// The ID hard links share, or 0.
    pub(crate) link: u64,
}

/// The walk shares nothing per file between threads: counters are added
/// once per folder, and hard links are matched after the walk.
pub(crate) struct Walk<'a> {
    pub(crate) vol: VolumeInfo,
    pub(crate) progress: &'a Progress,
    pub(crate) skipped: Mutex<Vec<PathBuf>>,
}

impl Walk<'_> {
    fn skip(&self, path: &Path) {
        self.progress.skipped.fetch_add(1, Relaxed);
        if let Ok(mut s) = self.skipped.lock()
            && s.len() < SKIPPED_KEPT
        {
            s.push(path.to_path_buf());
        }
    }

    pub(crate) fn dir(&self, path: &Path, name: OsString, modified: i64) -> RawDir {
        let mut dir = RawDir {
            name,
            flags: tree::DIR,
            size: 0,
            files: 0,
            modified,
            dirs: Vec::new(),
            others: Vec::new(),
        };
        if self.progress.is_cancelled() {
            return dir;
        }
        let seen = self.progress.dirs.fetch_add(1, Relaxed);
        // Now and then, show where the walk is.
        if seen.is_multiple_of(256)
            && let Ok(mut current) = self.progress.current.try_lock()
        {
            current.clear();
            current.push(path);
        }
        let entries = match sys::read_dir(path, &self.vol) {
            Ok(entries) => entries,
            Err(_) => {
                dir.flags |= tree::UNREADABLE;
                self.skip(path);
                return dir;
            }
        };
        let mut subdirs = Vec::new();
        let (mut files, mut bytes) = (0u64, 0u64);
        dir.others.reserve(entries.len());
        for e in entries {
            match e.kind {
                Kind::Dir => subdirs.push((path.join(&e.name), e.name, e.modified)),
                Kind::File => {
                    files += 1;
                    bytes += e.size;
                    dir.others.push(RawFile {
                        name: e.name,
                        flags: 0,
                        size: e.size,
                        modified: e.modified,
                        link: e.link_id.unwrap_or(0),
                    });
                }
                Kind::Link | Kind::OtherVolume => dir.others.push(RawFile {
                    name: e.name,
                    flags: if e.kind == Kind::Link {
                        tree::LINK
                    } else {
                        tree::OTHER_VOLUME | tree::DIR
                    },
                    size: 0,
                    modified: e.modified,
                    link: 0,
                }),
            }
        }
        self.progress.files.fetch_add(files, Relaxed);
        self.progress.bytes.fetch_add(bytes, Relaxed);
        dir.dirs = subdirs
            .into_par_iter()
            .map(|(p, n, m)| self.dir(&p, n, m))
            .collect();
        dir
    }
}

/// The hard-link IDs that more than one file in `dir` has.
pub(crate) fn shared_ids(dir: &RawDir) -> HashSet<u64> {
    fn collect(dir: &RawDir, ids: &mut Vec<u64>) {
        ids.extend(dir.others.iter().map(|f| f.link).filter(|&l| l != 0));
        for d in &dir.dirs {
            collect(d, ids);
        }
    }
    let mut ids = Vec::new();
    collect(dir, &mut ids);
    ids.sort_unstable();
    ids.windows(2)
        .filter(|w| w[0] == w[1])
        .map(|w| w[0])
        .collect()
}

/// Adds up sizes, file counts and dates from the bottom. The first copy of
/// a hard-linked file met (in folder order, so the same every scan) keeps
/// its size; the others count as nothing. Files already marked as copies
/// (by a refresh that knew them) stay copies.
pub(crate) fn settle(dir: &mut RawDir, shared: &HashSet<u64>, counted: &mut HashSet<u64>) {
    let (mut size, mut files, mut modified) = (0u64, 0u64, dir.modified);
    for d in &mut dir.dirs {
        settle(d, shared, counted);
        size += d.size;
        files += d.files;
        modified = modified.max(d.modified);
    }
    for f in &mut dir.others {
        if f.flags & tree::HARD_LINK != 0 {
            f.size = 0;
        } else if f.link != 0 && shared.contains(&f.link) && !counted.insert(f.link) {
            f.flags |= tree::HARD_LINK;
            f.size = 0;
        }
        size += f.size;
        if f.flags & tree::DIR == 0 {
            files += 1;
        }
        modified = modified.max(f.modified);
    }
    (dir.size, dir.files, dir.modified) = (size, files, modified);
}

/// The number of threads a scan uses unless told otherwise. Listing folders
/// mostly waits on the disk and the file system, so more threads than
/// cores help, up to a point.
pub fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map_or(8, |n| n.get() * 2)
        .clamp(8, 32)
}

/// The threads a walk runs on.
pub(crate) fn pool(threads: usize) -> Result<rayon::ThreadPool, rayon::ThreadPoolBuildError> {
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        // Deep folder trees recurse deeply.
        .stack_size(8 << 20)
        .thread_name(|i| format!("winnow-scan-{i}"))
        .build()
}

/// Scans the folder at `root` with `threads` threads (0: [`default_threads`]).
pub fn scan(root: &Path, threads: usize, progress: &Progress) -> Result<Scan, ScanError> {
    let started = Instant::now();
    let fail = |e: anyhow::Error| ScanError::Failed(e);
    let root = std::path::absolute(root)
        .map_err(|e| fail(anyhow::Error::new(e).context(format!("{}", root.display()))))?;
    let meta = std::fs::metadata(&root).map_err(|e| {
        fail(anyhow::Error::new(e).context(format!("cannot open {}", root.display())))
    })?;
    if !meta.is_dir() {
        return Err(fail(anyhow::anyhow!("{} is not a folder", root.display())));
    }
    let vol = sys::volume_info(&root).map_err(|e| {
        fail(anyhow::Error::new(e).context(format!("cannot read the volume of {}", root.display())))
    })?;
    // The root itself must be readable; below it, unreadable folders are
    // skipped.
    sys::read_dir(&root, &vol).map_err(|e| {
        fail(anyhow::Error::new(e).context(format!("cannot read {}", root.display())))
    })?;

    let threads = if threads == 0 {
        default_threads()
    } else {
        threads
    };
    let pool = pool(threads).map_err(|e| fail(e.into()))?;
    let walk = Walk {
        vol,
        progress,
        skipped: Mutex::new(Vec::new()),
    };
    let mut raw = pool.install(|| walk.dir(&root, OsString::new(), 0));
    if progress.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    let walk_seconds = started.elapsed().as_secs_f64();
    let shared = shared_ids(&raw);
    settle(&mut raw, &shared, &mut HashSet::new());
    let skipped = walk.skipped.into_inner().unwrap_or_default();
    let count = progress.skipped.load(Relaxed);
    let mut nodes =
        Vec::with_capacity((progress.files.load(Relaxed) + progress.dirs.load(Relaxed)) as usize);
    lay_out(raw, u32::MAX, &mut nodes);
    Ok(Scan {
        tree: Tree::new(nodes, root, skipped, count),
        seconds: started.elapsed().as_secs_f64(),
        walk_seconds,
    })
}

/// Appends `dir` and everything in it to `nodes`, depth first, each folder's
/// children largest first.
pub(crate) fn lay_out(dir: RawDir, parent: NodeId, nodes: &mut Vec<Node>) -> NodeId {
    let id = nodes.len() as NodeId;
    nodes.push(Node {
        name: Arc::from(dir.name),
        size: dir.size,
        files: dir.files,
        modified: dir.modified,
        parent,
        first_child: u32::MAX,
        next_sibling: u32::MAX,
        end: 0,
        flags: dir.flags,
    });
    enum Child {
        Dir(RawDir),
        File(RawFile),
    }
    let mut children: Vec<Child> = dir
        .dirs
        .into_iter()
        .map(Child::Dir)
        .chain(dir.others.into_iter().map(Child::File))
        .collect();
    let size = |c: &Child| match c {
        Child::Dir(d) => d.size,
        Child::File(f) => f.size,
    };
    children.sort_by_key(|c| std::cmp::Reverse(size(c)));
    let mut prev: Option<NodeId> = None;
    for child in children {
        let cid = match child {
            Child::Dir(d) => lay_out(d, id, nodes),
            Child::File(f) => {
                let cid = nodes.len() as NodeId;
                nodes.push(Node {
                    name: Arc::from(f.name),
                    size: f.size,
                    files: u64::from(f.flags & tree::DIR == 0),
                    modified: f.modified,
                    parent: id,
                    first_child: u32::MAX,
                    next_sibling: u32::MAX,
                    end: cid + 1,
                    flags: f.flags,
                });
                cid
            }
        };
        match prev {
            None => nodes[id as usize].first_child = cid,
            Some(p) => nodes[p as usize].next_sibling = cid,
        }
        prev = Some(cid);
    }
    nodes[id as usize].end = nodes.len() as NodeId;
    id
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tree::Note;
    use std::fs;

    /// Writes a file of `len` bytes, creating its folders.
    pub(crate) fn file(root: &Path, rel: &str, len: usize) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7u8; len]).unwrap();
    }

    pub(crate) fn scan_ok(root: &Path) -> Tree {
        scan(root, 4, &Progress::new()).unwrap().tree
    }

    fn child(tree: &Tree, id: NodeId, name: &str) -> NodeId {
        tree.children(id)
            .into_iter()
            .find(|&c| tree.name(c) == name)
            .unwrap_or_else(|| panic!("no {name} in {}", tree.path(id).display()))
    }

    /// Space on disk is at least the length and less than the length plus a
    /// generous cluster.
    fn about(size: u64, len: u64) -> bool {
        size >= len && size < len + 64 * 1024
    }

    #[test]
    fn folder_sizes_are_the_sums_of_their_contents() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "a/big.bin", 300_000);
        file(dir.path(), "a/small.txt", 10);
        file(dir.path(), "b/c/mid.bin", 100_000);
        file(dir.path(), "top.bin", 50_000);
        fs::create_dir(dir.path().join("empty")).unwrap();
        let tree = scan_ok(dir.path());
        let root = tree.root();
        assert_eq!(tree.files(root), 4);
        let a = child(&tree, root, "a");
        let big = child(&tree, a, "big.bin");
        assert!(about(tree.size(big), 300_000), "{}", tree.size(big));
        assert!(!tree.is_dir(big));
        for id in tree.subtree(root) {
            if tree.is_dir(id) {
                let sum: u64 = tree.children(id).iter().map(|&c| tree.size(c)).sum();
                assert_eq!(tree.size(id), sum, "{}", tree.path(id).display());
            }
        }
        let empty = child(&tree, root, "empty");
        assert!(tree.is_dir(empty));
        assert_eq!((tree.size(empty), tree.files(empty)), (0, 0));
        assert_eq!(tree.path(big), dir.path().join("a").join("big.bin"));
        let c = child(&tree, child(&tree, root, "b"), "c");
        assert_eq!(tree.find(&dir.path().join("b").join("c")), Some(c));
        assert_eq!(tree.find(&dir.path().join("b").join("nope")), None);
    }

    #[test]
    fn children_come_largest_first() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "two.bin", 200_000);
        file(dir.path(), "dir/one.bin", 100_000);
        file(dir.path(), "three.bin", 300_000);
        file(dir.path(), "tiny.bin", 1);
        let tree = scan_ok(dir.path());
        let names: Vec<String> = tree
            .children(tree.root())
            .iter()
            .map(|&c| tree.name(c).to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["three.bin", "two.bin", "dir", "tiny.bin"]);
    }

    #[test]
    fn children_sort_by_name_size_files_or_date_either_way() {
        use crate::tree::SortBy;
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "File10.bin", 100_000);
        file(dir.path(), "file2.bin", 300_000);
        file(dir.path(), "b/x.bin", 200_000);
        file(dir.path(), "b/y.bin", 1);
        file(dir.path(), "A/x.bin", 1);
        let tree = scan_ok(dir.path());
        let names = |by, descending| -> Vec<String> {
            tree.sorted_children(tree.root(), by, descending)
                .iter()
                .map(|&c| tree.name(c).to_string_lossy().into_owned())
                .collect()
        };
        // Folders first, then names as read: 2 before 10, case ignored.
        assert_eq!(
            names(SortBy::Name, false),
            ["A", "b", "file2.bin", "File10.bin"]
        );
        assert_eq!(
            names(SortBy::Name, true),
            ["b", "A", "File10.bin", "file2.bin"]
        );
        assert_eq!(
            names(SortBy::Size, true),
            ["file2.bin", "b", "File10.bin", "A"]
        );
        assert_eq!(
            names(SortBy::Size, false),
            ["A", "File10.bin", "b", "file2.bin"]
        );
        // Equal counts go by name.
        assert_eq!(
            names(SortBy::Files, true),
            ["b", "A", "file2.bin", "File10.bin"]
        );
    }

    #[test]
    fn names_compare_as_people_read_them() {
        use crate::tree::natural_cmp;
        use std::cmp::Ordering::*;
        assert_eq!(natural_cmp("file2", "file10"), Less);
        assert_eq!(natural_cmp("File", "file"), Equal);
        assert_eq!(natural_cmp("a007", "a7"), Equal);
        assert_eq!(natural_cmp("a", "ab"), Less);
        assert_eq!(natural_cmp("v1.9", "v1.10"), Less);
    }

    #[test]
    fn a_hard_linked_file_is_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "a/data.bin", 500_000);
        fs::create_dir_all(dir.path().join("b")).unwrap();
        fs::hard_link(
            dir.path().join("a/data.bin"),
            dir.path().join("b/link1.bin"),
        )
        .unwrap();
        fs::hard_link(
            dir.path().join("a/data.bin"),
            dir.path().join("b/link2.bin"),
        )
        .unwrap();
        let tree = scan_ok(dir.path());
        assert!(
            about(tree.size(tree.root()), 500_000),
            "{}",
            tree.size(tree.root())
        );
        let files: Vec<NodeId> = tree
            .subtree(tree.root())
            .filter(|&i| !tree.is_dir(i))
            .collect();
        assert_eq!(files.len(), 3);
        let counted: Vec<&NodeId> = files
            .iter()
            .filter(|&&i| tree.note(i) != Note::HardLink)
            .collect();
        assert_eq!(counted.len(), 1, "one copy carries the size");
        assert!(
            files
                .iter()
                .filter(|&&i| tree.note(i) == Note::HardLink)
                .all(|&i| tree.size(i) == 0)
        );
    }

    /// Makes `path` a link to `target`: a junction on Windows (no rights
    /// needed), a symbolic link elsewhere.
    fn link_dir(path: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let ok = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(path)
                .arg(target)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "mklink /J failed");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, path).unwrap();
    }

    #[test]
    fn links_to_folders_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "real/data.bin", 400_000);
        link_dir(&dir.path().join("alias"), &dir.path().join("real"));
        let tree = scan_ok(dir.path());
        let alias = child(&tree, tree.root(), "alias");
        assert_eq!(tree.note(alias), Note::Link);
        assert_eq!(tree.size(alias), 0);
        assert!(tree.children(alias).is_empty());
        assert!(about(tree.size(tree.root()), 400_000));
    }

    /// Takes away the right to list `path` while alive.
    struct Unreadable(PathBuf);

    impl Unreadable {
        fn new(path: &Path) -> Self {
            #[cfg(windows)]
            {
                // Deny Everyone (S-1-1-0) listing the folder.
                let ok = std::process::Command::new("icacls")
                    .arg(path)
                    .args(["/deny", "*S-1-1-0:(RD)"])
                    .output()
                    .unwrap()
                    .status
                    .success();
                assert!(ok, "icacls /deny failed");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
            }
            Self(path.to_path_buf())
        }
    }

    impl Drop for Unreadable {
        fn drop(&mut self) {
            #[cfg(windows)]
            let _ = std::process::Command::new("icacls")
                .arg(&self.0)
                .args(["/remove:d", "*S-1-1-0"])
                .output();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
            }
        }
    }

    #[test]
    fn unreadable_folders_are_skipped_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "open/a.bin", 100_000);
        file(dir.path(), "locked/secret.bin", 100_000);
        let _lock = Unreadable::new(&dir.path().join("locked"));
        let progress = Progress::new();
        let tree = scan(dir.path(), 2, &progress).unwrap().tree;
        let locked = child(&tree, tree.root(), "locked");
        assert_eq!(tree.note(locked), Note::Unreadable);
        assert!(tree.children(locked).is_empty());
        assert_eq!(tree.skipped_count(), 1);
        assert_eq!(tree.skipped(), [dir.path().join("locked")]);
        assert_eq!(progress.view().skipped, 1);
        assert!(about(tree.size(tree.root()), 100_000));
    }

    #[test]
    fn an_unreadable_or_missing_root_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope");
        assert!(matches!(
            scan(&missing, 2, &Progress::new()),
            Err(ScanError::Failed(_))
        ));
        file(dir.path(), "f.txt", 1);
        assert!(matches!(
            scan(&dir.path().join("f.txt"), 2, &Progress::new()),
            Err(ScanError::Failed(_))
        ));
    }

    #[test]
    fn a_cancelled_scan_stops_without_walking() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "a/b/c.bin", 10);
        let progress = Progress::new();
        progress.cancel();
        assert!(matches!(
            scan(dir.path(), 2, &progress),
            Err(ScanError::Cancelled)
        ));
        assert_eq!(progress.view().files, 0);
    }

    #[test]
    fn cancelling_during_a_scan_stops_it_early() {
        let dir = tempfile::tempdir().unwrap();
        let dirs = 3000;
        for i in 0..dirs {
            file(dir.path(), &format!("d{}/e{i}/f.bin", i % 30), 1);
        }
        let progress = Progress::new();
        let result = std::thread::scope(|s| {
            s.spawn(|| {
                while progress.view().dirs == 0 {
                    std::hint::spin_loop();
                }
                progress.cancel();
            });
            scan(dir.path(), 2, &progress)
        });
        assert!(matches!(result, Err(ScanError::Cancelled)));
        assert!(progress.view().dirs < dirs as u64, "the walk stopped early");
    }

    #[test]
    fn progress_counts_what_was_scanned() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "a/1.bin", 1000);
        file(dir.path(), "a/2.bin", 1000);
        file(dir.path(), "b/3.bin", 1000);
        let progress = Progress::new();
        let tree = scan(dir.path(), 2, &progress).unwrap().tree;
        let view = progress.view();
        assert_eq!(view.files, 3);
        assert_eq!(view.dirs, 3);
        assert_eq!(view.bytes, tree.size(tree.root()));
    }

    #[test]
    fn removing_an_item_shrinks_its_folders() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "a/b/big.bin", 300_000);
        file(dir.path(), "a/small.bin", 100_000);
        let mut tree = scan_ok(dir.path());
        let a = child(&tree, tree.root(), "a");
        let b = child(&tree, a, "b");
        let (root_size, b_size) = (tree.size(tree.root()), tree.size(b));
        tree.remove(b);
        assert!(tree.is_removed(b));
        // Its contents are removed with it: the next node is b's first child.
        assert!(tree.is_removed(b + 1));
        assert_eq!(tree.size(tree.root()), root_size - b_size);
        assert_eq!(tree.files(a), 1);
        assert_eq!(tree.children(a).len(), 1);
        assert_eq!(tree.find(&dir.path().join("a").join("b")), None);
        // Removing it again changes nothing.
        tree.remove(b);
        assert_eq!(tree.size(tree.root()), root_size - b_size);
    }
}
