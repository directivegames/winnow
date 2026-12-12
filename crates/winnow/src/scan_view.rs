//! The scan of one location: the folder tree, the largest files and
//! clean-up hints for the folder shown, and actions on each item (on the row
//! and in its right-click menu).
//!
//! A running scan is shown as it goes: now and then the view takes what the
//! scan has found so far and shows it like a finished scan, keeping the
//! folder shown and the selection.
//!
//! A finished scan follows changes to its files: the system reports them,
//! and the folders that changed are read again in the background, in
//! batches spaced out by how long the last one took. Only the scan shown
//! does this; one out of sight catches up when it is shown again.

mod confirm;

use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::progress::Progress as ProgressBar;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use winnow_core::analysis::{self, Hint};
use winnow_core::refresh::{self, Refreshed};
use winnow_core::scan::{self, Progress, ProgressView, ScanError};
use winnow_core::settings::{COLUMNS, Columns};
use winnow_core::tree::{NodeId, Note, SortBy, Tree};
use winnow_core::watch::{self, Change, Watcher};
use winnow_core::{bin_name, file_manager_name, format};

use crate::assets::FOLDER_SOLID;
use crate::zoom::u;

/// How many files the "Largest files" tab lists.
const LARGEST_SHOWN: usize = 1000;
/// Clean-up hints smaller than this are left out.
const HINT_MIN: u64 = 1024 * 1024;
pub const ROW_HEIGHT: f32 = 26.;
/// The least time between two refreshes of a scan.
const REFRESH_GAP: Duration = Duration::from_secs(1);
/// A refresh that took this long waits this many times as long before the
/// next, so a busy drive does not keep a core busy.
const REFRESH_SPACING: u32 = 5;
/// How long a scan runs before what it found is first shown.
const FIRST_SNAPSHOT: Duration = Duration::from_millis(300);
/// The least time between two views of a running scan. Like refreshes, they
/// are spaced out by how long the last one took.
const SNAPSHOT_GAP: Duration = Duration::from_secs(1);

pub enum ScanEvent {
    /// A scan of this folder finished.
    Scanned(PathBuf),
    /// Something was moved to the bin, so drives have more free space.
    Trashed,
    /// The columns were sorted or resized: [`ColumnState`] has them.
    ColumnsChanged,
}

/// The column widths and sort order every list shares; the main view loads
/// them from the settings and saves them when they change.
pub struct ColumnState(pub Columns);

impl Global for ColumnState {}

/// The columns as they are now.
fn columns(cx: &App) -> Columns {
    cx.try_global::<ColumnState>()
        .map(|c| c.0)
        .unwrap_or_default()
}

/// What a column header's edge carries while it is dragged: the column.
struct DraggedColumn(usize);

/// What follows the pointer while a column edge is dragged: nothing.
struct NoGhost;

impl Render for NoGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl EventEmitter<ScanEvent> for ScanView {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Folders,
    Largest,
    Cleanup,
}

const PANES: [Pane; 3] = [Pane::Folders, Pane::Largest, Pane::Cleanup];

impl Pane {
    fn label(self) -> &'static str {
        match self {
            Pane::Folders => "Folders",
            Pane::Largest => "Largest files",
            Pane::Cleanup => "Clean up",
        }
    }
}

/// Cancels the scan when the view drops it.
struct Running {
    path: PathBuf,
    progress: Arc<Progress>,
    expected: Option<u64>,
    started: Instant,
    /// The tree shown before the scan, shown again if it does not finish.
    before: Option<Tree>,
    /// Whether what the scan found so far is on screen.
    shown: bool,
    _task: Task<()>,
    _ticker: Task<()>,
    _snapshots: Task<()>,
}

impl Running {
    /// How far along the scan is, when the size to expect is known.
    fn percent(&self, bytes: u64) -> Option<f32> {
        self.expected
            .filter(|&e| e > 0)
            .map(|e| (bytes as f32 * 100. / e as f32).min(99.))
    }

    /// How long the scan has run, not counting time paused.
    fn elapsed(&self) -> Duration {
        self.started
            .elapsed()
            .saturating_sub(self.progress.paused_time())
    }

