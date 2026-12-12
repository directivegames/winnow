//! macOS (and other Unix): folder listing through `std::fs` and `lstat`,
//! volumes through `statvfs`.

use std::ffi::OsString;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};

use super::{Entry, Kind, Volume, VolumeInfo};

/// Facts about the volume a scan runs on.
pub fn volume_info(root: &Path) -> io::Result<VolumeInfo> {
    let meta = std::fs::symlink_metadata(root)?;
    Ok(VolumeInfo {
        hard_link_ids: true,
        device: meta.dev(),
    })
}

/// The entries of the folder at `path`. A folder on another volume is
/// reported as [`Kind::OtherVolume`] and not entered.
pub fn read_dir(path: &Path, vol: &VolumeInfo) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let Ok(meta) = entry.metadata() else {
            // Gone since the listing, or unreadable: leave it out.
            continue;
        };
        let ft = meta.file_type();
        let kind = if ft.is_symlink() {
            Kind::Link
        } else if ft.is_dir() {
            if meta.dev() != vol.device {
                Kind::OtherVolume
            } else {
                Kind::Dir
            }
        } else {
            Kind::File
        };
        let size = match kind {
            // st_blocks counts 512-byte units on every Unix.
            Kind::File | Kind::Dir => meta.blocks() * 512,
            _ => 0,
        };
        entries.push(Entry {
            name: entry.file_name(),
            kind,
            size,
            modified: meta.mtime(),
            link_id: (kind == Kind::File && meta.nlink() > 1).then_some(meta.ino()),
        });
    }
    Ok(entries)
}

fn statvfs(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: a NUL-terminated path and a zeroed struct to fill.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    let unit = s.f_frsize as u64;
    Some((s.f_blocks as u64 * unit, s.f_bavail as u64 * unit))
}

/// The startup disk and the mounted volumes.
pub fn volumes() -> Vec<Volume> {
    let mut out = Vec::new();
    if let Some((total, free)) = statvfs(Path::new("/")) {
        // On macOS the startup disk's files live on its Data volume; "/" is
        // the sealed system volume, and folders like /Users only point there.
        let data = Path::new("/System/Volumes/Data");
        let scan_path = if data.is_dir() {
            data.to_path_buf()
        } else {
            PathBuf::from("/")
        };
        out.push(Volume {
            name: if cfg!(target_os = "macos") {
                "Startup disk".into()
            } else {
                "/".into()
            },
            mount: PathBuf::from("/"),
            scan_path,
            total,
            free,
            file_system: String::new(),
        });
    }
    let root_dev = std::fs::metadata("/").map(|m| m.dev()).ok();
    for dir in ["/Volumes", "/media", "/mnt"] {
        let Ok(list) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in list.flatten() {
            let path = entry.path();
            // /Volumes/Macintosh HD is a link back to "/".
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() || Some(meta.dev()) == root_dev {
                continue;
            }
            if let Some((total, free)) = statvfs(&path) {
                let name: OsString = entry.file_name();
                out.push(Volume {
                    name: name.to_string_lossy().into_owned(),
                    mount: path.clone(),
                    scan_path: path,
                    total,
                    free,
                    file_system: String::new(),
                });
            }
        }
    }
    out
}

/// Moves `path` to the Trash. The system refuses rather than deleting an
/// item it cannot move there.
pub fn trash(path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        trash::delete(path)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        anyhow::bail!("moving to the Trash is not supported on this system yet")
    }
}

pub fn command(program: &str) -> std::process::Command {
    std::process::Command::new(program)
}

/// Opens Terminal in `dir`.
pub fn open_terminal(dir: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-a", "Terminal"])
            .arg(dir)
            .spawn()?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = dir;
        anyhow::bail!("opening a terminal is not supported on this system")
    }
}

/// On macOS, the background band: low CPU and disk priority, like
/// background mode on Windows.
pub fn lower_thread_priority() {
    #[cfg(target_os = "macos")]
    // SAFETY: no pointers; acts on the calling thread only.
    unsafe {
        libc::setpriority(libc::PRIO_DARWIN_THREAD, 0, libc::PRIO_DARWIN_BG);
    }
}
