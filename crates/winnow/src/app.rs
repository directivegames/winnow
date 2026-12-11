//! The main window: the drives on the left, the scan on the right, and a
//! status bar with the version and the update offer (dg-ui's) and the theme
//! picker.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::collections::HashMap;
use std::path::PathBuf;
use winnow_core::settings::{Settings, ThemeChoice, WindowPlace};

use crate::locations::{LocationEvent, Locations};
use crate::scan_view::{ScanEvent, ScanView};
use crate::zoom::{self, ZoomIn, ZoomOut, ZoomReset, u};
use dg_ui::theme::Appearance;
use dg_ui::update::UpdateStatus;

pub struct MainView {
    settings: Settings,
    locations: Entity<Locations>,
    /// The scan shown.
    scan: Entity<ScanView>,
    /// Every location scanned since Winnow started, so going back to one
    /// shows it again without a new scan. Scans still running keep going.
    scans: HashMap<PathBuf, (Entity<ScanView>, Subscription)>,
    updater: Entity<UpdateStatus>,
    _subscriptions: Vec<Subscription>,
}

impl MainView {
    /// `scan_first` is a folder from the command line, scanned at once.
    pub fn new(
        settings: Settings,
        scan_first: Option<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        apply_theme(settings.theme, window, cx);
        zoom::apply(settings.ui_scale, cx);
        let recent = settings.recent.clone();
        let locations = cx.new(|cx| Locations::new(recent, cx));
        // The new version scans the folder shown again.
        let shown = locations.downgrade();
        let updater = cx.new(|cx| {
            UpdateStatus::new(&crate::SPEC, "Winnow", cx).on_restart(move |restart, _, cx| {
                let folder = shown
                    .upgrade()
                    .and_then(|l| l.read(cx).active().map(std::path::Path::to_path_buf));
                let mut setup = dg_update::Setup::default();
                let mut args = Vec::new();
                if let Some(folder) = folder {
                    // `RelaunchParams` in platform/windows/installer.iss.
                    setup
                        .params
                        .push(("OPEN".into(), folder.display().to_string()));
                    args.push(folder.into_os_string());
                }
                restart.now(&setup, &args, cx);
            })
        });
        // Empty until a location is chosen.
        let scan = cx.new(ScanView::new);
        let on_location = cx.subscribe(&locations, |this, _, event: &LocationEvent, cx| {
            let LocationEvent::Scan { path, expected } = event;
            this.show(path.clone(), *expected, cx);
        });
        // Follow the system's light or dark mode while the setting says so.
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            apply_theme(this.settings.theme, window, cx);
            zoom::apply(this.settings.ui_scale, cx);
        });
        // Remember where the window was when it closes, for the next start.
        let view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let b = window.bounds();
            let _ = view.update(cx, |this, _| {
                this.settings.window = Some(WindowPlace {
                    x: f32::from(b.origin.x),
                    y: f32::from(b.origin.y),
                    width: f32::from(b.size.width),
                    height: f32::from(b.size.height),
                });
                // A failed save only loses the place.
                let _ = this.settings.save(&Settings::default_file());
            });
            true
        });
        let mut this = Self {
            settings,
            locations,
            scan,
            scans: HashMap::new(),
            updater,
            _subscriptions: vec![appearance, on_location],
        };
        if let Some(path) = scan_first {
            // A path relative to where Winnow was started.
            let path = std::path::absolute(&path).unwrap_or(path);
            this.show(path, None, cx);
        }
        this
    }

    /// Shows the scan of `path`: the one kept from before, or a new one when
    /// there is none (or it failed or was cancelled). Rescan makes it fresh.
    fn show(&mut self, path: PathBuf, expected: Option<u64>, cx: &mut Context<Self>) {
        self.locations
            .update(cx, |l, cx| l.set_active(Some(path.clone()), cx));
        let view = match self.scans.get(&path) {
            Some((view, _)) => view.clone(),
            None => {
                let view = cx.new(ScanView::new);
                let events = cx.subscribe(&view, Self::on_scan_event);
                self.scans.insert(path.clone(), (view.clone(), events));
                view
            }
        };
        if !view.read(cx).has_scan() {
            view.update(cx, |s, cx| s.scan(path, expected, cx));
        }
        self.scan = view;
        cx.notify();
    }

    fn on_scan_event(&mut self, _: Entity<ScanView>, event: &ScanEvent, cx: &mut Context<Self>) {
        match event {
            ScanEvent::Scanned(path) => {
                self.settings.add_recent(path);
                // A failed save only loses the list.
                let _ = self.settings.save(&Settings::default_file());
                let recent = self.settings.recent.clone();
                self.locations.update(cx, |l, cx| l.set_recent(recent, cx));
            }
            ScanEvent::Trashed => self.locations.update(cx, |l, cx| l.refresh(cx)),
        }
    }
}

