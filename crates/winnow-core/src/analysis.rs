//! What a scan says about a folder: its largest files, the space each file
//! type takes, and the places that are usually safe to clean up.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::path::Path;

use crate::tree::{NodeId, Tree};

/// The `n` largest files at or under `id`, largest first.
pub fn largest_files(tree: &Tree, id: NodeId, n: usize) -> Vec<NodeId> {
    if n == 0 {
        return Vec::new();
    }
    // A min-heap of the best `n` so far.
    let mut heap: BinaryHeap<Reverse<(u64, NodeId)>> = BinaryHeap::with_capacity(n + 1);
    let mut i = id;
    let end = tree.subtree(id).end;
    while i < end {
        if tree.is_removed(i) {
            i = tree.subtree(i).end;
            continue;
        }
        if !tree.is_dir(i) {
            let size = tree.size(i);
            if heap.len() < n {
                heap.push(Reverse((size, i)));
            } else if heap.peek().is_some_and(|Reverse((s, _))| size > *s) {
                heap.pop();
                heap.push(Reverse((size, i)));
            }
        }
        i += 1;
    }
    let mut out: Vec<(u64, NodeId)> = heap.into_iter().map(|Reverse(x)| x).collect();
    out.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    out.into_iter().map(|(_, id)| id).collect()
}

/// A broad kind of file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Video,
    Audio,
    Images,
    Documents,
    Archives,
    DiskImages,
    Code,
    Programs,
    Data,
    Other,
}

impl Category {
    pub const ALL: [Category; 10] = [
        Category::Video,
        Category::Audio,
        Category::Images,
        Category::Documents,
        Category::Archives,
        Category::DiskImages,
        Category::Code,
        Category::Programs,
        Category::Data,
        Category::Other,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Video => "Video",
            Category::Audio => "Audio",
            Category::Images => "Images",
            Category::Documents => "Documents",
            Category::Archives => "Archives",
            Category::DiskImages => "Disk images",
            Category::Code => "Code",
            Category::Programs => "Programs and libraries",
            Category::Data => "Data and databases",
            Category::Other => "Other",
        }
    }

    /// The category of a lowercase extension without the dot.
    pub fn of(ext: &str) -> Category {
        match ext {
            "mp4" | "mkv" | "mov" | "avi" | "wmv" | "webm" | "m4v" | "mpg" | "mpeg" | "flv"
            | "ts" | "m2ts" | "3gp" => Category::Video,
            "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" | "aiff" | "aif"
            | "mid" => Category::Audio,
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "tif" | "tiff" | "webp" | "heic" | "heif"
            | "raw" | "cr2" | "cr3" | "nef" | "arw" | "dng" | "psd" | "svg" | "ico" | "exr"
            | "hdr" | "tga" | "dds" | "ktx" | "ktx2" => Category::Images,
            "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
            | "txt" | "md" | "rtf" | "epub" | "pages" | "numbers" | "key" | "csv" => {
                Category::Documents
            }
            "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "lz4" | "cab"
            | "pak" | "nupkg" | "whl" | "jar" | "crate" => Category::Archives,
            "iso" | "img" | "dmg" | "vhd" | "vhdx" | "vmdk" | "qcow2" | "vdi" | "wim" | "esd" => {
                Category::DiskImages
            }
            "rs" | "c" | "h" | "cpp" | "hpp" | "cc" | "cs" | "java" | "kt" | "py" | "js"
            | "mjs" | "tsx" | "jsx" | "go" | "rb" | "php" | "swift" | "m" | "mm" | "lua" | "sh"
            | "ps1" | "bat" | "html" | "css" | "scss" | "json" | "toml" | "yaml" | "yml"
            | "xml" | "ini" | "uasset" | "umap" | "uproject" | "usf" | "ush" => Category::Code,
            "exe" | "dll" | "sys" | "msi" | "msix" | "appx" | "so" | "dylib" | "a" | "lib"
            | "o" | "obj" | "pdb" | "rlib" | "rmeta" | "app" | "pkg" | "deb" | "rpm" | "node"
            | "ilk" | "exp" | "pch" | "ipch" => Category::Programs,
            "db" | "sqlite" | "sqlite3" | "mdb" | "accdb" | "ldf" | "mdf" | "bak" | "log"
            | "dat" | "bin" | "pack" | "idx" | "parquet" | "npy" | "npz" | "h5" | "pt"
            | "safetensors" | "ckpt" | "gguf" | "onnx" | "edb" | "etl" | "dmp" | "mdmp" => {
                Category::Data
            }
            _ => Category::Other,
        }
    }
}

