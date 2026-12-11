//! The scan of one location: progress while it runs, then the folder tree,
//! the largest files, space by file type and clean-up hints for the folder
//! shown, a treemap of it, and actions on the selected item.

use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::progress::Progress as ProgressBar;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use winnow_core::analysis::{self, Hint, Types};
use winnow_core::scan::{self, Progress, ProgressView, ScanError};
use winnow_core::tree::{NodeId, Note, Tree};
use winnow_core::{bin_name, file_manager_name, format};

use crate::treemap::MapCache;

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
    /// A line about the last action, shown above the status bar.
    message: Option<(SharedString, bool)>,
    pub(crate) tree: Option<Tree>,
    seconds: f64,
    /// The folder shown.
    pub(crate) current: NodeId,
    pub(crate) selected: Option<NodeId>,
    expanded: HashSet<NodeId>,
    rows: Vec<Row>,
    pane: Pane,
    analysis: Option<Analysis>,
    /// Bumped by every change to the tree, so cached layouts know they are
    /// stale.
    pub(crate) version: u64,
    pub(crate) map: MapCache,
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
            map: MapCache::default(),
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
    pub(crate) fn open(&mut self, id: NodeId, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        if tree.is_dir(id) && tree.note(id) == Note::None {
            self.current = id;
            self.selected = None;
        } else if let Some(parent) = tree.parent(id) {
            self.current = parent;
            self.selected = Some(id);
        }
        self.navigated(cx);
        self.scroll_to_selected();
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else { return };
        if let Some(parent) = tree.parent(self.current) {
            let from = self.current;
            self.current = parent;
            self.selected = Some(from);
            self.navigated(cx);
            self.scroll_to_selected();
        }
    }

    pub(crate) fn select(&mut self, id: NodeId, cx: &mut Context<Self>) {
        self.selected = Some(id);
        // Selecting in the treemap or a list shows the item in the tree.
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
        self.scroll_to_selected();
        cx.notify();
    }

    fn scroll_to_selected(&mut self) {
        if let Some(sel) = self.selected
            && let Some(i) = self.rows.iter().position(|r| r.id == sel)
        {
            self.folders_scroll
                .scroll_to_item(i, ScrollStrategy::Center);
        }
    }

    fn toggle(&mut self, id: NodeId, cx: &mut Context<Self>) {
        if !self.expanded.remove(&id) {
            self.expanded.insert(id);
        }
        self.rebuild_rows();
        cx.notify();
    }

    fn reveal(&mut self, cx: &mut Context<Self>) {
        if let (Some(tree), Some(id)) = (&self.tree, self.selected) {
            cx.reveal_path(&tree.path(id));
        }
    }

    /// Asks, then moves the selected item to the bin on a thread of its own.
    fn trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(tree), Some(id)) = (&self.tree, self.selected) else {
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
                    }
                }
            }
            "enter" => {
                if let Some(id) = self.selected {
                    self.open(id, cx);
                }
            }
            "backspace" => self.up(cx),
            "delete" => self.trash(window, cx),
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
                    .text_lg()
                    .child(format!("Scanning {}", r.path.display())),
            )
            .child(
                div().w(px(420.)).child(
                    ProgressBar::new("scan-progress")
                        .loading(pct.is_none())
                        .value(pct.unwrap_or(0.)),
                ),
            )
            .child(div().text_sm().child(format!(
                "{} files in {} folders, {}",
                format::count(files),
                format::count(dirs),
                format::size(bytes)
            )))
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
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if skipped > 0 {
                        format!("{elapsed} s · {skipped} folders could not be read")
                    } else {
                        format!("{elapsed} s")
                    }),
            )
            .child(
                Button::new("cancel-scan")
                    .label("Cancel")
                    .small()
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
            .child(Icon::new(IconName::ChartPie).large())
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
            .gap_1()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_sm();
        for (i, id) in chain.into_iter().enumerate() {
            if i > 0 {
                row = row.child(
                    Icon::new(IconName::ChevronRight)
                        .xsmall()
                        .text_color(theme.muted_foreground),
                );
            }
            let name = tree.name(id).to_string_lossy().into_owned();
            row = row.child(
                div()
                    .id(("crumb", i))
                    .px_1()
                    .rounded_sm()
                    .flex_shrink_0()
                    .when(i == last, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(i != last, |d| {
                        d.cursor_pointer()
                            .text_color(theme.muted_foreground)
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

    fn render_header(&self, tree: &Tree, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("up")
                    .icon(IconName::ArrowUp)
                    .ghost()
                    .small()
                    .disabled(tree.parent(self.current).is_none())
                    .tooltip("Up one folder (Backspace)")
                    .on_click(cx.listener(|this, _, _, cx| this.up(cx))),
            )
            .child(self.render_breadcrumb(tree, cx))
            .child(
                div()
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} · {} files",
                        format::size(tree.size(self.current)),
                        format::count(tree.files(self.current))
                    )),
            )
            .child(
                Button::new("rescan")
                    .icon(IconName::RefreshCw)
                    .ghost()
                    .small()
                    .tooltip("Scan again")
                    .on_click(cx.listener(|this, _, _, cx| this.rescan(cx))),
            )
    }

    /// The columns every list shares: size bar, size, share of the folder,
    /// files and date.
    fn size_cells(&self, tree: &Tree, id: NodeId, of: u64, cx: &App) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let size = tree.size(id);
        let frac = if of > 0 { size as f32 / of as f32 } else { 0. };
        vec![
            div()
                .w(px(70.))
                .flex_shrink_0()
                .h(px(8.))
                .rounded_sm()
                .bg(theme.muted)
                .child(
                    div()
                        .h_full()
                        .rounded_sm()
                        .bg(theme.progress_bar)
                        .w(relative(frac.clamp(0., 1.))),
                )
                .into_any_element(),
            cell(80.)
                .text_right()
                .child(format::size(size))
                .into_any_element(),
            cell(52.)
                .text_right()
                .text_color(theme.muted_foreground)
                .child(format::percent(size, of))
                .into_any_element(),
            cell(80.)
                .text_right()
                .text_color(theme.muted_foreground)
                .child(if tree.is_dir(id) {
                    format::count(tree.files(id))
                } else {
                    String::new()
                })
                .into_any_element(),
            cell(84.)
                .text_right()
                .text_color(theme.muted_foreground)
                .child(format::date(tree.modified(id)))
                .into_any_element(),
        ]
    }

    fn row_shell(
        &self,
        id: NodeId,
        key: (&'static str, usize),
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let theme = cx.theme().clone();
        let selected = self.selected == Some(id);
        h_flex()
            .w_full()
            .id(key)
            .h(px(ROW_HEIGHT))
            .px_2()
            .gap_2()
            .text_sm()
            .cursor_default()
            .when(selected, |d| d.bg(theme.list_active))
            .when(!selected, |d| d.hover(|d| d.bg(theme.list_hover)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.open(id, cx);
                } else {
                    this.select(id, cx);
                }
            }))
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
                let parent_size = tree.parent(id).map_or(0, |p| tree.size(p));
                let dir = tree.is_dir(id);
                let note = tree.note(id);
                let can_open = dir && note == Note::None && !tree.children(id).is_empty();
                let expanded = self.expanded.contains(&id);
                let chevron =
                    div()
                        .id(("chevron", i))
                        .w(px(16.))
                        .flex_shrink_0()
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
                    IconName::File
                };
                let mut cells = self.size_cells(&tree, id, parent_size, cx);
                self.row_shell(id, ("folder-row", i), cx)
                    .child(div().w(px(16. * f32::from(row.depth))).flex_shrink_0())
                    .child(chevron)
                    .child(Icon::new(icon).small().text_color(if dir {
                        theme.primary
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
                            cell(110.)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t),
                        )
                    })
                    .children(cells.drain(..))
                    .into_any_element()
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
                let mut cells = self.size_cells(&tree, id, of, cx);
                self.row_shell(id, ("largest-row", i), cx)
                    .child(
                        Icon::new(IconName::File)
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .w(relative(0.35))
                            .min_w_0()
                            .truncate()
                            .child(tree.name(id).to_string_lossy().into_owned()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(folder),
                    )
                    .children(cells.drain(..))
                    .into_any_element()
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
        let of = tree.size(self.current);
        range
            .zip(hints)
            .map(|(i, h)| {
                let mut cells = self.size_cells(&tree, h.node, of, cx);
                self.row_shell(h.node, ("hint-row", i), cx)
                    .h(px(ROW_HEIGHT * 2.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(h.kind.label()),
                                    )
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
                    .children(cells.drain(..))
                    .into_any_element()
            })
            .collect()
    }

    fn render_type_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (Some(tree), Some(a)) = (self.tree.as_ref(), self.analysis.as_ref()) else {
            return Vec::new();
        };
        let theme = cx.theme().clone();
        let of = tree.size(self.current);
        range
            .filter_map(|i| a.types.extensions.get(i).map(|t| (i, t)))
            .map(|(i, t)| {
                let frac = if of > 0 {
                    t.size as f32 / of as f32
                } else {
                    0.
                };
                h_flex()
                    .id(("type-row", i))
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .px_2()
                    .gap_2()
                    .text_sm()
                    .hover(|d| d.bg(theme.list_hover))
                    .child(div().w(px(120.)).flex_shrink_0().truncate().child(
                        if t.ext.is_empty() {
                            "(no extension)".to_string()
                        } else {
                            format!(".{}", t.ext)
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(t.category.label()),
                    )
                    .child(bar(frac, category_color(t.category), cx))
                    .child(cell(80.).text_right().child(format::size(t.size)))
                    .child(
                        cell(52.)
                            .text_right()
                            .text_color(theme.muted_foreground)
                            .child(format::percent(t.size, of)),
                    )
                    .child(
                        cell(100.)
                            .text_right()
                            .text_color(theme.muted_foreground)
                            .child(format!("{} files", format::count(t.files))),
                    )
                    .into_any_element()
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
                        .map(|c| {
                            let frac = if of > 0 {
                                c.size as f32 / of as f32
                            } else {
                                0.
                            };
                            h_flex()
                                .h(px(ROW_HEIGHT))
                                .px_2()
                                .gap_2()
                                .text_sm()
                                .child(
                                    div()
                                        .size(px(10.))
                                        .rounded_sm()
                                        .flex_shrink_0()
                                        .bg(category_color(c.category)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(c.category.label()),
                                )
                                .child(bar(frac, category_color(c.category), cx))
                                .child(cell(80.).text_right().child(format::size(c.size)))
                                .child(
                                    cell(52.)
                                        .text_right()
                                        .text_color(theme.muted_foreground)
                                        .child(format::percent(c.size, of)),
                                )
                                .child(
                                    cell(100.)
                                        .text_right()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("{} files", format::count(c.files))),
                                )
                                .into_any_element()
                        })
                        .collect();
                    let count = a.types.extensions.len();
                    v_flex()
                        .size_full()
                        .child(v_flex().flex_shrink_0().py_1().children(cats))
                        .child(
                            div()
                                .px_2()
                                .py_1()
                                .border_t_1()
                                .border_color(theme.border)
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child("BY EXTENSION"),
                        )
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
                        )
                        .into_any_element()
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
                                .py_1()
                                .text_xs()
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

    fn render_selection(&self, tree: &Tree, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selected = self.selected.filter(|&id| !tree.is_removed(id));
        let path = selected.map(|id| tree.path(id));
        let can_open = selected.is_some_and(|id| tree.is_dir(id) && tree.note(id) == Note::None);
        let can_trash = selected.is_some_and(|id| id != tree.root()) && !self.trashing;
        h_flex()
            .gap_2()
            .px_3()
            .py_1p5()
            .border_t_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .when(path.is_none(), |d| d.text_color(theme.muted_foreground))
                    .child(match (selected, &path) {
                        (Some(id), Some(p)) => {
                            format!("{}  ({})", p.display(), format::size(tree.size(id)))
                        }
                        _ => "Select a folder or file.".into(),
                    }),
            )
            .when_some(self.message.clone(), |d, (msg, bad)| {
                d.child(
                    div()
                        .max_w(px(360.))
                        .truncate()
                        .text_xs()
                        .text_color(if bad {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(msg),
                )
            })
            .child(
                Button::new("open")
                    .icon(IconName::FolderOpen)
                    .label("Open")
                    .small()
                    .disabled(!can_open)
                    .tooltip("Show this folder (Enter or double-click)")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(id) = this.selected {
                            this.open(id, cx);
                        }
                    })),
            )
            .child(
                Button::new("reveal")
                    .icon(IconName::ExternalLink)
                    .label(format!("Show in {}", file_manager_name()))
                    .small()
                    .disabled(selected.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.reveal(cx))),
            )
            .child(
                Button::new("trash")
                    .icon(IconName::Trash)
                    .label(format!("Move to {}…", bin_name()))
                    .small()
                    .danger()
                    .loading(self.trashing)
                    .disabled(!can_trash)
                    .tooltip("Asks first (Delete)")
                    .on_click(cx.listener(|this, _, window, cx| this.trash(window, cx))),
            )
    }

    fn render_results(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(tree) = self.tree.clone() else {
            return self.render_empty(cx);
        };
        let theme = cx.theme().clone();
        let selected_pane = PANES.iter().position(|&p| p == self.pane).unwrap_or(0);
        let tabs = TabBar::new("panes")
            .underline()
            .selected_index(selected_pane)
            .children(PANES.iter().map(|p| Tab::new().label(p.label())))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                this.pane = PANES[*i];
                cx.notify();
            }));
        let skipped = tree.skipped_count();
        let summary = format!(
            "Scanned in {:.1} s{}",
            self.seconds,
            if skipped > 0 {
                format!(
                    " · {} folders could not be read (no permission)",
                    format::count(skipped)
                )
            } else {
                String::new()
            }
        );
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
        v_flex()
            .size_full()
            .child(self.render_header(&tree, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .border_r_1()
                            .border_color(theme.border)
                            .child(tabs)
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .track_focus(&self.focus)
                                    .on_key_down(cx.listener(Self::on_key_down))
                                    .child(self.render_pane(cx)),
                            ),
                    )
                    .child(
                        v_flex()
                            .w(relative(0.42))
                            .flex_shrink_0()
                            .h_full()
                            .p_2()
                            .gap_1()
                            .child(self.render_treemap(cx))
                            .child(
                                div()
                                    .id("scan-summary")
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(summary)
                                    .when_some(skipped_tip, |d, tip| {
                                        d.tooltip(move |window, cx| {
                                            gpui_kit::component::tooltip::Tooltip::new(tip.clone())
                                                .build(window, cx)
                                        })
                                    }),
                            ),
                    ),
            )
            .child(self.render_selection(&tree, cx))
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

