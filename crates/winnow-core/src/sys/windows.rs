//! Windows: folder listing through `GetFileInformationByHandleEx`, which
//! gives each entry's size on disk, reparse tag and file ID in one call per
//! batch, so the scan never opens a file. Drives, the Recycle Bin and
//! Explorer through the Win32 API.

use std::ffi::{OsStr, OsString, c_void};
use std::io;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use super::{Entry, Kind, Volume, VolumeInfo};

type Handle = isize;
const INVALID_HANDLE: Handle = -1;

const FILE_LIST_DIRECTORY: u32 = 0x1;
const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// FileIdExtdDirectoryInfo (Windows 8 and later): like FileIdBothDirectoryInfo,
/// but without 8.3 short names, which NTFS has to look up one by one, and
/// with the reparse tag in a field of its own.
const FILE_ID_EXTD_DIRECTORY_INFO: i32 = 19;
const ERROR_NO_MORE_FILES: i32 = 18;

const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// Reparse tags with this bit stand for another file or folder: symbolic
/// links, junctions and mount points. Cloud files (OneDrive) and
/// deduplicated files do not have it and are scanned like any other.
const NAME_SURROGATE: u32 = 0x2000_0000;

const SEM_FAILCRITICALERRORS: u32 = 0x1;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;

const FO_DELETE: u32 = 3;
const FOF_NOCONFIRMATION: u16 = 0x10;
const FOF_ALLOWUNDO: u16 = 0x40;
const FOF_NOERRORUI: u16 = 0x400;
const FOF_WANTNUKEWARNING: u16 = 0x4000;

#[repr(C)]
struct ShFileOpStruct {
    hwnd: isize,
    func: u32,
    from: *const u16,
    to: *const u16,
    flags: u16,
    any_aborted: i32,
    name_mappings: *mut c_void,
    progress_title: *const u16,
}

#[repr(C)]
struct ShQueryRbInfo {
    size: u32,
    bytes: i64,
    items: i64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> isize;
    fn SetThreadPriority(thread: isize, priority: i32) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn GetFileInformationByHandleEx(file: Handle, class: i32, buf: *mut c_void, size: u32) -> i32;
    fn CloseHandle(handle: Handle) -> i32;
    fn GetLogicalDriveStringsW(len: u32, buf: *mut u16) -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetDiskFreeSpaceExW(
        dir: *const u16,
        available: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
    fn GetVolumeInformationW(
        root: *const u16,
        name: *mut u16,
        name_len: u32,
        serial: *mut u32,
        max_component: *mut u32,
        flags: *mut u32,
        fs_name: *mut u16,
        fs_name_len: u32,
    ) -> i32;
    fn GetVolumePathNameW(path: *const u16, buf: *mut u16, len: u32) -> i32;
    fn SetThreadErrorMode(mode: u32, old: *mut u32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn AllowSetForegroundWindow(process_id: u32) -> i32;
}

/// Lets any process bring its window to the front once.
const ASFW_ANY: u32 = u32::MAX;

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHFileOperationW(op: *mut ShFileOpStruct) -> i32;
    fn SHQueryRecycleBinW(root: *const u16, info: *mut ShQueryRbInfo) -> i32;
}

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

/// `path` with the `\\?\` prefix, so paths longer than 260 characters open.
fn verbatim(path: &Path) -> Vec<u16> {
    let s = path.as_os_str();
    let w: Vec<u16> = s.encode_wide().collect();
    let starts = |p: &str| w.starts_with(&p.encode_utf16().collect::<Vec<_>>());
    let mut out: Vec<u16> = if starts(r"\\?\") || starts(r"\\.\") {
        Vec::new()
    } else if starts(r"\\") {
        // \\server\share -> \\?\UNC\server\share
        let mut v: Vec<u16> = r"\\?\UNC".encode_utf16().collect();
        v.extend_from_slice(&w[1..]);
        v.push(0);
        return v;
    } else {
        r"\\?\".encode_utf16().collect()
    };
    out.extend(w.iter().map(|&c| {
        if c == u16::from(b'/') {
            u16::from(b'\\')
        } else {
            c
        }
    }));
    out.push(0);
    out
}

struct OwnedHandle(Handle);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateFileW and is closed once.
        unsafe { CloseHandle(self.0) };
    }
}

