//! What the scan and the actions need from the operating system, one module
//! per OS. Code above this module does not use `cfg`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as os;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as os;

/// What a folder entry is, as far as the scan cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    /// A symbolic link, junction or mount point: counted as nothing and not
    /// followed, so nothing is counted twice and the scan stays on its volume.
    Link,
    /// A folder that is another volume's mount point (Unix).
    #[cfg_attr(windows, allow(dead_code))]
    OtherVolume,
}

/// One entry of a folder listing.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: OsString,
    pub kind: Kind,
    /// Bytes on disk (allocated), for files; 0 otherwise.
    pub size: u64,
    /// Last change, in seconds since 1970.
    pub modified: i64,
    /// Set when the file may have other hard links: an ID the links share
    /// on this volume.
    pub link_id: Option<u64>,
}

/// Facts about the volume a scan runs on.
#[derive(Debug, Clone, Copy)]
pub struct VolumeInfo {
    /// Whether `Entry::link_id` can be trusted to find hard links.
    #[cfg_attr(unix, allow(dead_code))]
    pub hard_link_ids: bool,
    /// The device number of the volume (Unix), to stay on it.
    #[cfg_attr(windows, allow(dead_code))]
    pub device: u64,
}

/// A drive or mounted volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// What to call it: "Local disk (C:)", "Startup disk", "Backup".
    pub name: String,
    /// Where it is mounted.
    pub mount: PathBuf,
    /// The folder to scan for it. On macOS the startup disk's files are on
    /// its Data volume, so this differs from `mount` there.
    pub scan_path: PathBuf,
    pub total: u64,
    /// Bytes this user can still write.
    pub free: u64,
    /// NTFS, exFAT, … when known.
    pub file_system: String,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }
}

pub fn volume_info(root: &Path) -> std::io::Result<VolumeInfo> {
    os::volume_info(root)
}

pub fn read_dir(path: &Path, vol: &VolumeInfo) -> std::io::Result<Vec<Entry>> {
    os::read_dir(path, vol)
}

/// The machine's drives or volumes, with their space. Can be slow when a
/// network drive does not answer: call it off the UI thread.
pub fn volumes() -> Vec<Volume> {
    os::volumes()
}

/// What the system calls the place deleted items go: "Recycle Bin" or
/// "Trash".
pub fn bin_name() -> &'static str {
    if cfg!(windows) {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

/// What the system's file manager is called: "Explorer" or "Finder".
pub fn file_manager_name() -> &'static str {
    if cfg!(windows) {
        "Explorer"
    } else if cfg!(target_os = "macos") {
        "Finder"
    } else {
        "the file manager"
    }
}

/// Moves `path` to the Recycle Bin or the Trash. Never deletes for good.
/// Slow for a large folder: call it off the UI thread.
pub fn trash(path: &Path) -> anyhow::Result<()> {
    use anyhow::Context as _;
    os::trash(path).with_context(|| format!("cannot move {} to the {}", path.display(), bin_name()))
}

/// A command for a console program that shows no window of its own.
pub(crate) fn command(program: &str) -> std::process::Command {
    os::command(program)
}

/// Opens a terminal window in the folder `dir`.
pub fn open_terminal(dir: &Path) -> anyhow::Result<()> {
    use anyhow::Context as _;
    os::open_terminal(dir).with_context(|| format!("cannot open a terminal in {}", dir.display()))
}

/// Makes the calling thread give way to everything else on the machine, so
/// a scan does not slow down other programs. Scan threads call it.
pub(crate) fn lower_thread_priority() {
    os::lower_thread_priority()
}