/// A list under a header row naming the columns `size_cells` draws.
fn with_header(first: &'static str, list: impl IntoElement, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .size_full()
        .child(
            h_flex()
                .w_full()
                .flex_shrink_0()
                .h(px(ROW_HEIGHT))
                .px_2()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .border_b_1()
                .border_color(theme.border)
                .child(div().flex_1().min_w_0().pl(px(20.)).child(first))
                .child(div().w(px(70.)).flex_shrink_0())
                .child(cell(80.).text_right().child("Size"))
                .child(cell(52.).text_right().child("Share"))
                .child(cell(80.).text_right().child("Files"))
                .child(cell(84.).text_right().child("Modified")),
        )
        .child(div().flex_1().min_h_0().child(list))
        .into_any_element()
}

/// A fixed-width table cell.
fn cell(width: f32) -> Div {
    div().w(px(width)).flex_shrink_0().truncate()
}

/// A small horizontal bar filled to `frac`.
fn bar(frac: f32, color: Hsla, cx: &App) -> Div {
    div()
        .w(px(90.))
        .flex_shrink_0()
        .h(px(8.))
        .rounded_sm()
        .bg(cx.theme().muted)
        .child(
            div()
                .h_full()
                .rounded_sm()
                .bg(color)
                .w(relative(frac.clamp(0., 1.))),
        )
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

/// A steady colour per file category, for the type list and the treemap.
pub fn category_color(c: analysis::Category) -> Hsla {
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
    hsla(hue, sat, 0.5, 1.)
}