/// Facts about the volume a scan runs on.
pub fn volume_info(root: &Path) -> io::Result<VolumeInfo> {
    let path = wide(root.as_os_str());
    let mut vol = vec![0u16; 1024];
    let mut fs = [0u16; 64];
    // SAFETY: the buffers are as long as the lengths passed.
    let ok = unsafe {
        GetVolumePathNameW(path.as_ptr(), vol.as_mut_ptr(), vol.len() as u32) != 0
            && GetVolumeInformationW(
                vol.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            ) != 0
    };
    if !ok {
        return Err(io::Error::last_os_error());
    }
    let fs = String::from_utf16_lossy(&fs[..fs.iter().position(|&c| c == 0).unwrap_or(0)]);
    Ok(VolumeInfo {
        // Only NTFS gives every file an ID that hard links share. FAT has no
        // hard links, and ReFS IDs need 128 bits.
        hard_link_ids: fs.eq_ignore_ascii_case("NTFS"),
        device: 0,
    })
}

fn filetime_to_unix(t: i64) -> i64 {
    if t <= 0 {
        return 0;
    }
    t / 10_000_000 - 11_644_473_600
}

/// The entries of the folder at `path`, without `.` and `..`.
pub fn read_dir(path: &Path, vol: &VolumeInfo) -> io::Result<Vec<Entry>> {
    let name = verbatim(path);
    // SAFETY: `name` is NUL-terminated; the other arguments are constants.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_ALL,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            0,
        )
    };
    if handle == INVALID_HANDLE {
        return Err(io::Error::last_os_error());
    }
    let handle = OwnedHandle(handle);
    // u64s keep the buffer 8-byte aligned, as the records need.
    let mut buf = vec![0u64; 8 * 1024];
    let bytes = buf.len() * 8;
    let mut entries = Vec::new();
    loop {
        // SAFETY: the buffer is `bytes` long and lives across the call.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FILE_ID_EXTD_DIRECTORY_INFO,
                buf.as_mut_ptr().cast(),
                bytes as u32,
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_NO_MORE_FILES) {
                break;
            }
            return Err(err);
        }
        let base = buf.as_ptr().cast::<u8>();
        let mut offset = 0usize;
        loop {
            // SAFETY: the system wrote whole FILE_ID_EXTD_DIR_INFO records
            // into the buffer, chained by NextEntryOffset; every read stays
            // inside the record at `offset`.
            let record = unsafe { base.add(offset) };
            let read_u32 = |at: usize| unsafe { record.add(at).cast::<u32>().read_unaligned() };
            let read_i64 = |at: usize| unsafe { record.add(at).cast::<i64>().read_unaligned() };
            let next = read_u32(0) as usize;
            let last_write = read_i64(24);
            let allocated = read_i64(48);
            let attributes = read_u32(56);
            let name_len = read_u32(60) as usize / 2;
            let reparse_tag = read_u32(68);
            // FileId is 128 bits; on NTFS the low 64 are the file reference.
            let file_id = read_i64(72) as u64;
            // SAFETY: FileName (offset 88) holds `name_len` UTF-16 units.
            let name =
                unsafe { std::slice::from_raw_parts(record.add(88).cast::<u16>(), name_len) };
            let dot = u16::from(b'.');
            if !(name == [dot] || name == [dot, dot]) {
                let kind = if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                    && reparse_tag & NAME_SURROGATE != 0
                {
                    Kind::Link
                } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                    Kind::Dir
                } else {
                    Kind::File
                };
                entries.push(Entry {
                    name: OsString::from_wide(name),
                    kind,
                    size: if kind == Kind::File {
                        allocated.max(0) as u64
                    } else {
                        0
                    },
                    modified: filetime_to_unix(last_write),
                    link_id: (kind == Kind::File && vol.hard_link_ids && file_id != 0)
                        .then_some(file_id),
                });
            }
            if next == 0 {
                break;
            }
            offset += next;
        }
    }
    Ok(entries)
}

