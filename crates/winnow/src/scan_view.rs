//! The scan of one location: progress while it runs, then the folder tree,
//! the largest files, space by file type and clean-up hints for the folder
//! shown, and actions on each item (on the row and in its right-click menu).

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::progress::Progress as ProgressBar;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use winnow_core::analysis::{self, Hint, Types};
use winnow_core::scan::{self, Progress, ProgressView, ScanError};
use winnow_core::tree::{NodeId, Note, Tree};
use winnow_core::{bin_name, file_manager_name, format};

/// How many files the "Largest files" tab lists.
const LARGEST_SHOWN: usize = 1000;
/// Clean-up hints smaller than this are left out.
const HINT_MIN: u64 = 1024 * 1024;
pub const ROW_HEIGHT: f32 = 26.;

pub enum ScanEvent {
    /// A scan of this folder finished.
    Scanned(PathBuf),
    /// Something was moved to the bin, so drives have more free space.
    Trashed,
}

impl EventEmitter<ScanEvent> for ScanView {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Folders,
    Largest,
    Types,
    Cleanup,
}

const PANES: [Pane; 4] = [Pane::Folders, Pane::Largest, Pane::Types, Pane::Cleanup];

impl Pane {
    fn label(self) -> &'static str {
        match self {
            Pane::Folders => "Folders",
            Pane::Largest => "Largest files",
            Pane::Types => "File types",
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
    _task: Task<()>,
    _ticker: Task<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.progress.cancel();
    }
}