/// The space one file extension takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeTotal {
    /// Lowercase, without the dot; empty for files without one.
    pub ext: String,
    pub category: Category,
    pub size: u64,
    pub files: u64,
}

/// The space each category takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CategoryTotal {
    pub category: Category,
    pub size: u64,
    pub files: u64,
}

/// Space by file type at or under `id`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Types {
    /// Largest first.
    pub extensions: Vec<TypeTotal>,
    /// Largest first; categories with no files are left out.
    pub categories: Vec<CategoryTotal>,
}

/// The lowercase extension of a file name, without the dot.
pub fn extension(name: &std::ffi::OsStr) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn types(tree: &Tree, id: NodeId) -> Types {
    let mut by_ext: HashMap<String, (u64, u64)> = HashMap::new();
    let end = tree.subtree(id).end;
    let mut i = id;
    while i < end {
        if tree.is_removed(i) {
            i = tree.subtree(i).end;
            continue;
        }
        if !tree.is_dir(i) && tree.note(i) != crate::tree::Note::Link {
            let t = by_ext.entry(extension(tree.name(i))).or_default();
            t.0 += tree.size(i);
            t.1 += 1;
        }
        i += 1;
    }
    let mut extensions: Vec<TypeTotal> = by_ext
        .into_iter()
        .map(|(ext, (size, files))| TypeTotal {
            category: Category::of(&ext),
            ext,
            size,
            files,
        })
        .collect();
    extensions.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.ext.cmp(&b.ext)));
    let mut cats: HashMap<Category, (u64, u64)> = HashMap::new();
    for e in &extensions {
        let c = cats.entry(e.category).or_default();
        c.0 += e.size;
        c.1 += e.files;
    }
    let mut categories: Vec<CategoryTotal> = cats
        .into_iter()
        .map(|(category, (size, files))| CategoryTotal {
            category,
            size,
            files,
        })
        .collect();
    categories.sort_by(|a, b| b.size.cmp(&a.size).then(a.category.cmp(&b.category)));
    Types {
        extensions,
        categories,
    }
}

/// A kind of place that usually holds space that can be won back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HintKind {
    /// Temporary files: %TEMP%, /tmp, Windows\Temp.
    Temp,
    /// Caches that programs fill again when needed.
    Cache,
    /// Items in the Recycle Bin or Trash.
    Bin,
    /// Rust `target` folders: `cargo build` makes them again.
    RustTarget,
    /// `node_modules`: `npm install` gets them again.
    NodeModules,
    /// Unreal Engine `Intermediate` and `DerivedDataCache` folders
    /// beside a `.uproject`: the editor makes them again.
    UnrealBuild,
    /// Build output of other tools (Visual Studio `.vs`, Xcode DerivedData,
    /// Gradle caches, Python `__pycache__`).
    BuildOutput,
    /// Windows Update downloads and old component files.
    WindowsUpdate,
    /// Crash dumps and error reports.
    CrashDumps,
}

impl HintKind {
    pub fn label(self) -> &'static str {
        match self {
            HintKind::Temp => "Temporary files",
            HintKind::Cache => "Cache",
            HintKind::Bin => "Recycle Bin or Trash",
            HintKind::RustTarget => "Rust build output",
            HintKind::NodeModules => "Node.js packages",
            HintKind::UnrealBuild => "Unreal Engine build files",
            HintKind::BuildOutput => "Build output",
            HintKind::WindowsUpdate => "Windows Update downloads",
            HintKind::CrashDumps => "Crash dumps and reports",
        }
    }

    /// What it is and how it comes back, for the UI.
    pub fn advice(self) -> &'static str {
        match self {
            HintKind::Temp => "Programs leave these behind. Close open programs first.",
            HintKind::Cache => "Programs fill caches again when they need them.",
            HintKind::Bin => "Empty the bin to free this space for good.",
            HintKind::RustTarget => "cargo build makes it again (cargo clean also removes it).",
            HintKind::NodeModules => "npm install gets the packages again.",
            HintKind::UnrealBuild => "The editor builds these again when the project opens.",
            HintKind::BuildOutput => "The tool makes it again on the next build.",
            HintKind::WindowsUpdate => {
                "Use Windows' Disk Cleanup (Clean up system files) instead of the bin."
            }
            HintKind::CrashDumps => "Only needed to report a crash.",
        }
    }
}

