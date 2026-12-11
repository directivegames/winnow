//! The sidebar: the machine's drives with their space, a button to pick a
//! folder, and the places scanned lately. Choosing one emits
//! [`LocationEvent::Scan`].

use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use winnow_core::{Volume, format};

use crate::zoom::u;

pub enum LocationEvent {
    /// Scan this folder. `expected` is the used space when it is a whole
    /// drive, so progress can show how far along the scan is.
    Scan {
        path: PathBuf,
        expected: Option<u64>,
    },
}

impl EventEmitter<LocationEvent> for Locations {}

pub struct Locations {
    volumes: Option<Vec<Volume>>,
    recent: Vec<PathBuf>,
    /// The location being scanned or shown, to mark it.
    active: Option<PathBuf>,
    _load: Option<Task<()>>,
}

impl Locations {
    pub fn new(recent: Vec<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            volumes: None,
            recent,
            active: None,
            _load: None,
        };
        this.refresh(cx);
        this
    }

    /// Reads the drives again, in the background: a network drive can take
    /// a while to answer.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_spawn(async move { winnow_core::volumes() });
        self._load = Some(cx.spawn(async move |this, cx| {
            let volumes = task.await;
            let _ = this.update(cx, |this, cx| {
                this.volumes = Some(volumes);
                cx.notify();
            });
        }));
    }

    pub fn set_recent(&mut self, recent: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.recent = recent;
        cx.notify();
    }

    /// The folder or drive being shown.
    pub fn active(&self) -> Option<&std::path::Path> {
        self.active.as_deref()
    }

    pub fn set_active(&mut self, active: Option<PathBuf>, cx: &mut Context<Self>) {
        self.active = active;
        cx.notify();
    }

    /// The used space of the drive whose scan folder is `path`.
    pub fn expected_bytes(&self, path: &std::path::Path) -> Option<u64> {
        self.volumes
            .as_ref()?
            .iter()
            .find(|v| v.scan_path == path)
            .map(Volume::used)
    }

    fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let answer = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Scan".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = answer.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    let expected = this.expected_bytes(&path);
                    cx.emit(LocationEvent::Scan { path, expected });
                });
            }
        })
        .detach();
    }

    fn render_volume(&self, i: usize, v: &Volume, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let used = v.used();
        let pct = if v.total > 0 {
            used as f32 * 100. / v.total as f32
        } else {
            0.
        };
        let active = self.active.as_deref() == Some(v.scan_path.as_path());
        // Nearly full drives stand out.
        let fill = if pct >= 90. {
            theme.warning
        } else {
            theme.blue
        };
        let path = v.scan_path.clone();
        let expected = Some(used);
        v_flex()
            .id(("volume", i))
            .px_2()
            .py_1p5()
            .rounded_md()
            .cursor_pointer()
            .when(active, |d| d.bg(theme.sidebar_accent))
            .when(!active, |d| d.hover(|d| d.bg(theme.list_hover)))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(LocationEvent::Scan {
                    path: path.clone(),
                    expected,
                });
            }))
            .child(div().truncate().text_sm().child(v.name.clone()))
            .child(
                div()
                    .my_1p5()
                    .h(u(4.))
                    .rounded_full()
                    .bg(theme.muted)
                    .child(
                        div()
                            .h_full()
                            .rounded_full()
                            .bg(fill)
                            .w(relative((pct / 100.).clamp(0., 1.))),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} free of {}",
                        format::size(v.free),
                        format::size(v.total)
                    )),
            )
    }
}

impl Render for Locations {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let heading = |text: &'static str| {
            div()
                .px_2()
                .pt_3()
                .pb_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let volumes: Vec<AnyElement> = match &self.volumes {
            None => vec![
                div()
                    .px_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Reading drives…")
                    .into_any_element(),
            ],
            Some(list) => list
                .clone()
                .iter()
                .enumerate()
                .map(|(i, v)| self.render_volume(i, v, cx).into_any_element())
                .collect(),
        };
        let recent: Vec<AnyElement> = self
            .recent
            .iter()
            .enumerate()
            .map(|(i, path)| {
                let p = path.clone();
                let active = self.active.as_deref() == Some(path.as_path());
                let full: SharedString = path.display().to_string().into();
                // The folder's own name; a drive root has none.
                let name = path
                    .file_name()
                    .map_or_else(|| full.to_string(), |n| n.to_string_lossy().into_owned());
                h_flex()
                    .id(("recent", i))
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .when(active, |d| {
                        d.bg(theme.sidebar_accent).text_color(theme.foreground)
                    })
                    .when(!active, |d| {
                        d.hover(|d| d.bg(theme.list_hover).text_color(theme.foreground))
                    })
                    .tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let expected = this.expected_bytes(&p);
                        cx.emit(LocationEvent::Scan {
                            path: p.clone(),
                            expected,
                        });
                    }))
                    .child(Icon::new(IconName::Folder).small())
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
                    .into_any_element()
            })
            .collect();
        v_flex()
            .id("locations")
            .size_full()
            .p_2()
            .gap_1()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .child(heading("Drives"))
                    .child(div().flex_1())
                    .child(
                        Button::new("refresh-drives")
                            .icon(IconName::RefreshCw)
                            .ghost()
                            .xsmall()
                            .tooltip("Read the drives again")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .children(volumes)
            .child(
                div().pt_2().px_1().child(
                    Button::new("pick-folder")
                        .icon(IconName::FolderSearch)
                        .label("Scan a folder…")
                        .small()
                        .outline()
                        .w_full()
                        .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx))),
                ),
            )
            .when(!recent.is_empty(), |d| {
                d.child(heading("Recent")).children(recent)
            })
    }
}
