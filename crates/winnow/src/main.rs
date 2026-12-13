//! winnow: See what fills your drives, find the biggest folders and files, and free up space.

// A release build is a GUI program: no console window on Windows. Output
// still reaches a pipe or file the caller redirects, as for `--version`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod assets;
mod locations;
mod scan_view;
mod zoom;

use gpui_kit::*;
use winnow_core::settings::{Settings, legacy_theme};

/// Winnow as the updater knows it (`app-spec.rs`, shared with `cargo xtask
/// dist`).
pub const SPEC: dg_update::AppSpec = include!("../../../app-spec.rs");

actions!(winnow, [Quit]);

/// The app menu, on macOS: Check for Updates… and Quit (Command+Q). Windows
/// has no app menu; the status bar's button checks, and closing the window
/// quits.
fn add_menu(cx: &mut App) {
    if !cfg!(target_os = "macos") {
        return;
    }
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.set_menus([Menu {
        name: "Winnow".into(),
        items: vec![
            MenuItem::action("Check for Updates…", dg_ui::update::CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action("Quit Winnow", Quit),
        ],
        disabled: false,
    }]);
}

const USAGE: &str = "Usage: winnow [options] [folder]

Opens Winnow, and scans the folder or drive when one is given.

  -V, --version  print the version
  --update       install the latest release, if newer, and exit
  -h, --help     print this help

WINNOW_HOME names the folder for settings instead of the default.";

fn main() {
    // A folder to scan at once; anything else is an option.
    let scan_first = std::env::args_os()
        .nth(1)
        .filter(|a| !a.to_string_lossy().starts_with('-'))
        .map(std::path::PathBuf::from);
    if let Some(arg) = std::env::args().nth(1).filter(|_| scan_first.is_none()) {
        if arg.starts_with('-') {
            attach_console();
        }
        match arg.as_str() {
            "-V" | "--version" => {
                println!("winnow {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--update" => {
                if let Err(err) = dg_update::update_cli(&SPEC) {
                    eprintln!("winnow: {err}");
                    std::process::exit(1);
                }
                return;
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return;
            }
            other => {
                eprintln!("winnow: unknown option {other}\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    // The assets hold the icons GPUI Kit's components and Winnow draw.
    gpui_kit::application()
        .with_assets(assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            // The themes, and the user's pick, which dg-ui keeps in
            // theme.json; Winnow 0.1 kept light, dark or system in
            // settings.json.
            dg_ui::theme::init(
                winnow_core::data_dir().join(dg_ui::theme::FILE),
                || {
                    let theme = legacy_theme(&Settings::default_file())?;
                    Some(dg_ui::theme::Themes {
                        appearance: dg_ui::theme::Appearance::parse(&theme)?,
                        ..Default::default()
                    })
                },
                cx,
            );
            let settings = Settings::load(&Settings::default_file());
            // The UI size, kept by dg-ui; Winnow 0.3 kept it in
            // settings.json.
            let legacy_scale = settings.ui_scale;
            dg_ui::zoom::init(
                winnow_core::data_dir().join(dg_ui::zoom::FILE),
                || Some(legacy_scale),
                cx,
            );
            add_menu(cx);
            let options = WindowOptions {
                window_bounds: Some(app::window_bounds(&settings, cx)),
                window_min_size: Some(size(px(800.), px(500.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Winnow".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            // gpui-kit 0.13 opens the window in a task; a failure is logged.
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| app::MainView::new(settings, scan_first, window, cx))
            })
            .detach_and_log_err(cx);
        });
}

/// Release builds have no console of their own. In a command-line mode,
/// write to the console of the terminal that started the program, if any
/// (output that is redirected to a file or pipe is left alone).
fn attach_console() {
    #[cfg(all(windows, not(debug_assertions)))]
    {
        unsafe extern "system" {
            fn GetStdHandle(which: u32) -> isize;
            fn AttachConsole(process: u32) -> i32;
        }
        const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
        const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
        // SAFETY: plain Win32 calls with constant arguments.
        unsafe {
            let handle = GetStdHandle(STD_OUTPUT_HANDLE);
            if handle == 0 || handle == -1 {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}
