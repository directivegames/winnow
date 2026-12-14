# AGENTS.md

Notes for coding agents working on Winnow, a disk space analyzer. Humans: start with [README.md](README.md) (users) and [docs/development.md](docs/development.md) (developers).

Winnow is a desktop app in Rust with GPUI and GPUI Kit. It ships for Windows (x64) and macOS (Apple silicon only). The main platform for development is Windows.

## Where things are

- `crates/winnow-core`: what the app does, with no UI code and no GPUI dependency. Logic that can be tested belongs here.
  - `scan.rs`: the parallel walk (rayon pool at background priority, live `Progress`, pause, cancel). `Progress::snapshot` lays out what a running walk has found so far as a `Tree`, so the UI shows a scan as it goes. Never follows links, never leaves the volume, matches hard links after the walk, skips unreadable folders and lists them.
  - `tree.rs` (sorting children by name, size, files or date with `SortBy`; `natural_cmp` for names): the result, one flat depth-first list of nodes (a folder's subtree is one range). The node list is shared (`Arc`) and never changes; items moved to the bin are recorded beside it, so a `Tree` is cheap to clone for background work. Names are `Arc`s too, so a refresh copies them without allocating.
  - `watch.rs`: follows changes under a scanned folder (`notify`: `ReadDirectoryChangesW`, FSEvents) and turns them into `Change`s: a folder to list again, a path to scan again whole, or "changes were lost".
  - `refresh.rs`: builds a new tree from the old one and the changes, reading only the folders that changed, and says where each old node went so the UI keeps its place. A refresh copies the whole node list (about 1 s for 8 million items), so the UI spaces them out.
  - `git.rs`: `git clean -fxd` and its dry run, for the Git clean action.
  - `analysis.rs`: largest files, file categories (they pick the file icons), clean-up hints.
  - `format.rs`: sizes, counts, dates.
  - `sys/`: the OS layer, one module per OS. Windows lists folders with `GetFileInformationByHandleEx(FileIdExtdDirectoryInfo)` (size on disk, reparse tag and file ID without opening files) and recycles with `SHFileOperationW`; macOS uses `std::fs`, `statvfs` and the `trash` crate. Also opening a terminal, and `command`, which runs a console program without flashing a window on Windows.
  - `settings.rs`: the lists' column widths and sort order (`Columns`), recent locations (the theme, the UI size and the window place are dg-ui's, in `theme.json`, `zoom.json` and `window.json`; `legacy_theme` reads 0.1's theme, and `ui_scale` and `window` are read once to carry 0.3's size and 0.4's place over).
  - `examples/scan.rs`: times a scan and a refresh of it from the command line.
- `app-spec.rs`: the app as the updater and the packager know it (name, env-var prefix, bundle, Inno Setup AppId). Updating and packaging are done by `dg-update` and `dg-dist` from [dg-app-kit](https://github.com/directivegames/dg-app-kit), shared with grit, periscope and model-viewer: fix bugs there, not here.
- `crates/winnow` (package `winnow-app`, program `winnow`): the GPUI app. `main.rs` (command line, window), `app.rs` (the main view, which keeps one scan view per location so going back shows it again, the status bar; its theme button, the themes and the saved theme are dg-ui's, shared with grit and periscope), `locations.rs` (the drives sidebar), `scan_view.rs` (progress, then what the scan found so far, refreshed now and then; the tabs, the lists and their selection (one item or many), row buttons and the right-click menu; it watches its folder and refreshes the scan on screen in batches; `scan_view/confirm.rs` is the dialog that asks before anything is removed; column widths and the sort order are the `ColumnState` global, which the main view saves), `zoom.rs` (`u(n)`: write fixed sizes as `u(n)`, not `px(n)`, so they follow the UI size, which is dg-ui's `zoom`: its keys, steps, saving and the size in the status bar), `assets.rs` (icons: GPUI Kit builds in only its default set, so add every other Lucide icon the app uses to `ExtraIcons`, or it draws blank). The update offer in the status bar is dg-ui's `UpdateStatus` (dg-app-kit), the same in every app: change what it says there, not here.
- `xtask`: `cargo xtask dist` builds the installer for this platform in `target/dist` (one `dg_dist::main` call).
- `platform/windows`: the Inno Setup script. `platform/macos`: the app bundle (`bundle.sh`, `Info.plist`). Each has the `README.txt` that goes with the installer.
- `.github/workflows`: `ci.yml` (format, clippy, tests on Windows and macOS) and `release.yml` (build and smoke-test both installers; publish them for a `v*` tag).
- [CHANGELOG.md](CHANGELOG.md): one section per release, which becomes the release notes.
- [docs/development.md](docs/development.md): building, testing, environment variables, installers, releases and updates.

## Commands

Run all three before saying a change is done; CI fails on any of them:

```powershell
cargo fmt --all
```

```powershell
cargo clippy --workspace --all-targets --locked -- -D warnings
```

```powershell
cargo test --workspace --locked
```

`cargo run -p winnow-app` starts the app (the package is `winnow-app` because a parser crate in the dependency tree is called `winnow`; the program is `winnow`). Set `WINNOW_HOME` to a temp folder so testing does not change the user's own settings.

## Rules

- **The UI thread never waits.** Disk, network and process work runs in `cx.background_spawn` (or a thread of its own that sends results over a channel). Results come back through `cx.spawn` and `this.update`. Keep the returned `Task` in a field when dropping it should cancel the work.
- **Long lists draw only the rows on screen** (`uniform_list` and similar). Never build one element per item of a list that can grow.
- **Platform code sits behind a function or trait** in `winnow-core`, with one module per OS (`#[cfg(windows)]`, `#[cfg(target_os = "macos")]`). Code above it does not use `cfg`.
- **Never delete for good.** Removing goes through `winnow_core::trash`, after the user confirms. On Windows it refuses drives without a Recycle Bin and lets the shell warn before anything would be deleted for good. The one exception is **Git clean…** (`winnow_core::git`), which the user asked for by name: it lists what `git clean -fxd` would delete and asks, saying it cannot be undone.
- **Errors:** `anyhow` with `.with_context` saying what failed and naming the path. Show `format!("{err:#}")` to the user.
- **Views talk through events.** A view emits an event and its parent subscribes; views do not reach into each other.
- **Keys:** a view that handles text input must not stop the propagation of keys that type text: on Windows a stopped key never becomes a character.
- **Release builds use the Windows GUI subsystem:** stdout and stderr show only when redirected or after `attach_console`. Never show a blocking dialog in a command-line mode.
- **Keep the dependency list small;** every crate is compiled into the shipped binary. Prefer `default-features = false` and enable only what is used. Shared versions go in `[workspace.dependencies]`.
- **Updates install code from GitHub.** Keep the checks: only installed copies update, and every download must match the release's `SHA256SUMS.txt`. Do not change `app-spec.rs`, the release asset names, the app bundle, or the setup's command line or AppId: installed copies look for them (the contract is in docs/development.md and the dg-app-kit README). Only `cargo xtask dist` builds look for updates (it sets `WINNOW_DIST`); `WINNOW_CHECK_UPDATES=1` makes another build check, and `WINNOW_FAKE_VERSION=0.0.1` pretends to be older. Never run `--update` on a copy you need.
- **Releases:** set `version` in `Cargo.toml`, add its section to `CHANGELOG.md`, and push a `v` tag after CI passes. Ask the user before tagging.

## Tests

- Tests live next to the code in `#[cfg(test)] mod tests`, mostly in `winnow-core`.
- Tests that touch files make a `tempfile` folder; never the user's own files.
- Name tests after the behaviour they check, as a sentence: `saved_settings_load_back_the_same`.

## Writing style

Code comments, docs, UI text and commit messages use short, plain sentences.

- Doc comments say what a thing is for and why, not how the code works line by line.
- Commit messages: one summary line in sentence case with no prefix or trailing period, saying what changed for the user.

## Keep the docs current

When a change adds or changes a feature, update in the same change:

- `README.md`, if users would notice. It is written for people who use winnow, not people who build it.
- `platform/*/README.txt`, if the install or first steps change.
- `docs/development.md`, for build, test, packaging or release changes.
- `CHANGELOG.md`: add a line under `## Unreleased`. Each release turns it into a `## <version> (<date>)` section; the release workflow fails without it.