/// A folder that is likely safe to clean up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hint {
    pub node: NodeId,
    pub kind: HintKind,
    pub size: u64,
}

fn has_child(tree: &Tree, id: NodeId, pred: impl Fn(&str) -> bool) -> bool {
    tree.children(id)
        .into_iter()
        .any(|c| pred(&tree.name(c).to_string_lossy()))
}

/// What kind of clean-up place the folder `id` is, if any.
fn classify(tree: &Tree, id: NodeId) -> Option<HintKind> {
    let lower = tree.name(id).to_string_lossy().to_lowercase();
    let parent = tree.parent(id);
    let parent_name = parent
        .map(|p| tree.name(p).to_string_lossy().to_lowercase())
        .unwrap_or_default();
    // Directly in the root of a drive or volume, like /tmp.
    let at_volume_root = parent == Some(tree.root()) && tree.root_path().parent().is_none();
    let beside_uproject =
        || parent.is_some_and(|p| has_child(tree, p, |n| n.ends_with(".uproject")));
    match lower.as_str() {
        "$recycle.bin" | ".trash" | ".trashes" => Some(HintKind::Bin),
        "node_modules" => Some(HintKind::NodeModules),
        "target" if has_child(tree, id, |n| n == "CACHEDIR.TAG" || n == ".rustc_info.json") => {
            Some(HintKind::RustTarget)
        }
        "intermediate" | "deriveddatacache" if beside_uproject() => Some(HintKind::UnrealBuild),
        "temp" if parent_name == "local" || parent_name == "windows" => Some(HintKind::Temp),
        "tmp" | "temp" if at_volume_root => Some(HintKind::Temp),
        "softwaredistribution" if parent_name == "windows" => Some(HintKind::WindowsUpdate),
        "crashdumps" | "diagnosticreports" | "werreports" => Some(HintKind::CrashDumps),
        "wer" if parent_name == "windows" || parent_name == "microsoft" => {
            Some(HintKind::CrashDumps)
        }
        "deriveddata" if parent_name == "xcode" => Some(HintKind::BuildOutput),
        "__pycache__" | ".vs" => Some(HintKind::BuildOutput),
        "caches" if parent_name == ".gradle" || parent_name == "library" => Some(HintKind::Cache),
        "cache" | ".cache" | "inetcache" | "code cache" | "gpucache" | "shadercache"
        | "d3dscache" => Some(HintKind::Cache),
        _ => None,
    }
}

