//! The main window: the drives on the left, the scan on the right, and a
//! status bar with the version, the theme picker and the update offer.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::theme::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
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

/// The GitHub dark theme, as a GPUI Kit theme set.
const GITHUB_DARK: &str = include_str!("../resources/themes/github-dark.json");
const GITHUB_DARK_NAME: &str = "GitHub Dark";

/// Adds Winnow's own themes to GPUI Kit's list. Call once at start.
pub fn register_themes(cx: &mut App) {
    if let Err(err) = ThemeRegistry::global_mut(cx).load_themes_from_str(GITHUB_DARK) {
        // Without it, "GitHub dark" falls back to the default dark theme.
        eprintln!("winnow: cannot load the GitHub dark theme: {err:#}");
    }
}

fn apply_theme(choice: ThemeChoice, window: &mut Window, cx: &mut App) {
    // Which dark theme "dark" means: GitHub's, or GPUI Kit's own.
    let registry = ThemeRegistry::global(cx);
    let dark = match choice {
        ThemeChoice::GithubDark => registry.themes().get(GITHUB_DARK_NAME).cloned(),
        _ => None,
    }
    .unwrap_or_else(|| registry.default_dark_theme().clone());
    Theme::global_mut(cx).dark_theme = dark;
    let mode = match choice {
        ThemeChoice::Light => ThemeMode::Light,
        ThemeChoice::Dark | ThemeChoice::GithubDark => ThemeMode::Dark,
        ThemeChoice::System => match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
            _ => ThemeMode::Light,
        },
    };
    Theme::change(mode, Some(window), cx);
}

impl MainView {
    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.theme = choice;
        // A failed save only loses the choice.
        let _ = self.settings.save(&Settings::default_file());
        apply_theme(choice, window, cx);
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
                    .child(format!("Winnow {}", env!("CARGO_PKG_VERSION")))
                    .child(div().flex_1())
                    .child(self.updater.clone())
                    .child(self.render_theme_picker(cx)),
            )
    }
}