/// Where the window opens: where it was last time, or in the middle of the
/// main screen.
pub fn window_bounds(settings: &Settings, cx: &App) -> WindowBounds {
    match settings.window {
        Some(p) if p.width >= 200. && p.height >= 150. => WindowBounds::Windowed(Bounds {
            origin: point(px(p.x), px(p.y)),
            size: size(px(p.width), px(p.height)),
        }),
        _ => WindowBounds::centered(None, size(px(1280.), px(800.)), cx),
    }
}

/// Shows the theme the settings pick, with dg-ui's themes: GitHub Dark is
/// the dark one.
fn apply_theme(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    let appearance = match choice {
        ThemeChoice::System => Appearance::System,
        ThemeChoice::Light => Appearance::Light,
        ThemeChoice::Dark => Appearance::Dark,
    };
    dg_ui::theme::apply(appearance, None, None, window, cx);
}

impl MainView {
    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.theme = choice;
        // A failed save only loses the choice.
        let _ = self.settings.save(&Settings::default_file());
        apply_theme(choice, window, cx);
        // A theme change resets the font size, which carries the UI size.
        zoom::apply(self.settings.ui_scale, cx);
        cx.notify();
    }

    fn set_ui_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.settings.ui_scale = scale.clamp(zoom::MIN, zoom::MAX);
        // A failed save only loses the size.
        let _ = self.settings.save(&Settings::default_file());
        zoom::apply(self.settings.ui_scale, cx);
        cx.notify();
    }

    fn render_theme_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.settings.theme;
        let view = cx.entity().downgrade();
        Button::new("theme")
            .icon(IconName::Palette)
            .label(current.label())
            .ghost()
            .xsmall()
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                ThemeChoice::ALL.iter().fold(menu, |menu, &choice| {
                    let view = view.clone();
                    menu.item(
                        PopupMenuItem::new(choice.label())
                            .checked(choice == current)
                            .on_click(move |_, window, cx| {
                                let _ =
                                    view.update(cx, |this, cx| this.set_theme(choice, window, cx));
                            }),
                    )
                })
            })
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let scale = self.settings.ui_scale;
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                this.set_ui_scale(zoom::step(this.settings.ui_scale, true), cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                this.set_ui_scale(zoom::step(this.settings.ui_scale, false), cx)
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| this.set_ui_scale(1., cx)))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .w(u(250.))
                            .flex_shrink_0()
                            .h_full()
                            .border_r_1()
                            .border_color(theme.sidebar_border)
                            .bg(theme.sidebar)
                            .child(self.locations.clone()),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(self.scan.clone())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_0p5()
                    .border_t_1()
                    .border_color(theme.status_bar_border)
                    .bg(theme.status_bar)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.updater.clone())
                    .child(div().flex_1())
                    // The UI size, when it is not 100%; a click resets it.
                    .when((scale - 1.).abs() > 0.01, |d| {
                        d.child(
                            Button::new("ui-size")
                                .label(format!("{:.0}%", scale * 100.))
                                .ghost()
                                .xsmall()
                                .tooltip("UI size (Ctrl + and Ctrl −). Click for 100%.")
                                .on_click(cx.listener(|this, _, _, cx| this.set_ui_scale(1., cx))),
                        )
                    })
                    .child(self.render_theme_picker(cx)),
            )
    }
}
