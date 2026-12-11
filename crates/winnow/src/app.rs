//! The main window: the drives on the left, the scan on the right, and a
//! status bar with the version and the update offer.

use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use winnow_core::settings::{Settings, ThemeChoice, WindowPlace};

use crate::locations::{LocationEvent, Locations};
use crate::scan_view::{ScanEvent, ScanView};
use crate::updater::Updater;

pub struct MainView {
    settings: Settings,
    locations: Entity<Locations>,
    scan: Entity<ScanView>,
    updater: Entity<Updater>,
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
        let updater = cx.new(Updater::new);
        let recent = settings.recent.clone();
        let locations = cx.new(|cx| Locations::new(recent, cx));
        let scan = cx.new(ScanView::new);
        if let Some(path) = scan_first {
            // A path relative to where Winnow was started.
            let path = std::path::absolute(&path).unwrap_or(path);
            locations.update(cx, |l, cx| l.set_active(Some(path.clone()), cx));
            scan.update(cx, |s, cx| s.scan(path, None, cx));
        }
        let on_location = cx.subscribe(&locations, |this, _, event: &LocationEvent, cx| {
            let LocationEvent::Scan { path, expected } = event;
            let (path, expected) = (path.clone(), *expected);
            this.locations
                .update(cx, |l, cx| l.set_active(Some(path.clone()), cx));
            this.scan.update(cx, |s, cx| s.scan(path, expected, cx));
        });
        let on_scan = cx.subscribe(&scan, |this, _, event: &ScanEvent, cx| match event {
            ScanEvent::Scanned(path) => {
                this.settings.add_recent(path);
                // A failed save only loses the list.
                let _ = this.settings.save(&Settings::default_file());
                let recent = this.settings.recent.clone();
                this.locations.update(cx, |l, cx| l.set_recent(recent, cx));
            }
            ScanEvent::Trashed => this.locations.update(cx, |l, cx| l.refresh(cx)),
        });
        // Follow the system's light or dark mode while the setting says so.
        let appearance = cx.observe_window_appearance(window, |this, window, cx| {
            apply_theme(this.settings.theme, window, cx);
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
        Self {
            settings,
            locations,
            scan,
            updater,
            _subscriptions: vec![appearance, on_location, on_scan],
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

fn apply_theme(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    let mode = match choice {
        ThemeChoice::Light => ThemeMode::Light,
        ThemeChoice::Dark => ThemeMode::Dark,
        ThemeChoice::System => match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
            _ => ThemeMode::Light,
        },
    };
    Theme::change(mode, Some(window), cx);
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .w(px(250.))
                            .flex_shrink_0()
                            .h_full()
                            .border_r_1()
                            .border_color(theme.border)
                            .bg(theme.sidebar)
                            .child(self.locations.clone()),
                    )
                    .child(div().flex_1().min_w_0().h_full().child(self.scan.clone())),
            )
            .child(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_t_1()
                    .border_color(theme.border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Winnow {}", env!("CARGO_PKG_VERSION")))
                    .child(div().flex_1())
                    .child(self.updater.clone()),
            )
    }
}