    fn pause_button(&self, cx: &mut Context<ScanView>) -> Button {
        let paused = self.progress.is_paused();
        Button::new("pause-scan")
            .icon(if paused {
                IconName::Play
            } else {
                IconName::Pause
            })
            .label(if paused { "Resume" } else { "Pause" })
            .small()
            .outline()
            .on_click(cx.listener(|this, _, _, cx| this.toggle_pause(cx)))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

/// What the tabs other than Folders show, for the folder shown. It keeps
/// the tree it was made from: while a scan runs, the tree shown changes
/// faster than an analysis of a large one is done.
struct Analysis {
    tree: Tree,
    folder: NodeId,
    /// The view's `version` when it was started.
    version: u64,
    largest: Vec<NodeId>,
    hints: Vec<Hint>,
}

/// What the right-click menu of an item offers, read when it opens.
struct MenuFor {
    /// How many items the menu acts on: the selection, if the item is in it.
    count: usize,
    can_open: bool,
    /// A folder: a terminal opens in it.
    can_terminal: bool,
    can_rescan: bool,
    is_repo: bool,
    is_root: bool,
}

#[derive(Clone, Copy)]
pub struct Row {
    pub id: NodeId,
    pub depth: u16,
}

pub struct ScanView {
    running: Option<Running>,
    error: Option<SharedString>,
    /// A line about the last action, shown beside the tabs.
    message: Option<(SharedString, bool)>,
    tree: Option<Tree>,
    seconds: f64,
    /// The folder shown.
    current: NodeId,
    /// The item the arrow keys move from and Enter opens: the last one
    /// clicked. It is in `selection` when there is one.
    selected: Option<NodeId>,
    /// Every selected item. Ctrl-click (Cmd-click on a Mac) and Shift-click
    /// select more than one.
    selection: HashSet<NodeId>,
    /// Where a Shift-click range starts.
    anchor: Option<NodeId>,
    expanded: HashSet<NodeId>,
    rows: Vec<Row>,
    pane: Pane,
    analysis: Option<Analysis>,
    analyzing: bool,
    /// The tree changed while an analysis ran: start another when it is done.
    analysis_wanted: bool,
    /// Bumped by every change to the tree, so work started on an older tree
    /// knows it is stale.
    version: u64,
    trashing: bool,
    focus: FocusHandle,
    folders_scroll: UniformListScrollHandle,
    largest_scroll: UniformListScrollHandle,
    hints_scroll: UniformListScrollHandle,
    _analysis_task: Option<Task<()>>,
    /// Reports changes to the scanned folder while the scan is kept.
    watcher: Option<Watcher>,
    _watch_task: Option<Task<()>>,
    /// Changes not yet read into the tree.
    pending: Vec<Change>,
    /// Items moved to the bin while the scan runs, left out of what it found.
    trashed: Vec<PathBuf>,
    /// The system dropped some changes, so the numbers may be off.
    stale: bool,
    refreshing: bool,
    /// No refresh starts before this, to space them out.
    next_refresh: Instant,
    /// The folder the user asked to rescan, for the message when it is done.
    rescanning: Option<String>,
    /// Whether this scan is the one on screen.
    shown: bool,
    /// Bumped by every new scan, so a refresh of the one before is dropped.
    generation: u64,
    /// The order the rows were built in: the shared one when they were.
    sort: (SortBy, bool),
    /// The column whose edge was dragged last, drawn strong while the drag
    /// lasts.
    dragging_column: Option<usize>,
}

impl ScanView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            running: None,
            error: None,
            message: None,
            tree: None,
            seconds: 0.,
            current: 0,
            selected: None,
            selection: HashSet::new(),
            anchor: None,
            expanded: HashSet::new(),
            rows: Vec::new(),
            pane: Pane::Folders,
            analysis: None,
            analyzing: false,
            analysis_wanted: false,
            version: 0,
            trashing: false,
            focus: cx.focus_handle(),
            folders_scroll: UniformListScrollHandle::new(),
            largest_scroll: UniformListScrollHandle::new(),
            hints_scroll: UniformListScrollHandle::new(),
            _analysis_task: None,
            watcher: None,
            _watch_task: None,
            pending: Vec::new(),
            trashed: Vec::new(),
            stale: false,
            refreshing: false,
            next_refresh: Instant::now(),
            rescanning: None,
            shown: true,
            generation: 0,
            sort: {
                let c = columns(cx);
                (c.sort, c.descending)
            },
            dragging_column: None,
        }
    }

    /// Tells the view whether it is on screen. A scan out of sight saves
    /// its changes and reads them in when it is shown again.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        self.refresh_soon(cx);
    }

    /// Starts scanning `path`, replacing any scan running or shown.
    pub fn scan(&mut self, path: PathBuf, expected: Option<u64>, cx: &mut Context<Self>) {
        let progress = Arc::new(Progress::new());
        let (tx, rx) = futures::channel::oneshot::channel();
        let thread_progress = progress.clone();
        let thread_path = path.clone();
        // The scan blocks on its own pool; a thread of its own keeps it off
        // GPUI's background executor.
        let spawned = std::thread::Builder::new()
            .name("winnow-scan".into())
            .spawn(move || {
                let _ = tx.send(scan::scan(&thread_path, 0, &thread_progress));
            });
        if let Err(err) = spawned {
            self.error = Some(format!("Cannot start the scan: {err}").into());
            cx.notify();
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let Ok(result) = rx.await else { return };
            let _ = this.update(cx, |this, cx| this.finished(result, cx));
        });
        // Redraw the counters while the scan runs.
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        });
        // Show what the scan found so far, now and then.
        let snapshots = {
            let progress = progress.clone();
            cx.spawn(async move |this, cx| {
                let mut wait = FIRST_SNAPSHOT;
                let mut shown = None;
                loop {
                    cx.background_executor().timer(wait).await;
                    // Nothing new, as while paused.
                    let version = progress.snapshot_version();
                    if shown == Some(version) {
                        wait = SNAPSHOT_GAP;
                        continue;
                    }
                    shown = Some(version);
                    let started = Instant::now();
                    let p = progress.clone();
                    let tree = cx
                        .background_executor()
                        .spawn(async move { p.snapshot() })
                        .await;
                    wait = SNAPSHOT_GAP.max(started.elapsed() * REFRESH_SPACING);
                    let Some(tree) = tree else { continue };
                    if this.update(cx, |this, cx| this.partial(tree, cx)).is_err() {
                        return;
                    }
                }
            })
        };
        // A scan replacing one still running goes back to the tree before
        // both.
        let before = match self.running.take() {
            Some(mut r) if r.shown => r.before.take(),
            _ => self.tree.clone(),
        };
        self.watch(&path, cx);
        self.trashed.clear();
        self.running = Some(Running {
            path,
            progress,
            expected,
            started: Instant::now(),
            before,
            shown: false,
            _task: task,
            _ticker: ticker,
            _snapshots: snapshots,
        });
        self.error = None;
        self.message = None;
        cx.notify();
    }

    /// Whether there is a scan to show: one running or one finished.
    pub fn has_scan(&self) -> bool {
        self.running.is_some() || self.tree.is_some()
    }

    /// Starts following changes under `path`, from before the scan reads
    /// it, so nothing changed during the scan is missed.
    fn watch(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.generation += 1;
        self.watcher = None;
        self.pending.clear();
        self.stale = false;
        self.rescanning = None;
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        // Without a watcher the scan just does not follow changes.
        let Ok(watcher) = watch::watch(path, move |batch| {
            let _ = tx.unbounded_send(batch);
        }) else {
            return;
        };
        self.watcher = Some(watcher);
        self._watch_task = Some(cx.spawn(async move |this, cx| {
            while let Some(batch) = rx.next().await {
                if this.update(cx, |this, cx| this.changed(batch, cx)).is_err() {
                    return;
                }
            }
        }));
    }

    fn changed(&mut self, batch: Vec<Change>, cx: &mut Context<Self>) {
        for change in batch {
            if change == Change::Lost {
                self.stale = true;
                cx.notify();
            } else {
                self.pending.push(change);
            }
        }
        self.refresh_soon(cx);
    }

    /// Reads the saved changes into the tree, when the last refresh is far
    /// enough behind.
    fn refresh_soon(&mut self, cx: &mut Context<Self>) {
        if self.refreshing
            || self.pending.is_empty()
            || self.tree.is_none()
            || self.running.is_some()
            || !self.shown
        {
            return;
        }
        self.refreshing = true;
        let wait = self.next_refresh.saturating_duration_since(Instant::now());
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            if !wait.is_zero() {
                cx.background_executor().timer(wait).await;
            }
            // Take the changes only now, so the ones that came while
            // waiting go along.
            let Ok(Some((tree, changes, asked))) = this.update(cx, |this, _| {
                let changes = std::mem::take(&mut this.pending);
                let asked = this.rescanning.take();
                this.tree.clone().map(|t| (t, changes, asked))
            }) else {
                return;
            };
            let started = Instant::now();
            let (tx, rx) = futures::channel::oneshot::channel();
            // Deep folder trees recurse deeply.
            let spawned = std::thread::Builder::new()
                .name("winnow-refresh".into())
                .stack_size(64 << 20)
                .spawn(move || {
                    let _ = tx.send(refresh::refresh(&tree, &changes));
                });
            let result = match spawned {
                Ok(_) => rx.await.ok(),
                Err(_) => None,
            };
            let took = started.elapsed();
            let _ = this.update(cx, |this, cx| {
                this.refreshing = false;
                this.next_refresh = Instant::now() + REFRESH_GAP.max(took * REFRESH_SPACING);
                if this.generation != generation {
                    return;
                }
                match result {
                    Some(Ok(done)) => {
                        this.refreshed(done, cx);
                        if let Some(name) = asked {
                            this.message = Some((format!("Rescanned {name}.").into(), false));
                        }
                    }
                    Some(Err(err)) => this.message = Some((err.to_string().into(), true)),
                    None => {}
                }
                this.refresh_soon(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows a refreshed tree, keeping the folder shown, the selection and
    /// the open folders where they still exist.
    fn refreshed(&mut self, done: Refreshed, cx: &mut Context<Self>) {
        let Some(old) = self.tree.replace(done.tree.clone()) else {
            return;
        };
        // The nearest folder still there, if the one shown is gone.
        self.current = old
            .ancestors(self.current)
            .find_map(|id| done.new_id(id))
            .unwrap_or(0);
        self.selected = self.selected.and_then(|id| done.new_id(id));
        self.anchor = self.anchor.and_then(|id| done.new_id(id));
        self.selection = self
            .selection
            .iter()
            .filter_map(|&id| done.new_id(id))
            .collect();
        self.expanded = self
            .expanded
            .iter()
            .filter_map(|&id| done.new_id(id))
            .collect();
        // Until the new analysis is in, the old one shows what it found.
        self.version += 1;
        self.rebuild_rows();
        self.analyze(cx);
        // A large tree takes a while to free.
        cx.background_spawn(async move { drop((old, done)) })
            .detach();
        cx.notify();
    }

    /// A list under its column names.
    fn with_header(
        &self,
        first: &'static str,
        sortable: bool,
        list: impl IntoElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .size_full()
            .child(self.render_column_header(first, sortable, cx))
            .child(div().flex_1().min_h_0().child(list))
            .into_any_element()
    }

    /// The row naming the columns `size_cells` draws. A click on a name
    /// sorts by it (in the folder list); the edge left of each number
    /// column drags to resize it.
    fn render_column_header(
        &self,
        first: &'static str,
        sortable: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let cols = columns(cx);
        // The edge being dragged, if a drag is still going on.
        let dragging = self.dragging_column.filter(|_| cx.has_active_drag());
        let arrow = |by: SortBy| {
            (sortable && cols.sort == by).then(|| {
                Icon::new(if cols.descending {
                    IconName::ArrowDown
                } else {
                    IconName::ArrowUp
                })
                .xsmall()
            })
        };
        let hover = theme.foreground;
        let name = |id: usize, by: SortBy, cx: &mut Context<Self>| {
            h_flex().id(("sort", id)).gap_0p5().when(sortable, |d| {
                d.cursor_pointer()
                    .hover(move |s| s.text_color(hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.sort_by(by, cx)))
            })
        };
        let mut header = h_flex()
            .id("columns")
            .w_full()
            .flex_shrink_0()
            .h(u(22.))
            .px(u(COLUMN_GAP))
            .gap(u(COLUMN_GAP))
            .text_xs()
            .text_color(theme.muted_foreground)
            .on_drag_move::<DraggedColumn>(cx.listener(Self::drag_column))
            .child(
                div().flex_1().min_w_0().pl(u(22.)).child(
                    name(COLUMNS, SortBy::Name, cx)
                        .child(first)
                        .children(arrow(SortBy::Name)),
                ),
            );
        for (i, (label, by)) in COLUMN_NAMES.into_iter().enumerate() {
            // Share sorts like Size; only Size shows the arrow.
            let shown_arrow = if i == 1 { None } else { arrow(by) };
            let label_row = name(i, by, cx)
                .w_full()
                .when(i != 1, |d| d.justify_end())
                .when(i == 1, |d| d.pl_1())
                .children(shown_arrow)
                .child(div().truncate().child(label));
            let edge = div()
                .id(("resize", i))
                .group("column-edge")
                .absolute()
                .top_0()
                .bottom_0()
                .left(u(-COLUMN_GAP))
                .w(u(COLUMN_GAP))
                .flex()
                .justify_center()
                .cursor_col_resize()
                .child({
                    // A faint line always; a strong one while pointed at
                    // or dragged, in a colour every theme shows.
                    let strong = theme.muted_foreground;
                    let line = div().h(relative(0.6)).my_auto();
                    if dragging == Some(i) {
                        line.w(px(2.)).bg(strong)
                    } else {
                        line.w(px(1.))
                            .bg(theme.muted_foreground.opacity(0.35))
                            .group_hover("column-edge", move |s| s.w(px(2.)).bg(strong))
                    }
                })
                .on_drag(DraggedColumn(i), |_, _, _, cx| cx.new(|_| NoGhost));
            header = header.child(
                div()
                    .relative()
                    .w(u(cols.widths[i]))
                    .flex_shrink_0()
                    .child(label_row)
                    .child(edge),
            );
        }
        header
    }

    /// Sorts the folder list by `by`, or turns the order around.
    fn sort_by(&mut self, by: SortBy, cx: &mut Context<Self>) {
        cx.update_global::<ColumnState, _>(|c, _| c.0.sort_by(by));
        let c = columns(cx);
        self.sort = (c.sort, c.descending);
        self.rebuild_rows();
        self.scroll_to_selected(ScrollStrategy::Center);
        cx.emit(ScanEvent::ColumnsChanged);
        cx.notify();
    }

    /// Follows a column edge being dragged: the column's left edge goes
    /// where the pointer is, and the Name column takes what is left.
    fn drag_column(
        &mut self,
        e: &DragMoveEvent<DraggedColumn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let column = e.drag(cx).0;
        self.dragging_column = Some(column);
        let rem = f32::from(window.rem_size());
        // From pixels to the units `u` takes.
        let to_u = |p: Pixels| f32::from(p) / rem * 16.;
        let widths = columns(cx).widths;
        let right_of_column = to_u(e.bounds.right())
            - COLUMN_GAP
            - widths[column + 1..]
                .iter()
                .map(|w| w + COLUMN_GAP)
                .sum::<f32>();
        // The pointer is in the middle of the gap left of the column.
        let width = right_of_column - to_u(e.event.position.x) - COLUMN_GAP / 2.;
        cx.update_global::<ColumnState, _>(|c, _| c.0.resize(column, width));
        cx.emit(ScanEvent::ColumnsChanged);
        cx.notify();
    }

    /// Reads the folder `id` again from the disk, whole.
    fn rescan_folder(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        if id == tree.root() {
            self.rescan(cx);
            return;
        }
        let name = tree.name(id).to_string_lossy().into_owned();
        self.pending.push(Change::Tree(tree.path(id)));
        self.message = Some((format!("Rescanning {name}…").into(), false));
        self.rescanning = Some(name);
        // Asked for, so it does not wait its turn.
        self.next_refresh = Instant::now();
        self.refresh_soon(cx);
        cx.notify();
    }

    /// Opens a terminal in the folder `id`.
    fn open_terminal(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        let path = tree.path(id);
        let (tx, rx) = futures::channel::oneshot::channel();
        // A thread of its own: the shared background threads may be busy
        // with a large tree.
        std::thread::spawn(move || {
            let result = winnow_core::open_terminal(&path);
            let _ = tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(err)) = rx.await {
                let _ = this.update(cx, |this, cx| {
                    this.message = Some((format!("{err:#}").into(), true));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Asks before `git clean -fxd` in the working tree `id`, then runs it
    /// and reads the folder again. It deletes for good, so the question
    /// names what goes: the dialog opens at once and lists it when git's
    /// dry run is done, which takes seconds in a large tree.
    fn git_clean(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        let path = tree.path(id);
        let name = tree.name(id).to_string_lossy().into_owned();
        let question = confirm::Question {
            icon: IconName::Eraser,
            warn: true,
            title: format!("Clean “{name}”?").into(),
            path: path.display().to_string().into(),
            text: "This runs git clean -fxd: it deletes the files git does not track, \
                   ignored ones included. Your tracked files stay."
                .into(),
            stats: vec![("Items".into(), "".into()), ("Frees".into(), "".into())],
            items: Vec::new(),
            note: format!(
                "Deleted for good: they don't go to the {} and can't be restored.",
                bin_name()
            )
            .into(),
            ok: "Delete".into(),
            enter_confirms: false,
        };
        let view = cx.entity().downgrade();
        let confirm = {
            let (path, name) = (path.clone(), name.clone());
            confirm::ask(
                question,
                Some("Looking for untracked and ignored files…".into()),
                window,
                cx,
                move |count, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.run_git_clean(path.clone(), name.clone(), count, cx)
                    });
                },
            )
        };
        let dir = path.clone();
        let preview = cx.background_spawn(async move { winnow_core::git::clean_preview(&dir) });
        cx.spawn(async move |this, cx| {
            let preview = preview.await;
            let _ = this.update(cx, |this, cx| match preview {
                Ok(found) => {
                    let items = this.clean_items(&path, &found);
                    let frees: u64 = items.iter().filter_map(|i| i.size).sum();
                    let count = items.len() as u64;
                    confirm.update(cx, |c, cx| {
                        c.ready(
                            |q| {
                                q.stats = vec![
                                    ("Items".into(), format::count(count).into()),
                                    ("Frees".into(), format::size(frees).into()),
                                ];
                                q.ok = if count == 1 {
                                    "Delete 1 item".into()
                                } else {
                                    format!("Delete {} items", format::count(count)).into()
                                };
                                q.items = items;
                            },
                            cx,
                        )
                    });
                }
                Err(err) => confirm.update(cx, |c, cx| c.failed(format!("{err:#}"), cx)),
            });
        })
        .detach();
    }

    /// What git's dry run listed in `path`, with sizes from the scan,
    /// largest first.
    fn clean_items(&self, path: &Path, found: &[String]) -> Vec<confirm::Item> {
        let tree = self.tree.as_ref();
        let mut items: Vec<confirm::Item> = found
            .iter()
            .map(|rel| confirm::Item {
                is_dir: rel.ends_with('/'),
                name: rel.clone().into(),
                size: tree.and_then(|t| {
                    t.find(&path.join(rel.trim_end_matches('/')))
                        .map(|id| t.size(id))
                }),
            })
            .collect();
        items.sort_by_key(|i| std::cmp::Reverse(i.size.unwrap_or(0)));
        items
    }

    fn run_git_clean(&mut self, path: PathBuf, name: String, count: usize, cx: &mut Context<Self>) {
        let dir = path.clone();
        let cleaning = cx.background_spawn(async move { winnow_core::git::clean(&dir) });
        cx.spawn(async move |this, cx| {
            let result = cleaning.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        if let Some(id) = this.tree.as_ref().and_then(|t| t.find(&path)) {
                            this.rescan_folder(id, cx);
                        }
                        this.message = Some((
                            format!("Cleaned {name}: {count} items deleted.").into(),
                            false,
                        ));
                    }
                    Err(err) => this.message = Some((format!("{err:#}").into(), true)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Pauses the running scan, or resumes it. It stops before the next
    /// folder it would read; what it found so far stays on screen.
    fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.running {
            if r.progress.is_paused() {
                r.progress.resume();
            } else {
                r.progress.pause();
            }
        }
        cx.notify();
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = &self.tree {
            let path = tree.root_path().to_path_buf();
            self.scan(path, None, cx);
        }
    }

    fn finished(&mut self, result: Result<scan::Scan, ScanError>, cx: &mut Context<Self>) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        match result {
            Ok(scan) => {
                self.seconds = scan.seconds;
                self.show_tree(scan.tree, cx);
                self.trashed.clear();
                cx.emit(ScanEvent::Scanned(running.path.clone()));
                // Changes made while the scan ran.
                self.refresh_soon(cx);
            }
            Err(err) => {
                if !matches!(err, ScanError::Cancelled) {
                    self.error = Some(err.to_string().into());
                }
                if running.shown {
                    self.put_back(running.before.take(), cx);
                }
            }
        }
        cx.notify();
    }

    /// Shows what the running scan has found so far.
    fn partial(&mut self, tree: Tree, cx: &mut Context<Self>) {
        let Some(running) = &mut self.running else {
            return;
        };
        running.shown = true;
        self.show_tree(tree, cx);
    }

    /// Shows `tree` in place of the tree shown, keeping the folder shown,
    /// the selection and the open folders where `tree` has them.
    fn show_tree(&mut self, mut tree: Tree, cx: &mut Context<Self>) {
        for path in &self.trashed {
            if let Some(id) = tree.find(path) {
                tree.remove(id);
            }
        }
        let first = self.tree.is_none();
        let (current, selected, anchor, selection, expanded) = match &self.tree {
            Some(old) => {
                let map = |id: NodeId| tree.find(&old.path(id));
                (
                    old.ancestors(self.current).find_map(map).unwrap_or(0),
                    self.selected.and_then(map),
                    self.anchor.and_then(map),
                    self.selection.iter().filter_map(|&id| map(id)).collect(),
                    self.expanded.iter().filter_map(|&id| map(id)).collect(),
                )
            }
            None => (0, None, None, HashSet::new(), HashSet::new()),
        };
        let old = self.tree.replace(tree);
        // The folder shown is gone: what was found for it no longer fits.
        if old.as_ref().is_some_and(|old| {
            self.tree
                .as_ref()
                .is_some_and(|t| t.path(current) != old.path(self.current))
        }) {
            self.analysis = None;
        }
        (self.current, self.selected, self.expanded) = (current, selected, expanded);
        (self.anchor, self.selection) = (anchor, selection);
        self.version += 1;
        self.rebuild_rows();
        if first {
            self.folders_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.analyze_soon(cx);
        // A large tree takes a while to free.
        cx.background_spawn(async move { drop(old) }).detach();
        cx.notify();
    }

    /// Shows again the tree shown before a scan that did not finish, or
    /// nothing if there was none.
    fn put_back(&mut self, before: Option<Tree>, cx: &mut Context<Self>) {
        match before {
            Some(tree) => self.show_tree(tree, cx),
            None => {
                let old = self.tree.take();
                cx.background_spawn(async move { drop(old) }).detach();
                self.current = 0;
                self.select_only(None);
                self.expanded.clear();
                self.rows.clear();
                self.analysis = None;
                self.version += 1;
            }
        }
        self.trashed.clear();
        self.refresh_soon(cx);
        cx.notify();
    }

    /// The folder shown changed: rebuild the rows and the analysis.
    fn navigated(&mut self, cx: &mut Context<Self>) {
        self.rebuild_rows();
        self.analysis = None;
        self.analyze(cx);
        self.folders_scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Finds the largest files and clean-up hints for the folder shown, in
    /// the background.
    fn analyze(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let folder = self.current;
        let version = self.version;
        self.analyzing = true;
        self.analysis_wanted = false;
        let task = cx.background_spawn(async move {
            Analysis {
                largest: analysis::largest_files(&tree, folder, LARGEST_SHOWN),
                hints: analysis::cleanup_hints(&tree, folder, HINT_MIN),
                tree,
                folder,
                version,
            }
        });
        self._analysis_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.analyzing = false;
                if this.is_for_folder_shown(&result) {
                    this.analysis = Some(result);
                    cx.notify();
                }
                if this.analysis_wanted {
                    this.analyze(cx);
                }
            });
        }));
    }

    /// Analyzes the tree shown once the analysis running is done, so the
    /// frequent trees of a running scan do not each start it over.
    fn analyze_soon(&mut self, cx: &mut Context<Self>) {
        if self.analyzing {
            self.analysis_wanted = true;
        } else {
            self.analyze(cx);
        }
    }

    fn is_for_folder_shown(&self, a: &Analysis) -> bool {
        if a.version == self.version {
            return a.folder == self.current;
        }
        self.tree
            .as_ref()
            .is_some_and(|t| t.path(self.current) == a.tree.path(a.folder))
    }

    /// The node of the tree shown that an analysis's `id` is.
    fn shown_id(&self, a: &Analysis, id: NodeId) -> Option<NodeId> {
        if a.version == self.version {
            return Some(id);
        }
        self.tree.as_ref()?.find(&a.tree.path(id))
    }

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let Some(tree) = &self.tree else { return };
        fn add(
            tree: &Tree,
            id: NodeId,
            depth: u16,
            expanded: &HashSet<NodeId>,
            rows: &mut Vec<Row>,
            sort: (SortBy, bool),
        ) {
            for c in tree.sorted_children(id, sort.0, sort.1) {
                rows.push(Row { id: c, depth });
                if expanded.contains(&c) {
                    add(tree, c, depth + 1, expanded, rows, sort);
                }
            }
        }
        add(
            tree,
            self.current,
            0,
            &self.expanded,
            &mut self.rows,
            self.sort,
        );
    }

    /// Shows the folder `id` (or the folder a file is in, with the file
    /// selected).
    fn open(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        if tree.is_dir(id) && tree.note(id) == Note::None {
            self.current = id;
            self.select_only(None);
        } else if let Some(parent) = tree.parent(id) {
            self.current = parent;
            self.select_only(Some(id));
        }
        self.navigated(cx);
        self.scroll_to_selected(ScrollStrategy::Center);
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        if let Some(parent) = tree.parent(self.current) {
            let from = self.current;
            self.current = parent;
            self.select_only(Some(from));
            self.navigated(cx);
            self.scroll_to_selected(ScrollStrategy::Center);
        }
    }

    /// Selects `id` alone, or nothing.
    fn select_only(&mut self, id: Option<NodeId>) {
        self.selected = id;
        self.anchor = id;
        self.selection = id.into_iter().collect();
    }

    fn select(&mut self, id: NodeId, cx: &mut Context<Self>) {
        self.select_only(Some(id));
        self.show_in_tree(id);
        cx.notify();
    }

    /// A click on `id`: Ctrl (Cmd on a Mac) adds it to the selection or
    /// takes it out, Shift selects the items from the last one clicked to
    /// it, as the list shows them.
    fn click_select(&mut self, id: NodeId, m: &Modifiers, cx: &mut Context<Self>) {
        let range = if m.shift {
            self.anchor.and_then(|a| self.range(a, id))
        } else {
            None
        };
        if let Some(range) = range {
            if !m.secondary(cx) {
                self.selection.clear();
            }
            self.selection.extend(range);
            self.selected = Some(id);
        } else if m.secondary(cx) {
            if self.selection.remove(&id) {
                if self.selected == Some(id) {
                    self.selected = None;
                }
            } else {
                self.selection.insert(id);
                self.selected = Some(id);
                self.show_in_tree(id);
            }
            self.anchor = Some(id);
        } else {
            self.select(id, cx);
        }
        cx.notify();
    }

    /// Moves the cursor to `id` by key; with Shift, the selection runs from
    /// the anchor to it.
    fn key_select(&mut self, id: NodeId, extend: bool, cx: &mut Context<Self>) {
        let anchor = self.anchor.or(self.selected);
        match anchor.filter(|_| extend).and_then(|a| self.range(a, id)) {
            Some(range) => {
                self.selection = range.into_iter().collect();
                self.selected = Some(id);
                self.anchor = anchor;
                cx.notify();
            }
            None => self.select(id, cx),
        }
    }

    /// The items of the list on screen, in its order.
    fn list_ids(&self) -> Vec<NodeId> {
        let analysis = |f: &dyn Fn(&Analysis) -> Vec<NodeId>| {
            self.analysis.as_ref().map(f).unwrap_or_default()
        };
        match self.pane {
            Pane::Folders => self.rows.iter().map(|r| r.id).collect(),
            Pane::Largest => analysis(&|a| {
                a.largest
                    .iter()
                    .filter_map(|&id| self.shown_id(a, id))
                    .collect()
            }),
            Pane::Cleanup => analysis(&|a| {
                a.hints
                    .iter()
                    .filter_map(|h| self.shown_id(a, h.node))
                    .collect()
            }),
        }
    }

    /// The items from `a` to `b` in the list on screen, both included.
    fn range(&self, a: NodeId, b: NodeId) -> Option<Vec<NodeId>> {
        let ids = self.list_ids();
        let i = ids.iter().position(|&id| id == a)?;
        let j = ids.iter().position(|&id| id == b)?;
        Some(ids[i.min(j)..=i.max(j)].to_vec())
    }

    /// The selected items to act on: those still there and not inside
    /// another selected folder.
    fn selected_items(&self) -> Vec<NodeId> {
        self.tree
            .as_ref()
            .map(|t| t.outermost(self.selection.iter().copied()))
            .unwrap_or_default()
    }

    /// Opens the folders above `id`, so it shows in the tree too.
    fn show_in_tree(&mut self, id: NodeId) {
        if let Some(tree) = &self.tree
            && tree.is_within(id, self.current)
        {
            let mut opened = false;
            for a in tree.ancestors(id).skip(1) {
                if a == self.current {
                    break;
                }
                opened |= self.expanded.insert(a);
            }
            if opened {
                self.rebuild_rows();
            }
        }
    }

    fn scroll_to_selected(&mut self, strategy: ScrollStrategy) {
        if let Some(sel) = self.selected
            && let Some(i) = self.rows.iter().position(|r| r.id == sel)
        {
            self.folders_scroll.scroll_to_item(i, strategy);
        }
    }

    fn toggle(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn reveal(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if let Some(tree) = &self.tree {
            cx.reveal_path(&tree.path(id));
        }
    }

    /// Copies the paths of `ids`, one per line.
    fn copy_paths(&mut self, ids: Vec<NodeId>, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        let ids = tree.outermost(ids);
        if ids.is_empty() {
            return;
        }
        let paths: Vec<String> = ids
            .iter()
            .map(|&id| tree.path(id).display().to_string())
            .collect();
        cx.write_to_clipboard(ClipboardItem::new_string(paths.join("\n")));
        let copied = if ids.len() == 1 {
            "Path copied.".to_string()
        } else {
            format!("{} paths copied.", ids.len())
        };
        self.message = Some((copied.into(), false));
        cx.notify();
    }

    /// Asks, then moves `ids` to the bin on a thread of their own.
    fn trash_items(&mut self, ids: Vec<NodeId>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else {
            return;
        };
        let ids: Vec<NodeId> = tree
            .outermost(ids)
            .into_iter()
            .filter(|&id| id != tree.root())
            .collect();
        if self.trashing || ids.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = ids.iter().map(|&id| tree.path(id)).collect();
        let size: u64 = ids.iter().map(|&id| tree.size(id)).sum();
        let files: u64 = ids
            .iter()
            .map(|&id| if tree.is_dir(id) { tree.files(id) } else { 1 })
            .sum();
        let name = |id: NodeId| tree.name(id).to_string_lossy().into_owned();
        let (title, done) = match ids.as_slice() {
            [id] => (
                format!("Move “{}” to the {}?", name(*id), bin_name()),
                format!("Moved {} to the {}.", name(*id), bin_name()),
            ),
            _ => (
                format!("Move {} items to the {}?", ids.len(), bin_name()),
                format!("Moved {} items to the {}.", ids.len(), bin_name()),
            ),
        };
        // Where they are: the folder they share.
        let place = tree
            .parent(ids[0])
            .filter(|&p| ids.iter().all(|&id| tree.parent(id) == Some(p)))
            .map(|p| tree.path(p))
            .unwrap_or_else(|| tree.path(self.current));
        let mut items: Vec<confirm::Item> = ids
            .iter()
            .map(|&id| confirm::Item {
                is_dir: tree.is_dir(id),
                name: tree
                    .path(id)
                    .strip_prefix(&place)
                    .map_or_else(|_| tree.path(id), Path::to_path_buf)
                    .display()
                    .to_string()
                    .into(),
                size: Some(tree.size(id)),
            })
            .collect();
        items.sort_by_key(|i| std::cmp::Reverse(i.size.unwrap_or(0)));
        let mut stats = vec![("Size".into(), format::size(size).into())];
        if ids.iter().any(|&id| tree.is_dir(id)) {
            stats.push(("Files".into(), format::count(files).into()));
        }
        let question = confirm::Question {
            icon: IconName::Trash,
            warn: false,
            title: title.into(),
            path: place.display().to_string().into(),
            text: format!(
                "You can restore {} from the {} until it is emptied.",
                if ids.len() == 1 { "it" } else { "them" },
                bin_name()
            )
            .into(),
            stats,
            items,
            note: "".into(),
            ok: format!("Move to {}", bin_name()).into(),
            enter_confirms: true,
        };
        let version = self.version;
        let view = cx.entity().downgrade();
        confirm::ask(question, None, window, cx, move |_, _, cx| {
            let (ids, paths, done) = (ids.clone(), paths.clone(), done.clone());
            let _ = view.update(cx, |this, cx| {
                this.move_to_bin(ids, paths, done, version, cx)
            });
        });
    }

    /// Moves `paths` (the items `ids` of the tree at `version`) to the bin
    /// on a thread of their own, then takes them out of the tree shown.
    fn move_to_bin(
        &mut self,
        ids: Vec<NodeId>,
        paths: Vec<PathBuf>,
        done: String,
        version: u64,
        cx: &mut Context<Self>,
    ) {
        if self.trashing {
            return;
        }
        cx.spawn(async move |this, cx| {
            let (tx, rx) = futures::channel::oneshot::channel();
            let thread_paths = paths.clone();
            std::thread::spawn(move || {
                // Stops at the first failure: the shell may have asked the
                // user, and the rest would likely fail the same way.
                let mut moved = 0;
                let mut error = None;
                for path in &thread_paths {
                    match winnow_core::trash(path) {
                        Ok(()) => moved += 1,
                        Err(err) => {
                            error = Some(err);
                            break;
                        }
                    }
                }
                let _ = tx.send((moved, error));
            });
            let _ = this.update(cx, |this, cx| {
                this.trashing = true;
                cx.notify();
            });
            let (moved, error) = rx
                .await
                .unwrap_or_else(|_| (0, Some(anyhow::anyhow!("the bin did not answer"))));
            let _ = this.update(cx, |this, cx| {
                this.trashing = false;
                for (i, path) in paths.iter().take(moved).enumerate() {
                    if this.running.is_some() {
                        this.trashed.push(path.clone());
                    }
                    // The tree shown may have changed meanwhile.
                    let id = if this.version == version {
                        Some(ids[i])
                    } else {
                        this.tree.as_ref().and_then(|t| t.find(path))
                    };
                    if let Some(id) = id
                        && let Some(tree) = &mut this.tree
                    {
                        tree.remove(id);
                    }
                }
                if moved > 0
                    && let Some(tree) = &this.tree
                {
                    this.version += 1;
                    this.selection.retain(|&id| !tree.is_removed(id));
                    if this.selected.is_some_and(|id| tree.is_removed(id)) {
                        this.selected = None;
                    }
                    if this.anchor.is_some_and(|id| tree.is_removed(id)) {
                        this.anchor = None;
                    }
                    // The folder shown may have been inside one.
                    this.current = tree
                        .ancestors(this.current)
                        .find(|&id| !tree.is_removed(id))
                        .unwrap_or(0);
                    this.navigated(cx);
                    cx.emit(ScanEvent::Trashed);
                }
                this.message = Some(match error {
                    None => (done.into(), false),
                    Some(err) if moved == 0 => (format!("{err:#}").into(), true),
                    Some(err) => (
                        format!("Moved {moved} of {} items. {err:#}", paths.len()).into(),
                        true,
                    ),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.tree.is_none() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let m = &event.keystroke.modifiers;
        let pos = self
            .selected
            .and_then(|s| self.rows.iter().position(|r| r.id == s));
        match key {
            "down" | "up" if self.pane == Pane::Folders && !self.rows.is_empty() => {
                let next = match (pos, key) {
                    (None, _) => 0,
                    (Some(i), "down") => (i + 1).min(self.rows.len() - 1),
                    (Some(i), _) => i.saturating_sub(1),
                };
                self.key_select(self.rows[next].id, m.shift, cx);
                self.scroll_to_selected(ScrollStrategy::Nearest);
            }
            "a" if m.secondary(cx) && !m.shift && !m.alt => {
                self.selection = self.list_ids().into_iter().collect();
                cx.notify();
            }
            "escape" if self.selection.len() > 1 => {
                self.select_only(self.selected);
                cx.notify();
            }
            "right" => {
                if let Some(id) = self.selected
                    && self.tree.as_ref().is_some_and(|t| t.is_dir(id))
                    && !self.expanded.contains(&id)
                {
                    self.toggle(id, cx);
                }
            }
            "left" => {
                if let Some(id) = self.selected {
                    if self.expanded.contains(&id) {
                        self.toggle(id, cx);
                    } else if let Some(p) = self.tree.as_ref().and_then(|t| t.parent(id))
                        && p != self.current
                    {
                        self.select(p, cx);
                        self.scroll_to_selected(ScrollStrategy::Nearest);
                    }
                }
            }
            "enter" => {
                if let Some(id) = self.selected {
                    self.open(id, cx);
                }
            }
            "backspace" => self.up(cx),
            "delete" => self.trash_items(self.selected_items(), window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

// Rendering.
impl ScanView {
    fn render_progress(&self, r: &Running, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let ProgressView {
            files,
            dirs,
            bytes,
            skipped,
            current,
        } = r.progress.view();
        let pct = r.percent(bytes);
        let paused = r.progress.is_paused();
        let elapsed = r.elapsed().as_secs();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_3()
            .p_8()
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} {}",
                        if paused { "Paused:" } else { "Scanning" },
                        r.path.display()
                    )),
            )
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format::size(bytes)),
            )
            .child(
                div().w(u(420.)).child(
                    ProgressBar::new("scan-progress")
                        .loading(pct.is_none() && !paused)
                        .value(pct.unwrap_or(0.)),
                ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} files · {} folders · {elapsed} s{}",
                        format::count(files),
                        format::count(dirs),
                        if skipped > 0 {
                            format!(" · {} folders could not be read", format::count(skipped))
                        } else {
                            String::new()
                        }
                    )),
            )
            .child(
                div()
                    .w(u(520.))
                    .truncate()
                    .text_xs()
                    .text_align(TextAlign::Center)
                    .text_color(theme.muted_foreground)
                    .child(current.display().to_string()),
            )
            .child(r.pause_button(cx))
            .into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .p_8()
            .text_color(theme.muted_foreground)
            .child(Icon::new(IconName::HardDrive).large())
            .child(
                div()
                    .text_lg()
                    .text_color(theme.foreground)
                    .child("Choose a drive or a folder to scan"),
            )
            .child(
                div()
                    .text_sm()
                    .child("Winnow shows what takes up the space, largest first."),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().pt_2().text_sm().text_color(theme.danger).child(err))
            })
            .into_any_element()
    }

    fn render_breadcrumb(&self, tree: &Tree, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let view = cx.entity().downgrade();
        let mut chain: Vec<NodeId> = tree.ancestors(self.current).collect();
        chain.reverse();
        let last = chain.len() - 1;
        let mut row = h_flex()
            .gap_0p5()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_sm()
            .text_color(theme.muted_foreground);
        for (i, id) in chain.into_iter().enumerate() {
            if i > 0 {
                row = row.child(Icon::new(IconName::ChevronRight).xsmall());
            }
            let name = tree.name(id).to_string_lossy().into_owned();
            row = row.child(
                div()
                    .id(("crumb", i))
                    .px_1()
                    .rounded_sm()
                    .flex_shrink_0()
                    .when(i == last, |d| d.text_color(theme.foreground))
                    .when(i != last, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(theme.list_hover).text_color(theme.foreground))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.current != id {
                            this.open(id, cx);
                        }
                    }))
                    // The folder shown has no row: right-click it here.
                    .context_menu(Self::item_menu(view.clone(), id, false))
                    .child(name),
            );
        }
        row
    }

    /// Where we are, how big it is, and Rescan (or the scan's progress and
    /// Pause while it runs).
    fn render_header(&self, tree: &Tree, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let skipped = tree.skipped_count();
        let mut summary = match &self.running {
            Some(r) => {
                let v = r.progress.view();
                format!(
                    "{} {} files, {} folders so far · {} s",
                    if r.progress.is_paused() {
                        "Paused ·"
                    } else {
                        "Scanning…"
                    },
                    format::count(v.files),
                    format::count(v.dirs),
                    r.elapsed().as_secs()
                )
            }
            None => format!(
                "{} files · scanned in {:.1} s",
                format::count(tree.files(self.current)),
                self.seconds
            ),
        };
        if skipped > 0 {
            summary += &format!(" · {} folders could not be read", format::count(skipped));
        }
        if self.selection.len() > 1 {
            let ids = tree.outermost(self.selection.iter().copied());
            let size: u64 = ids.iter().map(|&id| tree.size(id)).sum();
            summary += &format!(
                " · {} selected, {}",
                format::count(ids.len() as u64),
                format::size(size)
            );
        }
        let skipped_tip: Option<SharedString> = (skipped > 0).then(|| {
            let mut list: Vec<String> = tree
                .skipped()
                .iter()
                .take(20)
                .map(|p| p.display().to_string())
                .collect();
            if skipped as usize > list.len() {
                list.push("…".into());
            }
            list.join("\n").into()
        });
        h_flex()
            .items_end()
            .gap_3()
            .px_4()
            .pt_3()
            .pb_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("up")
                                    .icon(IconName::ArrowUp)
                                    .ghost()
                                    .xsmall()
                                    .disabled(tree.parent(self.current).is_none())
                                    .tooltip("Up one folder (Backspace)")
                                    .on_click(cx.listener(|this, _, _, cx| this.up(cx))),
                            )
                            .child(self.render_breadcrumb(tree, cx)),
                    )
                    .child(
                        h_flex()
                            .items_end()
                            .gap_3()
                            .child(
                                div()
                                    .text_2xl()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex_shrink_0()
                                    .child(format::size(tree.size(self.current))),
                            )
                            .child(
                                div()
                                    .id("scan-summary")
                                    .pb(u(3.))
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(summary)
                                    .when_some(skipped_tip, |d, tip| {
                                        d.tooltip(move |window, cx| {
                                            Tooltip::new(tip.clone()).build(window, cx)
                                        })
                                    }),
                            )
                            .when(self.stale, |d| {
                                d.child(
                                    div()
                                        .id("stale")
                                        .pb(u(3.))
                                        .flex_shrink_0()
                                        .text_sm()
                                        .text_color(theme.warning)
                                        .child("May be out of date")
                                        .tooltip(|window, cx| {
                                            Tooltip::new(
                                                "The system missed some changes to the files. \
                                                 Rescan for exact numbers.",
                                            )
                                            .build(window, cx)
                                        }),
                                )
                            }),
                    ),
            )
            .map(|d| match &self.running {
                Some(r) => {
                    let pct = r.percent(r.progress.view().bytes);
                    d.child(
                        div().w(u(160.)).pb(u(9.)).child(
                            ProgressBar::new("scan-progress")
                                .loading(pct.is_none() && !r.progress.is_paused())
                                .value(pct.unwrap_or(0.)),
                        ),
                    )
                    .child(r.pause_button(cx))
                }
                None => d.child(
                    Button::new("rescan")
                        .icon(IconName::RefreshCw)
                        .label("Rescan")
                        .small()
                        .outline()
                        .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
                ),
            })
    }

    /// The columns every item list shares: size, share, files and date.
    fn size_cells(&self, tree: &Tree, id: NodeId, of: u64, cx: &App) -> [AnyElement; 4] {
        let theme = cx.theme();
        let size = tree.size(id);
        let w = columns(cx).widths;
        [
            cell(w[0])
                .text_right()
                .child(format::size(size))
                .into_any_element(),
            share_cell(w[1], share(size, of), format::percent(size, of), theme).into_any_element(),
            cell(w[2])
                .text_right()
                .text_color(theme.muted_foreground)
                .child(if tree.is_dir(id) {
                    format::count(tree.files(id))
                } else {
                    String::new()
                })
                .into_any_element(),
            cell(w[3])
                .text_right()
                .text_color(theme.muted_foreground)
                .child(format::date(tree.modified(id)))
                .into_any_element(),
        ]
    }

    /// A row for one item; selection, clicks and the right-click menu are
    /// added by [`Self::item_row`].
    fn row_base(&self, key: (&'static str, usize)) -> Stateful<Div> {
        h_flex()
            .id(key)
            .group("row")
            .relative()
            .w_full()
            .h(u(ROW_HEIGHT))
            .px_2()
            .gap_2()
            .text_sm()
            .rounded_md()
            .cursor_default()
    }

    /// Show in Explorer and Move to the bin, shown on the selected row and
    /// on the row under the pointer.
    fn row_actions(&self, id: NodeId, i: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected == Some(id);
        let is_root = self.tree.as_ref().is_some_and(|t| t.root() == id);
        h_flex()
            .flex_shrink_0()
            .gap_0p5()
            .when(!selected, |d| {
                d.invisible().group_hover("row", |s| s.visible())
            })
            .child(
                Button::new(("reveal", i))
                    .icon(IconName::ExternalLink)
                    .ghost()
                    .xsmall()
                    .tooltip(format!("Show in {}", file_manager_name()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.select(id, cx);
                        this.reveal(id, cx);
                    })),
            )
            .when(!is_root, |d| {
                d.child(
                    Button::new(("trash", i))
                        .icon(IconName::Trash)
                        .ghost()
                        .xsmall()
                        .disabled(self.trashing)
                        .tooltip(format!("Move to {}… (Delete)", bin_name()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.select(id, cx);
                            this.trash_items(vec![id], window, cx);
                        })),
                )
            })
    }

    /// Selection, clicks and the right-click menu for a row showing `id`.
    fn item_row(&self, row: Stateful<Div>, id: NodeId, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        if self.tree.is_none() {
            return row.into_any_element();
        }
        let selected = self.selection.contains(&id);
        let view = cx.entity().downgrade();
        row.border_1()
            .border_color(transparent_black())
            .when(selected, |d| {
                d.bg(theme.list_active)
                    .border_color(theme.list_active_border)
            })
            .when(!selected, |d| d.hover(|d| d.bg(theme.list_hover)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    // A right-click in the selection keeps it.
                    if !this.selection.contains(&id) {
                        this.select(id, cx);
                    }
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.open(id, cx);
                } else {
                    this.click_select(id, &e.modifiers(), cx);
                }
            }))
            .context_menu(Self::item_menu(view, id, true))
            .into_any_element()
    }

    /// The right-click menu of `id`, on a row of a list (`in_list`: it acts
    /// on the selection, if `id` is in it) or on the breadcrumb (it acts on
    /// that folder alone).
    fn item_menu(
        view: WeakEntity<Self>,
        id: NodeId,
        in_list: bool,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        move |menu, _, cx| {
            // Read when the menu opens: the right-click may have just
            // changed the selection.
            let Some(menu_for) = view
                .upgrade()
                .and_then(|v| v.read(cx).menu_for(id, in_list))
            else {
                return menu;
            };
            type Action =
                fn(&mut ScanView, NodeId, Vec<NodeId>, &mut Window, &mut Context<ScanView>);
            let act = |f: Action| {
                let view = view.clone();
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = view.update(cx, |this, cx| {
                        let ids = if in_list {
                            if !this.selection.contains(&id) {
                                this.select(id, cx);
                            }
                            this.selected_items()
                        } else {
                            vec![id]
                        };
                        f(this, id, ids, window, cx)
                    });
                }
            };
            let MenuFor {
                count,
                can_open,
                can_terminal,
                can_rescan,
                is_repo,
                is_root,
            } = menu_for;
            let single = count == 1;
            menu.item(
                PopupMenuItem::new("Open")
                    .icon(IconName::FolderOpen)
                    .disabled(!can_open)
                    .on_click(act(|this, id, _, _, cx| this.open(id, cx))),
            )
            .item(
                PopupMenuItem::new(format!("Show in {}", file_manager_name()))
                    .icon(IconName::ExternalLink)
                    .on_click(act(|this, id, _, _, cx| this.reveal(id, cx))),
            )
            .when(can_terminal, |menu| {
                menu.item(
                    PopupMenuItem::new("Open in terminal")
                        .icon(IconName::SquareTerminal)
                        .on_click(act(|this, id, _, _, cx| this.open_terminal(id, cx))),
                )
            })
            .item(
                PopupMenuItem::new(if single {
                    "Copy path".to_string()
                } else {
                    format!("Copy {count} paths")
                })
                .icon(IconName::Copy)
                .on_click(act(|this, _, ids, _, cx| this.copy_paths(ids, cx))),
            )
            .when(can_rescan, |menu| {
                menu.item(
                    PopupMenuItem::new("Rescan this folder")
                        .icon(IconName::RefreshCw)
                        .on_click(act(|this, id, _, _, cx| this.rescan_folder(id, cx))),
                )
            })
            .separator()
            .when(is_repo, |menu| {
                menu.item(
                    PopupMenuItem::new("Git clean…")
                        .icon(IconName::Eraser)
                        .danger()
                        .on_click(act(|this, id, _, window, cx| {
                            this.git_clean(id, window, cx)
                        })),
                )
            })
            .item(
                PopupMenuItem::new(if single {
                    format!("Move to {}…", bin_name())
                } else {
                    format!("Move {count} items to {}…", bin_name())
                })
                .icon(IconName::Trash)
                .danger()
                .disabled(is_root)
                .on_click(act(|this, _, ids, window, cx| {
                    this.trash_items(ids, window, cx)
                })),
            )
        }
    }

    /// What the right-click menu of `id` offers.
    fn menu_for(&self, id: NodeId, in_list: bool) -> Option<MenuFor> {
        let tree = self.tree.as_ref()?;
        // As many as the actions act on: none inside another.
        let count = if in_list && self.selection.contains(&id) {
            tree.outermost(self.selection.iter().copied()).len().max(1)
        } else {
            1
        };
        let single = count == 1;
        let folder = tree.is_dir(id) && tree.note(id) == Note::None;
        let idle = self.running.is_none();
        Some(MenuFor {
            count,
            can_open: single && folder && id != self.current,
            can_terminal: single && folder,
            can_rescan: single && folder && idle,
            // The root of a working tree: `.git` is a folder, or a file in
            // a linked worktree or a submodule.
            // Fine while a scan runs: what git deletes is read again once
            // it ends.
            is_repo: single && folder && tree.children(id).iter().any(|&c| tree.name(c) == ".git"),
            is_root: single && id == tree.root(),
        })
    }

    fn render_folder_rows(
        &mut self,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(tree) = self.tree.clone() else {
            return Vec::new();
        };
        let theme = cx.theme().clone();
        range
            .filter_map(|i| self.rows.get(i).copied().map(|r| (i, r)))
            .map(|(i, row)| {
                let id = row.id;
                // Every row is measured against the folder shown, so shares
                // compare across depths.
                let total = tree.size(self.current);
                let dir = tree.is_dir(id);
                let note = tree.note(id);
                let can_open = dir && note == Note::None && !tree.children(id).is_empty();
                let expanded = self.expanded.contains(&id);
                let chevron = div()
                    .id(("chevron", i))
                    .w(u(16.))
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .when(can_open, |d| {
                        d.cursor_pointer()
                            .child(
                                Icon::new(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall(),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle(id, cx);
                            }))
                    });
                let icon = if dir {
                    Icon::empty().path(FOLDER_SOLID)
                } else {
                    Icon::new(file_icon(&tree, id))
                };
                let cells = self.size_cells(&tree, id, total, cx);
                let row = self
                    .row_base(("folder-row", i))
                    .child(div().w(u(16. * f32::from(row.depth))).flex_shrink_0())
                    .child(chevron)
                    .child(icon.small().text_color(if dir {
                        FOLDER_COLOR.into()
                    } else {
                        theme.muted_foreground
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(tree.name(id).to_string_lossy().into_owned()),
                    )
                    .when_some(note_text(note), |d, t| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t),
                        )
                    })
                    .child(self.row_actions(id, i, cx))
                    .children(cells);
                self.item_row(row, id, cx)
            })
            .collect()
    }

    /// A row of the Largest files or Clean up tab. `shown` is its item in
    /// the tree shown; without one (gone since), the row has no actions.
    fn analysis_row(
        &self,
        row: Stateful<Div>,
        shown: Option<NodeId>,
        i: usize,
        cells: [AnyElement; 4],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match shown {
            Some(id) => {
                let row = row.child(self.row_actions(id, i, cx)).children(cells);
                self.item_row(row, id, cx)
            }
            None => row.children(cells).into_any_element(),
        }
    }

    fn render_largest_rows(
        &mut self,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(a) = self.analysis.as_ref() else {
            return Vec::new();
        };
        let tree = a.tree.clone();
        let ids: Vec<(NodeId, Option<NodeId>)> = range
            .clone()
            .filter_map(|i| a.largest.get(i).map(|&id| (id, self.shown_id(a, id))))
            .collect();
        let theme = cx.theme().clone();
        let of = tree.size(a.folder);
        let base = tree.path(a.folder);
        range
            .zip(ids)
            .map(|(i, (id, shown))| {
                let folder = tree
                    .parent(id)
                    .map(|p| tree.path(p))
                    .and_then(|p| p.strip_prefix(&base).ok().map(|r| r.display().to_string()))
                    .unwrap_or_default();
                let cells = self.size_cells(&tree, id, of, cx);
                let row = self
                    .row_base(("largest-row", i))
                    .child(
                        Icon::new(file_icon(&tree, id))
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(name_and_note(
                        tree.name(id).to_string_lossy().into_owned(),
                        Some(folder),
                        theme.muted_foreground,
                    ));
                self.analysis_row(row, shown, i, cells, cx)
            })
            .collect()
    }

    fn render_hint_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(a) = self.analysis.as_ref() else {
            return Vec::new();
        };
        let tree = a.tree.clone();
        let hints: Vec<(Hint, Option<NodeId>)> = range
            .clone()
            .filter_map(|i| {
                a.hints
                    .get(i)
                    .map(|h| (h.clone(), self.shown_id(a, h.node)))
            })
            .collect();
        let theme = cx.theme().clone();
        let of = tree.size(a.folder);
        range
            .zip(hints)
            .map(|(i, (h, shown))| {
                let cells = self.size_cells(&tree, h.node, of, cx);
                let row = self.row_base(("hint-row", i)).h(u(ROW_HEIGHT * 2.)).child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(
                            h_flex()
                                .gap_2()
                                .child(div().flex_shrink_0().child(h.kind.label()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(theme.muted_foreground)
                                        .child(tree.path(h.node).display().to_string()),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(h.kind.advice()),
                        ),
                );
                self.analysis_row(row, shown, i, cells, cx)
            })
            .collect()
    }

    fn render_pane(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let waiting = |text: &str| {
            div()
                .p_4()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text.to_string())
                .into_any_element()
        };
        match self.pane {
            Pane::Folders => {
                if self.rows.is_empty() {
                    return waiting("This folder is empty.");
                }
                self.with_header(
                    "Name",
                    true,
                    uniform_list(
                        "folders",
                        self.rows.len(),
                        cx.processor(|this, range, _, cx| this.render_folder_rows(range, cx)),
                    )
                    .track_scroll(&self.folders_scroll)
                    .size_full(),
                    cx,
                )
            }
            Pane::Largest => match &self.analysis {
                None => waiting("Finding the largest files…"),
                Some(a) if a.largest.is_empty() => waiting("No files here."),
                Some(a) => self.with_header(
                    "File and folder",
                    false,
                    uniform_list(
                        "largest",
                        a.largest.len(),
                        cx.processor(|this, range, _, cx| this.render_largest_rows(range, cx)),
                    )
                    .track_scroll(&self.largest_scroll)
                    .size_full(),
                    cx,
                ),
            },
            Pane::Cleanup => match &self.analysis {
                None => waiting("Looking for caches and build output…"),
                Some(a) if a.hints.is_empty() => waiting(
                    "Nothing found here. Winnow looks for temporary files, caches, the bin, and build output (node_modules, Rust target, Unreal Intermediate).",
                ),
                Some(a) => {
                    let total: u64 = a.hints.iter().map(|h| h.size).sum();
                    v_flex()
                        .size_full()
                        .child(
                            div()
                                .px_2()
                                .pb_2()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(format!(
                                    "{} in {} places that programs make again or that are safe to clean. Check before you remove anything.",
                                    format::size(total),
                                    a.hints.len()
                                )),
                        )
                        .child(
                            div().flex_1().min_h_0().child(
                                uniform_list(
                                    "hints",
                                    a.hints.len(),
                                    cx.processor(|this, range, _, cx| this.render_hint_rows(range, cx)),
                                )
                                .track_scroll(&self.hints_scroll)
                                .size_full(),
                            ),
                        )
                        .into_any_element()
                }
            },
        }
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selected = PANES.iter().position(|&p| p == self.pane).unwrap_or(0);
        let cleanup: Option<u64> = self
            .analysis
            .as_ref()
            .map(|a| a.hints.iter().map(|h| h.size).sum())
            .filter(|&t| t > 0);
        let tabs = TabBar::new("panes")
            .pill()
            .small()
            .selected_index(selected)
            .children(PANES.iter().map(|&p| {
                Tab::new().label(p.label()).when(p == Pane::Cleanup, |t| {
                    t.when_some(cleanup, |t, total| {
                        t.suffix(
                            div()
                                .ml_1()
                                .px_1()
                                .rounded_sm()
                                .text_xs()
                                .bg(theme.success.opacity(0.15))
                                .text_color(theme.success)
                                .child(format::size(total)),
                        )
                    })
                })
            }))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                this.pane = PANES[*i];
                cx.notify();
            }));
        h_flex()
            .gap_2()
            .px_3()
            .pt_2()
            .pb_1()
            .child(tabs)
            .child(div().flex_1())
            .when_some(self.message.clone(), |d, (msg, bad)| {
                d.child(
                    div()
                        .max_w(u(420.))
                        .truncate()
                        .text_sm()
                        .text_color(if bad {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(msg),
                )
            })
    }

    fn render_results(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(tree) = self.tree.clone() else {
            return self.render_empty(cx);
        };
        v_flex()
            .size_full()
            .child(self.render_header(&tree, cx))
            .child(self.render_tabs(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .pb_2()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(self.render_pane(cx)),
            )
            .into_any_element()
    }
}

impl Render for ScanView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The order may have changed while another scan was shown.
        let c = columns(cx);
        if (c.sort, c.descending) != self.sort {
            self.sort = (c.sort, c.descending);
            self.rebuild_rows();
        }
        // Progress alone until the scan has something to show.
        let body = match self.running.take() {
            Some(running) if !running.shown => {
                let el = self.render_progress(&running, cx);
                self.running = Some(running);
                el
            }
            running => {
                self.running = running;
                self.render_results(cx)
            }
        };
        div().size_full().child(body)
    }
}

