//! Watching a scanned folder, so its scan can follow changes to the files
//! while Winnow runs. Windows reports changes with `ReadDirectoryChangesW`,
//! macOS with FSEvents, both through the `notify` crate.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use notify::event::ModifyKind;
use notify::{Event, EventKind, RecursiveMode, Watcher as _};

/// Something that changed under a watched folder.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Change {
    /// Entries directly in this folder were added, removed, renamed or
    /// changed: list it again.
    Folder(PathBuf),
    /// Anything at or under this path may have changed: scan it again whole.
    Tree(PathBuf),
    /// The system dropped changes, so the scan may be out of date anywhere.
    Lost,
}

/// Changes are passed on in batches, this long after the first one.
const BATCH: Duration = Duration::from_millis(500);

/// Watches a folder for as long as it is kept.
pub struct Watcher {
    _watcher: notify::RecommendedWatcher,
}

/// Starts watching `root` and everything under it. `on_changes` gets the
/// changes in batches, on a thread of the watcher's own.
pub fn watch(
    root: &Path,
    mut on_changes: impl FnMut(Vec<Change>) + Send + 'static,
) -> anyhow::Result<Watcher> {
    let (tx, rx) = mpsc::channel::<Change>();
    let watched = root.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        let changes = match event {
            Ok(event) => changes_for(&event, &watched),
            Err(_) => vec![Change::Lost],
        };
        for change in changes {
            let _ = tx.send(change);
        }
    })
    .context("cannot watch for changes")?;
    watcher
        .watch(root, RecursiveMode::Recursive)
        .with_context(|| format!("cannot watch {}", root.display()))?;
    // The thread ends when the watcher, which holds the sender, is dropped.
    std::thread::Builder::new()
        .name("winnow-watch".into())
        .spawn(move || {
            while let Ok(first) = rx.recv() {
                let until = Instant::now() + BATCH;
                let mut batch = vec![first];
                while let Some(left) = until.checked_duration_since(Instant::now()) {
                    match rx.recv_timeout(left) {
                        Ok(change) => batch.push(change),
                        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
                    }
                }
                let mut seen = HashSet::new();
                batch.retain(|c| seen.insert(c.clone()));
                on_changes(batch);
            }
        })
        .context("cannot start watching")?;
    Ok(Watcher { _watcher: watcher })
}

/// What one event means for the scan of `root`.
pub(crate) fn changes_for(event: &Event, root: &Path) -> Vec<Change> {
    if event.need_rescan() {
        // macOS may name a folder to scan again; Windows names none. A whole
        // location is not scanned again unasked: it can take minutes.
        return match event.paths.first() {
            Some(p) if p.starts_with(root) && p != root => vec![Change::Tree(p.clone())],
            _ => vec![Change::Lost],
        };
    }
    if matches!(event.kind, EventKind::Access(_)) {
        return Vec::new();
    }
    // Something new may be a folder with things in it already (moved in,
    // or made again with the same name).
    let maybe_new = matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(ModifyKind::Name(_) | ModifyKind::Any)
    );
    let mut out = Vec::new();
    for path in &event.paths {
        if path == root {
            out.push(Change::Folder(path.clone()));
            continue;
        }
        if !path.starts_with(root) {
            continue;
        }
        if let Some(parent) = path.parent() {
            out.push(Change::Folder(parent.to_path_buf()));
        }
        if maybe_new {
            out.push(Change::Tree(path.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, Flag, RemoveKind, RenameMode};

    fn event(kind: EventKind, paths: &[&Path]) -> Event {
        paths
            .iter()
            .fold(Event::new(kind), |e, p| e.add_path(p.to_path_buf()))
    }

    #[test]
    fn a_changed_file_lists_its_folder_again() {
        let root = Path::new("/scan");
        let file = root.join("a").join("f.txt");
        let changes = changes_for(
            &event(
                EventKind::Modify(ModifyKind::Data(DataChange::Size)),
                &[&file],
            ),
            root,
        );
        assert_eq!(changes, [Change::Folder(root.join("a"))]);
        let removed = changes_for(&event(EventKind::Remove(RemoveKind::Any), &[&file]), root);
        assert_eq!(removed, [Change::Folder(root.join("a"))]);
    }

    #[test]
    fn something_new_or_renamed_is_scanned_whole() {
        let root = Path::new("/scan");
        let (from, to) = (root.join("old"), root.join("b").join("new"));
        let changes = changes_for(
            &event(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &[&from, &to],
            ),
            root,
        );
        assert_eq!(
            changes,
            [
                Change::Folder(root.to_path_buf()),
                Change::Tree(from),
                Change::Folder(root.join("b")),
                Change::Tree(to.clone()),
            ]
        );
        let created = changes_for(&event(EventKind::Create(CreateKind::Folder), &[&to]), root);
        assert_eq!(created[1], Change::Tree(to));
    }

    #[test]
    fn changes_elsewhere_and_reads_are_left_out() {
        let root = Path::new("/scan");
        let other = Path::new("/other/f.txt");
        assert!(
            changes_for(&event(EventKind::Create(CreateKind::File), &[other]), root).is_empty()
        );
        let read = event(
            EventKind::Access(notify::event::AccessKind::Any),
            &[&root.join("f")],
        );
        assert!(changes_for(&read, root).is_empty());
    }

    #[test]
    fn dropped_changes_mark_the_scan_out_of_date() {
        let root = Path::new("/scan");
        let lost = Event::new(EventKind::Other).set_flag(Flag::Rescan);
        assert_eq!(changes_for(&lost, root), [Change::Lost]);
        let inside = Event::new(EventKind::Other)
            .set_flag(Flag::Rescan)
            .add_path(root.join("deep"));
        assert_eq!(
            changes_for(&inside, root),
            [Change::Tree(root.join("deep"))]
        );
        let at_root = Event::new(EventKind::Other)
            .set_flag(Flag::Rescan)
            .add_path(root.to_path_buf());
        assert_eq!(changes_for(&at_root, root), [Change::Lost]);
    }
}