/// What the tabs other than Folders show, for the folder shown.
#[derive(Default)]
struct Analysis {
    largest: Vec<NodeId>,
    types: Types,
    hints: Vec<Hint>,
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
    selected: Option<NodeId>,
    expanded: HashSet<NodeId>,
    rows: Vec<Row>,
    pane: Pane,
    analysis: Option<Analysis>,
    /// Bumped by every change to the tree, so work started on an older tree
    /// knows it is stale.
    version: u64,
    trashing: bool,
    focus: FocusHandle,
    folders_scroll: UniformListScrollHandle,
    largest_scroll: UniformListScrollHandle,
    types_scroll: UniformListScrollHandle,
    hints_scroll: UniformListScrollHandle,
    _analysis_task: Option<Task<()>>,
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
            expanded: HashSet::new(),
            rows: Vec::new(),
            pane: Pane::Folders,
            analysis: None,
            version: 0,
            trashing: false,
            focus: cx.focus_handle(),
            folders_scroll: UniformListScrollHandle::new(),
            largest_scroll: UniformListScrollHandle::new(),
            types_scroll: UniformListScrollHandle::new(),
            hints_scroll: UniformListScrollHandle::new(),
            _analysis_task: None,
        }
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
        self.running = Some(Running {
            path,
            progress,
            expected,
            started: Instant::now(),
            _task: task,
            _ticker: ticker,
        });
        self.error = None;
        self.message = None;
        cx.notify();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(r) = &self.running {
            r.progress.cancel();
        }
        // The scan thread stops at its next folder; nothing waits for it.
        self.running = None;
        cx.notify();
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = &self.tree {
            let path = tree.root_path().to_path_buf();
            self.scan(path, None, cx);
        }
    }

    fn finished(&mut self, result: Result<scan::Scan, ScanError>, cx: &mut Context<Self>) {
        let path = self.running.as_ref().map(|r| r.path.clone());
        self.running = None;
        match result {
            Ok(scan) => {
                self.seconds = scan.seconds;
                self.tree = Some(scan.tree);
                self.current = 0;
                self.selected = None;
                self.expanded.clear();
                self.version += 1;
                self.navigated(cx);
                if let Some(path) = path {
                    cx.emit(ScanEvent::Scanned(path));
                }
            }
            Err(ScanError::Cancelled) => {}
            Err(err) => self.error = Some(err.to_string().into()),
        }
        cx.notify();
    }

    /// The folder shown changed: rebuild the rows and the analysis.
    fn navigated(&mut self, cx: &mut Context<Self>) {
        self.rebuild_rows();
        self.analysis = None;
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let id = self.current;
        let task = cx.background_spawn(async move {
            Analysis {
                largest: analysis::largest_files(&tree, id, LARGEST_SHOWN),
                types: analysis::types(&tree, id),
                hints: analysis::cleanup_hints(&tree, id, HINT_MIN),
            }
        });
        let version = self.version;
        self._analysis_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if this.current == id && this.version == version {
                    this.analysis = Some(result);
                    cx.notify();
                }
            });
        }));
        self.folders_scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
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
        ) {
            for c in tree.children(id) {
                rows.push(Row { id: c, depth });
                if expanded.contains(&c) {
                    add(tree, c, depth + 1, expanded, rows);
                }
            }
        }
        add(tree, self.current, 0, &self.expanded, &mut self.rows);
    }

    /// Shows the folder `id` (or the folder a file is in, with the file
    /// selected).
    fn open(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        if tree.is_dir(id) && tree.note(id) == Note::None {
            self.current = id;
            self.selected = None;
        } else if let Some(parent) = tree.parent(id) {
            self.current = parent;
            self.selected = Some(id);
        }
        self.navigated(cx);
        self.scroll_to_selected(ScrollStrategy::Center);
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        if let Some(parent) = tree.parent(self.current) {
            let from = self.current;
            self.current = parent;
            self.selected = Some(from);
            self.navigated(cx);
            self.scroll_to_selected(ScrollStrategy::Center);
        }
    }

    fn select(&mut self, id: NodeId, cx: &mut Context<Self>) {
        self.selected = Some(id);
        // Selecting in another list shows the item in the tree too.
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
        cx.notify();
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

    fn copy_path(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if let Some(tree) = &self.tree {
            let path = tree.path(id).display().to_string();
            cx.write_to_clipboard(ClipboardItem::new_string(path));
            self.message = Some(("Path copied.".into(), false));
            cx.notify();
        }
    }

    /// Asks, then moves `id` to the bin on a thread of its own.
    fn trash(&mut self, id: NodeId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else {
            return;
        };
        if self.trashing || id == tree.root() {
            return;
        }
        let path = tree.path(id);
        let name = tree.name(id).to_string_lossy().into_owned();
        let what = if tree.is_dir(id) {
            format!(
                "{}, {} files",
                format::size(tree.size(id)),
                format::count(tree.files(id))
            )
        } else {
            format::size(tree.size(id))
        };
        let detail = format!(
            "{}\n{what}\n\nYou can restore it from the {} until it is emptied.",
            path.display(),
            bin_name()
        );
        let button = format!("Move to {}", bin_name());
        let answer = window.prompt(
            PromptLevel::Warning,
            &format!("Move “{name}” to the {}?", bin_name()),
            Some(&detail),
            &[button.as_str(), "Cancel"],
            cx,
        );
        let version = self.version;
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let (tx, rx) = futures::channel::oneshot::channel();
            let thread_path = path.clone();
            std::thread::spawn(move || {
                let _ = tx.send(winnow_core::trash(&thread_path));
            });
            let _ = this.update(cx, |this, cx| {
                this.trashing = true;
                cx.notify();
            });
            let result = rx
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the bin did not answer")));
            let _ = this.update(cx, |this, cx| {
                this.trashing = false;
                match result {
                    Ok(()) => {
                        if this.version == version
                            && let Some(tree) = &mut this.tree
                        {
                            tree.remove(id);
                            this.version += 1;
                            if this.selected == Some(id) {
                                this.selected = None;
                            }
                            // The folder shown may have been inside it.
                            if tree.is_removed(this.current) {
                                this.current = tree.parent(id).unwrap_or(0);
                            }
                            this.navigated(cx);
                        }
                        this.message =
                            Some((format!("Moved {name} to the {}.", bin_name()).into(), false));
                        cx.emit(ScanEvent::Trashed);
                    }
                    Err(err) => this.message = Some((format!("{err:#}").into(), true)),
                }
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
                self.select(self.rows[next].id, cx);
                self.scroll_to_selected(ScrollStrategy::Nearest);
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
            "delete" => {
                if let Some(id) = self.selected {
                    self.trash(id, window, cx);
                }
            }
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
        let pct = r
            .expected
            .filter(|&e| e > 0)
            .map(|e| (bytes as f32 * 100. / e as f32).min(99.));
        let elapsed = r.started.elapsed().as_secs();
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
                    .child(format!("Scanning {}", r.path.display())),
            )
            .child(
                div()
                    .text_2xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format::size(bytes)),
            )
            .child(
                div().w(px(420.)).child(
                    ProgressBar::new("scan-progress")
                        .loading(pct.is_none())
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
                    .w(px(520.))
                    .truncate()
                    .text_xs()
                    .text_align(TextAlign::Center)
                    .text_color(theme.muted_foreground)
                    .child(current.display().to_string()),
            )
            .child(
                Button::new("cancel-scan")
                    .label("Cancel")
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            )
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
                    .child(name),
            );
        }
        row
    }

    /// Where we are, how big it is, and Rescan.
    fn render_header(&self, tree: &Tree, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let skipped = tree.skipped_count();
        let mut summary = format!(
            "{} files · scanned in {:.1} s",
            format::count(tree.files(self.current)),
            self.seconds
        );
        if skipped > 0 {
            summary += &format!(" · {} folders could not be read", format::count(skipped));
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
                                    .pb(px(3.))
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
                            ),
                    ),
            )
            .child(
                Button::new("rescan")
                    .icon(IconName::RefreshCw)
                    .label("Rescan")
                    .small()
                    .outline()
                    .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
            )
    }

    /// The columns every item list shares: size, share, files and date.
    fn size_cells(&self, tree: &Tree, id: NodeId, of: u64, cx: &App) -> [AnyElement; 4] {
        let theme = cx.theme();
        let size = tree.size(id);
        [
            cell(SIZE_W)
                .text_right()
                .child(format::size(size))
                .into_any_element(),
            cell(SHARE_W)
                .text_right()
                .text_color(theme.muted_foreground)
                .child(format::percent(size, of))
                .into_any_element(),
            cell(FILES_W)
                .text_right()
                .text_color(theme.muted_foreground)
                .child(if tree.is_dir(id) {
                    format::count(tree.files(id))
                } else {
                    String::new()
                })
                .into_any_element(),
            cell(DATE_W)
                .text_right()
                .text_color(theme.muted_foreground)
                .child(format::date(tree.modified(id)))
                .into_any_element(),
        ]
    }

    /// A row for one item: its share drawn behind it, selection, clicks and
    /// the right-click menu are added by [`Self::item_row`].
    fn row_base(&self, key: (&'static str, usize), frac: f32, fill: Hsla) -> Stateful<Div> {
        h_flex()
            .id(key)
            .group("row")
            .relative()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_2()
            .text_sm()
            .rounded_md()
            .cursor_default()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(3.))
                    .bottom(px(3.))
                    .rounded_md()
                    .bg(fill)
                    .w(relative(frac.clamp(0., 1.))),
            )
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
                            this.trash(id, window, cx);
                        })),
                )
            })
    }

    /// Selection, clicks and the right-click menu for a row showing `id`.
    fn item_row(&self, row: Stateful<Div>, id: NodeId, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let Some(tree) = &self.tree else {
            return row.into_any_element();
        };
        let selected = self.selected == Some(id);
        let can_open = tree.is_dir(id) && tree.note(id) == Note::None && id != self.current;
        let is_root = id == tree.root();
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
                    this.select(id, cx);
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.open(id, cx);
                } else {
                    this.select(id, cx);
                }
            }))
            .context_menu(move |menu, _, _| {
                let act = |f: fn(&mut ScanView, NodeId, &mut Window, &mut Context<ScanView>)| {
                    let view = view.clone();
                    move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let _ = view.update(cx, |this, cx| f(this, id, window, cx));
                    }
                };
                menu.item(
                    PopupMenuItem::new("Open")
                        .icon(IconName::FolderOpen)
                        .disabled(!can_open)
                        .on_click(act(|this, id, _, cx| this.open(id, cx))),
                )
                .item(
                    PopupMenuItem::new(format!("Show in {}", file_manager_name()))
                        .icon(IconName::ExternalLink)
                        .on_click(act(|this, id, _, cx| this.reveal(id, cx))),
                )
                .item(
                    PopupMenuItem::new("Copy path")
                        .icon(IconName::Copy)
                        .on_click(act(|this, id, _, cx| this.copy_path(id, cx))),
                )
                .separator()
                .item(
                    PopupMenuItem::new(format!("Move to {}…", bin_name()))
                        .icon(IconName::Trash)
                        .danger()
                        .disabled(is_root)
                        .on_click(act(|this, id, window, cx| this.trash(id, window, cx))),
                )
            })
            .into_any_element()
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
        let fill = share_fill(&theme);
        range
            .filter_map(|i| self.rows.get(i).copied().map(|r| (i, r)))
            .map(|(i, row)| {
                let id = row.id;
                let parent_size = tree.parent(id).map_or(0, |p| tree.size(p));
                let frac = share(tree.size(id), parent_size);
                let dir = tree.is_dir(id);
                let note = tree.note(id);
                let can_open = dir && note == Note::None && !tree.children(id).is_empty();
                let expanded = self.expanded.contains(&id);
                let chevron = div()
                    .id(("chevron", i))
                    .w(px(16.))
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
                    IconName::Folder
                } else {
                    file_icon(&tree, id)
                };
                let cells = self.size_cells(&tree, id, parent_size, cx);
                let row = self
                    .row_base(("folder-row", i), frac, fill)
                    .child(div().w(px(16. * f32::from(row.depth))).flex_shrink_0())
                    .child(chevron)
                    .child(Icon::new(icon).small().text_color(if dir {
                        theme.blue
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

    fn render_largest_rows(
        &mut self,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (Some(tree), Some(a)) = (self.tree.clone(), self.analysis.as_ref()) else {
            return Vec::new();
        };
        let ids: Vec<NodeId> = range
            .clone()
            .filter_map(|i| a.largest.get(i).copied())
            .collect();
        let theme = cx.theme().clone();
        let fill = share_fill(&theme);
        let of = tree.size(self.current);
        let base = tree.path(self.current);
        range
            .zip(ids)
            .map(|(i, id)| {
                let folder = tree
                    .parent(id)
                    .map(|p| tree.path(p))
                    .and_then(|p| p.strip_prefix(&base).ok().map(|r| r.display().to_string()))
                    .unwrap_or_default();
                let cells = self.size_cells(&tree, id, of, cx);
                let row = self
                    .row_base(("largest-row", i), share(tree.size(id), of), fill)
                    .child(
                        Icon::new(file_icon(&tree, id))
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(name_and_note(
                        tree.name(id).to_string_lossy().into_owned(),
                        Some(folder),
                        theme.muted_foreground,
                    ))
                    .child(self.row_actions(id, i, cx))
                    .children(cells);
                self.item_row(row, id, cx)
            })
            .collect()
    }

    fn render_hint_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (Some(tree), Some(a)) = (self.tree.clone(), self.analysis.as_ref()) else {
            return Vec::new();
        };
        let hints: Vec<Hint> = range
            .clone()
            .filter_map(|i| a.hints.get(i).cloned())
            .collect();
        let theme = cx.theme().clone();
        let fill = share_fill(&theme);
        let of = tree.size(self.current);
        range
            .zip(hints)
            .map(|(i, h)| {
                let cells = self.size_cells(&tree, h.node, of, cx);
                let row = self
                    .row_base(("hint-row", i), share(h.size, of), fill)
                    .h(px(ROW_HEIGHT * 2.))
                    .child(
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
                    )
                    .child(self.row_actions(h.node, i, cx))
                    .children(cells);
                self.item_row(row, h.node, cx)
            })
            .collect()
    }

    /// A row of the file types tab: a category or an extension.
    fn type_row(
        &self,
        key: (&'static str, usize),
        lead: AnyElement,
        line: TypeLine,
        of: u64,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let TypeLine {
            label,
            note,
            size,
            files,
            color,
        } = line;
        self.row_base(key, share(size, of), color.opacity(0.22))
            .hover(|d| d.bg(theme.list_hover))
            .child(lead)
            .child(name_and_note(
                label,
                note.map(str::to_string),
                theme.muted_foreground,
            ))
            .child(cell(SIZE_W).text_right().child(format::size(size)))
            .child(
                cell(SHARE_W)
                    .text_right()
                    .text_color(theme.muted_foreground)
                    .child(format::percent(size, of)),
            )
            .child(
                cell(FILES_W)
                    .text_right()
                    .text_color(theme.muted_foreground)
                    .child(format::count(files)),
            )
            .child(cell(DATE_W))
            .into_any_element()
    }

    fn render_type_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (Some(tree), Some(a)) = (self.tree.as_ref(), self.analysis.as_ref()) else {
            return Vec::new();
        };
        let of = tree.size(self.current);
        range
            .filter_map(|i| a.types.extensions.get(i).map(|t| (i, t)))
            .map(|(i, t)| {
                let name = if t.ext.is_empty() {
                    "(no extension)".to_string()
                } else {
                    format!(".{}", t.ext)
                };
                self.type_row(
                    ("type-row", i),
                    div().w(px(16.)).flex_shrink_0().into_any_element(),
                    TypeLine {
                        label: name,
                        note: Some(t.category.label()),
                        size: t.size,
                        files: t.files,
                        color: category_color(t.category),
                    },
                    of,
                    cx,
                )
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
                with_header(
                    "Name",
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
                Some(a) => with_header(
                    "File and folder",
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
            Pane::Types => match &self.analysis {
                None => waiting("Adding up file types…"),
                Some(a) => {
                    let of = self.tree.as_ref().map_or(0, |t| t.size(self.current));
                    let cats: Vec<AnyElement> = a
                        .types
                        .categories
                        .iter()
                        .enumerate()
                        .map(|(i, c)| {
                            let color = category_color(c.category);
                            self.type_row(
                                ("category-row", i),
                                div()
                                    .size(px(10.))
                                    .mx(px(3.))
                                    .rounded_full()
                                    .flex_shrink_0()
                                    .bg(color)
                                    .into_any_element(),
                                TypeLine {
                                    label: c.category.label().to_string(),
                                    note: None,
                                    size: c.size,
                                    files: c.files,
                                    color,
                                },
                                of,
                                cx,
                            )
                        })
                        .collect();
                    let count = a.types.extensions.len();
                    let mut list = v_flex().size_full().child(column_header("Category", cx));
                    list = list
                        .child(v_flex().flex_shrink_0().py_1().children(cats))
                        .child(column_header("Extension", cx))
                        .child(
                            div().flex_1().min_h_0().child(
                                uniform_list(
                                    "types",
                                    count,
                                    cx.processor(|this, range, _, cx| {
                                        this.render_type_rows(range, cx)
                                    }),
                                )
                                .track_scroll(&self.types_scroll)
                                .size_full(),
                            ),
                        );
                    list.into_any_element()
                }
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
                        .max_w(px(420.))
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
        let body = if let Some(running) = self.running.take() {
            let el = self.render_progress(&running, cx);
            self.running = Some(running);
            el
        } else {
            self.render_results(cx)
        };
        div().size_full().child(body)
    }
}

/// What a row of the file types tab shows.
struct TypeLine {
    label: String,
    note: Option<&'static str>,
    size: u64,
    files: u64,
    color: Hsla,
}

const SIZE_W: f32 = 76.;
const SHARE_W: f32 = 52.;
const FILES_W: f32 = 76.;
const DATE_W: f32 = 84.;

/// The row naming the columns `size_cells` draws.
fn column_header(first: &'static str, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .flex_shrink_0()
        .h(px(22.))
        .px_2()
        .gap_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(div().flex_1().min_w_0().pl(px(22.)).child(first))
        .child(cell(SIZE_W).text_right().child("Size"))
        .child(cell(SHARE_W).text_right().child("Share"))
        .child(cell(FILES_W).text_right().child("Files"))
        .child(cell(DATE_W).text_right().child("Modified"))
}

/// A list under its column names.
fn with_header(first: &'static str, list: impl IntoElement, cx: &App) -> AnyElement {
    v_flex()
        .size_full()
        .child(column_header(first, cx))
        .child(div().flex_1().min_h_0().child(list))
        .into_any_element()
}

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
    div().w(px(width)).flex_shrink_0().truncate()
}

/// How much of `of` a size is, from 0 to 1.
fn share(size: u64, of: u64) -> f32 {
    if of > 0 { size as f32 / of as f32 } else { 0. }
}

/// The tint drawn behind a row to show its share of the folder.
fn share_fill(theme: &gpui_kit::component::Theme) -> Hsla {
    theme.blue.opacity(0.14)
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

/// A steady colour per file category.
fn category_color(c: analysis::Category) -> Hsla {
    use analysis::Category::*;
    let hue = match c {
        Video => 0.97,
        Audio => 0.83,
        Images => 0.12,
        Documents => 0.58,
        Archives => 0.08,
        DiskImages => 0.0,
        Code => 0.33,
        Programs => 0.7,
        Data => 0.5,
        Other => 0.6,
    };
    let sat = if c == Other { 0.08 } else { 0.55 };
    hsla(hue, sat, 0.55, 1.)
}
