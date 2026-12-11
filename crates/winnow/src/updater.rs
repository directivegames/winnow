//! The update offer in the status bar. A build made by `cargo xtask dist`
//! asks GitHub for the latest release when it starts and every
//! `SPEC.recheck` after (6 hours unless app-spec.rs says otherwise); a newer one is offered, downloaded on request, and installed by a
//! restart. Checking, downloading and installing are `dg-update`'s.

use dg_update::{Install, Release, Setup, Staged};
use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex};
use gpui_kit::*;

/// Winnow as the updater knows it (`app-spec.rs`, shared with `cargo xtask
/// dist`).
pub const SPEC: dg_update::AppSpec = include!("../../../app-spec.rs");

enum State {
    Idle,
    Checking,
    Available(Release),
    Downloading {
        release: Release,
        done: u64,
        total: u64,
    },
    /// Downloaded and checked; a restart installs it, after checking it
    /// again.
    Ready(Release, Staged),
    Failed(SharedString),
}

pub struct Updater {
    state: State,
    /// The installed copy an update replaces, or why this one cannot update.
    target: Result<Install, String>,
    _task: Option<Task<()>>,
    /// The checks every `SPEC.recheck`, apart from `_task` so they never
    /// cancel a download.
    _recheck: Option<Task<()>>,
}

enum Progress {
    Bytes(u64, u64),
    Done(Result<Staged, String>),
}

impl Updater {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let target = dg_update::locate(&SPEC).map_err(|e| e.to_string());
        if let Ok(target) = &target {
            dg_update::cleanup(&SPEC, target, &dg_update::user_downloads());
        }
        let mut this = Self {
            state: State::Idle,
            target,
            _task: None,
            _recheck: None,
        };
        // Only `cargo xtask dist` builds check, unless WINNOW_CHECK_UPDATES asks
        // another build to, for testing.
        if SPEC.checks_enabled() {
            this.check(cx);
            this._recheck = Some(Self::recheck(cx));
        }
        this
    }

    /// Asks GitHub again every `SPEC.recheck`, without showing that it does. A
    /// newer release is offered only when nothing else is shown, or when an
    /// older one is offered; a download or a ready update is left alone.
    fn recheck(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let every = SPEC.recheck.unwrap_or(dg_update::DEFAULT_RECHECK);
            loop {
                cx.background_executor().timer(every).await;
                let result = cx
                    .background_spawn(async move { dg_update::check(&SPEC) })
                    .await;
                let alive = this.update(cx, |this, cx| {
                    if let (Ok(Some(release)), State::Idle | State::Available(_)) =
                        (result, &this.state)
                    {
                        this.state = State::Available(release);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        })
    }

    /// Asks GitHub in the background. A failure or no newer release stays
    /// quiet: no network is normal.
    fn check(&mut self, cx: &mut Context<Self>) {
        self.state = State::Checking;
        let task = cx.background_spawn(async move { dg_update::check(&SPEC) });
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.state = match result {
                    Ok(Some(release)) => State::Available(release),
                    Ok(None) | Err(_) => State::Idle,
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Downloads the offered release on its own thread; a restart installs
    /// it.
    fn install(&mut self, cx: &mut Context<Self>) {
        let State::Available(release) = &self.state else {
            return;
        };
        let Ok(target) = self.target.clone() else {
            return;
        };
        let release = release.clone();
        self.state = State::Downloading {
            release: release.clone(),
            done: 0,
            total: release.asset.size,
        };
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let thread_release = release.clone();
        std::thread::spawn(move || {
            let downloads = dg_update::user_downloads();
            let result = dg_update::download(
                &SPEC,
                &thread_release,
                &target,
                &downloads,
                |done, total| {
                    let _ = tx.unbounded_send(Progress::Bytes(done, total));
                },
            );
            let _ = tx.unbounded_send(Progress::Done(result.map_err(|e| e.to_string())));
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            while let Some(message) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    this.state = match message {
                        Progress::Bytes(done, total) => State::Downloading {
                            release: release.clone(),
                            done,
                            total,
                        },
                        Progress::Done(Ok(staged)) => State::Ready(release.clone(), staged),
                        Progress::Done(Err(err)) => State::Failed(err.into()),
                    };
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        }));
        cx.notify();
    }

    /// Installs the downloaded version, starts it and quits this one. On
    /// Windows the setup installs it after winnow quits; on macOS the app
    /// bundle is replaced first.
    fn restart(&mut self, cx: &mut Context<Self>) {
        let (State::Ready(_, staged), Ok(target)) = (&self.state, &self.target) else {
            return;
        };
        match dg_update::relaunch(&SPEC, target, staged, &Setup::default(), &[]) {
            Ok(()) => cx.quit(),
            Err(err) => {
                self.state = State::Failed(err.to_string().into());
                cx.notify();
            }
        }
    }
}

impl Render for Updater {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let row = h_flex().gap_2().text_xs();
        match &self.state {
            State::Idle => row,
            State::Checking => row
                .text_color(theme.muted_foreground)
                .child("Checking for updates…"),
            State::Available(release) => {
                let row = row.child(format!("Winnow {} is available", release.version));
                match &self.target {
                    Ok(_) => row.child(
                        Button::new("update-install")
                            .label("Update")
                            .primary()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.install(cx))),
                    ),
                    // A development build or a bare exe: only the release page.
                    Err(why) => {
                        let url = release.page_url.clone();
                        row.child(
                            Button::new("update-page")
                                .label("Release page")
                                .ghost()
                                .small()
                                .tooltip(why.clone())
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                    }
                }
            }
            State::Downloading {
                release,
                done,
                total,
            } => {
                let pct = (done * 100).checked_div(*total).unwrap_or(0);
                row.text_color(theme.muted_foreground)
                    .child(format!("Downloading Winnow {}… {pct}%", release.version))
            }
            State::Ready(release, _) => row
                .child(format!("Winnow {} is ready", release.version))
                .child(
                    Button::new("update-restart")
                        .label("Restart to update")
                        .primary()
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.restart(cx))),
                ),
            State::Failed(err) => row
                .text_color(theme.danger)
                .child(format!("Update failed: {err}"))
                .child({
                    let url = format!("https://github.com/{}/releases/latest", SPEC.repo);
                    Button::new("update-page")
                        .label("Release page")
                        .ghost()
                        .small()
                        .on_click(move |_, _, cx| cx.open_url(&url))
                }),
        }
    }
}