/// Folders at or under `id` that usually hold space that can be won back,
/// largest first. A match is not searched inside: a `node_modules` in a
/// `node_modules` is one hint. Hints smaller than `min_size` are left out.
pub fn cleanup_hints(tree: &Tree, id: NodeId, min_size: u64) -> Vec<Hint> {
    let mut out = Vec::new();
    let end = tree.subtree(id).end;
    let mut i = id;
    while i < end {
        if tree.is_removed(i) || !tree.is_dir(i) || tree.size(i) < min_size {
            // Nothing under a small folder can be large.
            i = if tree.is_dir(i) {
                tree.subtree(i).end
            } else {
                i + 1
            };
            continue;
        }
        if let Some(kind) = classify(tree, i) {
            out.push(Hint {
                node: i,
                kind,
                size: tree.size(i),
            });
            i = tree.subtree(i).end;
            continue;
        }
        i += 1;
    }
    out.sort_by(|a, b| b.size.cmp(&a.size).then(a.node.cmp(&b.node)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::tests::{file, scan_ok};

    fn names(tree: &Tree, ids: &[NodeId]) -> Vec<String> {
        ids.iter()
            .map(|&i| tree.name(i).to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn largest_files_are_found_across_folders() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "a/one.bin", 100_000);
        file(dir.path(), "a/b/four.bin", 400_000);
        file(dir.path(), "c/three.bin", 300_000);
        file(dir.path(), "two.bin", 200_000);
        let tree = scan_ok(dir.path());
        let top = largest_files(&tree, tree.root(), 3);
        assert_eq!(names(&tree, &top), ["four.bin", "three.bin", "two.bin"]);
        let a = tree.find(&dir.path().join("a")).unwrap();
        assert_eq!(
            names(&tree, &largest_files(&tree, a, 10)),
            ["four.bin", "one.bin"]
        );
        assert!(largest_files(&tree, tree.root(), 0).is_empty());
    }

    #[test]
    fn removed_files_drop_out_of_the_largest() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "a/big.bin", 400_000);
        file(dir.path(), "small.bin", 100_000);
        let mut tree = scan_ok(dir.path());
        tree.remove(tree.find(&dir.path().join("a")).unwrap());
        assert_eq!(
            names(&tree, &largest_files(&tree, tree.root(), 5)),
            ["small.bin"]
        );
    }

    #[test]
    fn types_add_up_by_extension_and_category() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "v/a.MP4", 300_000);
        file(dir.path(), "v/b.mkv", 100_000);
        file(dir.path(), "p/c.jpg", 50_000);
        file(dir.path(), "p/d.jpg", 50_000);
        file(dir.path(), "README", 10);
        let tree = scan_ok(dir.path());
        let t = types(&tree, tree.root());
        let mp4 = t.extensions.iter().find(|e| e.ext == "mp4").unwrap();
        assert_eq!((mp4.files, mp4.category), (1, Category::Video));
        let jpg = t.extensions.iter().find(|e| e.ext == "jpg").unwrap();
        assert_eq!((jpg.files, jpg.category), (2, Category::Images));
        let none = t.extensions.iter().find(|e| e.ext.is_empty()).unwrap();
        assert_eq!(none.category, Category::Other);
        assert_eq!(t.extensions[0].ext, "mp4");
        assert_eq!(t.categories[0].category, Category::Video);
        assert_eq!(t.categories[0].files, 2);
        let total: u64 = t.categories.iter().map(|c| c.size).sum();
        assert_eq!(total, tree.size(tree.root()));
    }

    #[test]
    fn cleanup_hints_find_build_output_and_caches() {
        let dir = tempfile::tempdir().unwrap();
        file(dir.path(), "web/node_modules/x/index.js", 200_000);
        file(
            dir.path(),
            "web/node_modules/x/node_modules/y/i.js",
            100_000,
        );
        file(dir.path(), "rs/target/CACHEDIR.TAG", 10);
        file(dir.path(), "rs/target/debug/app.exe", 250_000);
        file(dir.path(), "notrust/target/file.bin", 300_000);
        file(dir.path(), "game/Game.uproject", 10);
        file(dir.path(), "game/Intermediate/a.obj", 150_000);
        file(dir.path(), "notgame/Intermediate/a.obj", 150_000);
        file(dir.path(), "AppData/Local/Temp/t.tmp", 50_000);
        let tree = scan_ok(dir.path());
        let hints = cleanup_hints(&tree, tree.root(), 1);
        let found: Vec<(String, HintKind)> = hints
            .iter()
            .map(|h| {
                let rel = tree
                    .path(h.node)
                    .strip_prefix(dir.path())
                    .unwrap()
                    .to_owned();
                (rel.to_string_lossy().replace('\\', "/"), h.kind)
            })
            .collect();
        assert_eq!(
            found,
            [
                ("web/node_modules".to_string(), HintKind::NodeModules),
                ("rs/target".to_string(), HintKind::RustTarget),
                ("game/Intermediate".to_string(), HintKind::UnrealBuild),
                ("AppData/Local/Temp".to_string(), HintKind::Temp),
            ]
        );
        assert!(hints.windows(2).all(|w| w[0].size >= w[1].size));
        assert!(cleanup_hints(&tree, tree.root(), u64::MAX).is_empty());
    }

    #[test]
    fn categories_cover_common_extensions() {
        assert_eq!(Category::of("png"), Category::Images);
        assert_eq!(Category::of("zip"), Category::Archives);
        assert_eq!(Category::of("iso"), Category::DiskImages);
        assert_eq!(Category::of("dll"), Category::Programs);
        assert_eq!(Category::of("uasset"), Category::Code);
        assert_eq!(Category::of("zzz"), Category::Other);
        assert_eq!(extension(std::ffi::OsStr::new("A.TAR.GZ")), "gz");
        assert_eq!(extension(std::ffi::OsStr::new(".bashrc")), "");
    }
}