/// The drives Windows shows, with their space. Drives that are not ready
/// (an empty card reader) are left out.
pub fn volumes() -> Vec<Volume> {
    // No "insert a disk" dialog for an empty drive.
    // SAFETY: plain call; the old mode is not needed.
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, std::ptr::null_mut()) };
    let mut buf = vec![0u16; 512];
    // SAFETY: the buffer is as long as the length passed.
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    let mut out = Vec::new();
    for root in buf[..len.min(buf.len())].split(|&c| c == 0) {
        if root.is_empty() {
            continue;
        }
        let mut root_z = root.to_vec();
        root_z.push(0);
        // SAFETY: NUL-terminated strings and plain out-pointers.
        let kind = unsafe { GetDriveTypeW(root_z.as_ptr()) };
        if kind == DRIVE_CDROM {
            continue;
        }
        let (mut available, mut total, mut free) = (0u64, 0u64, 0u64);
        let ok =
            unsafe { GetDiskFreeSpaceExW(root_z.as_ptr(), &mut available, &mut total, &mut free) };
        if ok == 0 || total == 0 {
            continue;
        }
        let mut label = [0u16; 261];
        let mut fs = [0u16; 64];
        let has_info = unsafe {
            GetVolumeInformationW(
                root_z.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        } != 0;
        let text =
            |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
        let letter = String::from_utf16_lossy(root)
            .trim_end_matches('\\')
            .to_string();
        let mut label = if has_info {
            text(&label)
        } else {
            String::new()
        };
        if label.is_empty() {
            label = match kind {
                DRIVE_REMOVABLE => "Removable drive".into(),
                DRIVE_REMOTE => "Network drive".into(),
                _ => "Local disk".into(),
            };
        }
        let path = PathBuf::from(OsString::from_wide(root));
        out.push(Volume {
            name: format!("{label} ({letter})"),
            mount: path.clone(),
            scan_path: path,
            total,
            free: available,
            file_system: if has_info { text(&fs) } else { String::new() },
        });
    }
    out
}

/// Moves `path` to the Recycle Bin. Fails, without deleting anything, on a
/// drive that has no Recycle Bin. If Windows finds the item cannot be
/// recycled (too big for the bin), it asks before deleting it for good.
pub fn trash(path: &Path) -> anyhow::Result<()> {
    use anyhow::{bail, ensure};
    let path = std::path::absolute(path)?;
    let root: PathBuf = path.ancestors().last().unwrap_or(&path).to_path_buf();
    let mut info = ShQueryRbInfo {
        size: size_of::<ShQueryRbInfo>() as u32,
        bytes: 0,
        items: 0,
    };
    let root_w = wide(root.as_os_str());
    // SAFETY: NUL-terminated root and a sized struct.
    let hr = unsafe { SHQueryRecycleBinW(root_w.as_ptr(), &mut info) };
    ensure!(
        hr >= 0,
        "{} has no Recycle Bin, so Winnow cannot move items there",
        root.display()
    );
    // SHFileOperation takes a list ending in two NULs.
    let mut from = wide(path.as_os_str());
    from.push(0);
    let mut op = ShFileOpStruct {
        hwnd: 0,
        func: FO_DELETE,
        from: from.as_ptr(),
        to: std::ptr::null(),
        // Recycle, without the shell's own question; but if an item would be
        // deleted for good, the shell asks first (FOF_WANTNUKEWARNING).
        flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_NOERRORUI,
        any_aborted: 0,
        name_mappings: std::ptr::null_mut(),
        progress_title: std::ptr::null(),
    };
    // SAFETY: the struct and the strings it points to live across the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    if op.any_aborted != 0 {
        bail!("cancelled; nothing was moved to the Recycle Bin");
    }
    ensure!(code == 0, "the shell could not recycle it (code {code:#x})");
    Ok(())
}

/// Asks for no console window: Winnow is a GUI program, so a console
/// program it runs would otherwise flash one up.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

pub fn command(program: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt as _;
    let mut cmd = std::process::Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Opens Windows Terminal in `dir`, or a Command Prompt where it is not
/// installed.
pub fn open_terminal(dir: &Path) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt as _;
    // Windows Terminal reads `;` as a separator between its commands.
    let wt_dir = dir.as_os_str().to_string_lossy().replace(';', r"\;");
    // `wt.exe` only hands over to Windows Terminal, which Windows then
    // keeps from coming to the front: the click gave Winnow that right, so
    // pass it on.
    // SAFETY: takes no pointers; failing only means the window may open
    // behind.
    unsafe { AllowSetForegroundWindow(ASFW_ANY) };
    match std::process::Command::new("wt.exe")
        .args(["-d", &wt_dir])
        .spawn()
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::process::Command::new("cmd.exe")
                .current_dir(dir)
                .creation_flags(CREATE_NEW_CONSOLE)
                .spawn()?;
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

/// Background mode: low CPU, disk and memory priority. Measured on a scan
/// of C:, it cut the worst wait to start a program during the scan from
/// 3.5 s to 1 s, and the scan took about as long. Plain lower CPU
/// priority did less for that and made scan times swing widely.
pub fn lower_thread_priority() {
    const THREAD_MODE_BACKGROUND_BEGIN: i32 = 0x0001_0000;
    // SAFETY: the pseudo handle of the calling thread; no pointers.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN) };
}