/// Folders are drawn solid in this yellow, in every theme.
const FOLDER_COLOR: Rgba = Rgba {
    r: 247. / 255.,
    g: 194. / 255.,
    b: 69. / 255.,
    a: 1.,
};

/// The space between columns, and the row's padding at each end.
const COLUMN_GAP: f32 = 8.;

/// The number columns' names and what a click on each sorts by. Share
/// sorts by size, which is the same order.
const COLUMN_NAMES: [(&str, SortBy); COLUMNS] = [
    ("Size", SortBy::Size),
    ("Share of total", SortBy::Size),
    ("Files", SortBy::Files),
    ("Modified", SortBy::Modified),
];

/// A name, then a muted note after it (the folder a file is in, a file
/// type's category); both cut short with an ellipsis when narrow.
fn name_and_note(name: String, note: Option<String>, muted: Hsla) -> Div {
    h_flex()
        .flex_1()
        .min_w_0()
        .gap_2()
        .child(div().min_w_0().max_w(relative(0.6)).truncate().child(name))
        .when_some(note, |d, n| {
            d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(muted)
                    .child(n),
            )
        })
}

/// A fixed-width table cell.
fn cell(width: f32) -> Div {
    div().w(u(width)).flex_shrink_0().truncate()
}

/// How much of `of` a size is, from 0 to 1.
fn share(size: u64, of: u64) -> f32 {
    if of > 0 { size as f32 / of as f32 } else { 0. }
}

/// The Share column: a small bar filled to the item's share of the folder
/// shown (the total in the header), then the percentage.
fn share_cell(width: f32, frac: f32, text: String, theme: &gpui_kit::component::Theme) -> Div {
    h_flex()
        .w(u(width))
        .flex_shrink_0()
        .gap_2()
        .child(
            div()
                .flex_1()
                .h(u(6.))
                .rounded_full()
                .bg(theme.muted)
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .bg(theme.blue)
                        // Even a sliver of space shows as a dot.
                        .min_w(u(if frac > 0. { 3. } else { 0. }))
                        .w(relative(frac.clamp(0., 1.))),
                ),
        )
        .child(
            div()
                .w(u(40.))
                .flex_shrink_0()
                .text_right()
                .text_color(theme.muted_foreground)
                .child(text),
        )
}

/// An icon for a file, from its type.
fn file_icon(tree: &Tree, id: NodeId) -> IconName {
    use analysis::Category::*;
    match analysis::Category::of(&analysis::extension(tree.name(id))) {
        Video => IconName::FilePlay,
        Audio => IconName::FileMusic,
        Images => IconName::FileImage,
        Archives | DiskImages => IconName::FileArchive,
        Code => IconName::FileCode,
        Documents => IconName::FileText,
        _ => IconName::File,
    }
}

fn note_text(note: Note) -> Option<&'static str> {
    match note {
        Note::None => None,
        Note::Unreadable => Some("no access"),
        Note::Link => Some("link, not followed"),
        Note::HardLink => Some("hard link, counted once"),
        Note::OtherVolume => Some("other volume"),
    }
}
