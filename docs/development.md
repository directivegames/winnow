# Developing Winnow

## Layout

- `crates/winnow-core`: scanning, analysis, settings and the OS layer (`sys/`), no UI. [AGENTS.md](../AGENTS.md) lists its modules.
- `app-spec.rs`: the names the updater and the packager share (`dg-update` and `dg-dist` from [dg-app-kit](https://github.com/directivegames/dg-app-kit)).
- `crates/winnow`: the GPUI app. Its package is `winnow-app` because `winnow` is also a parser crate in the dependency tree (through `toml_edit`), which would make `-p winnow` ambiguous; the program is still `winnow` (`[[bin]]` in its `Cargo.toml`).
- `xtask`: `cargo xtask dist`, the installers (`dg-dist`).
- `platform/windows`, `platform/macos`: installer script, app bundle, and the `README.txt` that ships with each.

## Run

```powershell
cargo run -p winnow-app
```

Needs a stable Rust toolchain (edition 2024). On Windows, the MSVC build tools; on macOS, the Xcode command line tools.

## Test

```powershell
cargo fmt --all
```

```powershell
cargo clippy --workspace --all-targets --locked -- -D warnings
```

```powershell
cargo test --workspace --locked
```

The core's tests build temporary folder trees and check sizes, sort order, hard links (counted once), links and junctions (not followed; `mklink /J` on Windows), unreadable folders (made with `icacls /deny` on Windows, `chmod 000` elsewhere), cancellation, removal and the analysis. On macOS, `chmod 000` does not stop a test run as root.

## How a scan works

1. `scan::scan` checks the root, then walks it on a rayon pool (`default_threads()`: twice the cores, 8 to 32). Each folder is listed once by the `sys` layer; subfolders go to the pool.
2. Nothing per file is shared between threads: progress counters are added once per folder, and hard links are matched after the walk by sorting the file IDs (NTFS file references on Windows, inodes on Unix). The first copy met in folder order keeps the size.
3. Sizes, file counts and dates are added up from the bottom, then the tree is laid out depth first, children largest first.

Speed: listing folders one by one is bound by the OS, not by this code; a bare parallel `std::fs::read_dir` walk is no faster. On a 20-core machine with an NVMe drive, a warm 4.6 million-file folder takes about 10 s and a 6.7 million-file system drive 35 s (80 s cold). Reading the NTFS master file table directly would be many times faster but needs administrator rights. To time a scan:

```powershell
cargo run --release -p winnow-core --example scan -- D:\some\folder
```

## Environment variables

| Variable | What it does |
| --- | --- |
| `WINNOW_HOME` | Folder for settings instead of the default (`%APPDATA%\winnow`, `~/Library/Application Support/winnow`). Use a temp folder for tests. |
| `WINNOW_CHECK_UPDATES=1` | Makes a build that `cargo xtask dist` did not make look for updates. |
| `WINNOW_FAKE_VERSION=0.0.1` | Pretends to be that version, to test an update against a real release. |
| `WINNOW_DIST` | Set at build time by `cargo xtask dist`; turns on update checks. |
| `WINNOW_SIGN` | Windows packaging: a command that signs one file (`signtool sign …`), run on the exe and on the setup. |

## Packages

`cargo xtask dist` builds the installer for the platform it runs on, in `target/dist/`:

- Windows: `winnow-<version>-windows-x64-setup.exe`. Needs [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`); `--no-installer` stops after staging `winnow.exe`.
- macOS: `winnow-<version>-macos-arm64.dmg`, from `platform/macos/bundle.sh`, for Apple silicon only.

The macOS app is signed with the organization's Developer ID, with the hardened runtime, and notarized: `cargo xtask dist` sends the app and then the disk image to Apple's notary service and staples the tickets to both. The release workflow takes the certificate and the notary account from organization secrets: `APPLE_CERTIFICATE` (the `.p12`, base64), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_TEAM_ID`, `APPLE_ID` and `APPLE_APP_SPECIFIC_PASSWORD`. A tag fails without them; other builds are signed ad hoc. To sign a local build the same way, set `SIGN_IDENTITY` to the identity's full name, and the three notary variables to notarize it. The Windows build is not code-signed, so SmartScreen warns on first start; its `README.txt` says how to open it anyway.

### App icon

The icons are `crates/winnow/resources/winnow.ico` (Windows exe and setup) and `winnow.icns` (macOS bundle). From a 1024×1024 `icon.png`, with Python and Pillow:

```powershell
python -c "from PIL import Image; icon = Image.open('icon.png'); icon.save('winnow.ico', sizes=[(n, n) for n in (16, 20, 24, 32, 40, 48, 64, 128, 256)]); icon.save('winnow.icns')"
```

## GitHub Actions

- `ci.yml`, on every pull request and push to `main`: `cargo fmt --check`, then clippy with warnings as errors and the tests, on Windows and macOS.
- `release.yml`, on a `v*` tag (and by hand, or on pull requests that touch packaging): builds both packages and smoke-tests them as a user installs them: `--version`, the app started and still running, a self-update to the latest release, and on Windows the uninstaller. For a tag it then publishes a GitHub release with `SHA256SUMS.txt` and the notes from `CHANGELOG.md`. A tag with a hyphen (`v0.2.0-beta.1`) makes a pre-release. Compiled dependencies come from a cache that runs on `main` save (on a push that changes packaging or `Cargo.lock`, and every Monday so it does not expire); a tag can only read caches made on `main`.

## Releasing

1. Set `version` in `[workspace.package]` of `Cargo.toml`, and run `cargo check` so `Cargo.lock` follows.
2. Turn `## Unreleased` in `CHANGELOG.md` into `## <version> (<date>)`, written for users, from `git log v<previous>..HEAD`. It becomes the release notes; the release fails without it.
3. Commit, push, and wait for CI to pass.
4. Tag and push:

```powershell
git tag v0.1.0
```

```powershell
git push origin v0.1.0
```

To change a published release's notes: `gh release edit v<version> --notes-file <file>`.

## Updates

A build from `cargo xtask dist` asks GitHub for the latest release when it starts, every 6 hours, and when you click **Check for updates** in the status bar or Winnow > Check for Updates… on macOS (dg-ui's `UpdateStatus` with `dg-update`; `recheck` in `app-spec.rs` changes the interval). A newer one shows in the status bar: **Update** downloads the installer for this platform and checks it against the release's `SHA256SUMS.txt`, then **Restart to update** checks it again and installs it. On Windows the downloaded setup runs silently in the same mode (just me or all users) and starts the app again on the folder it showed (`/OPEN=`, `RelaunchParams` in `installer.iss`); on macOS the app bundle is swapped for the one on the disk image. Only installed copies update themselves; others link to the release page. `winnow --update` does the same from the command line.

The check calls the GitHub API without a token, so it only finds releases of a **public** repository.

The contract between the updater and the release (change both sides together):

- Release assets are named `winnow-<version>-windows-x64-setup.exe` and `winnow-<version>-macos-arm64.dmg` (from `name` in `app-spec.rs`), with `SHA256SUMS.txt` in `sha256sum` format.
- The setup takes `/SILENT /SUPPRESSMSGBOXES /NORESTART /SP- /CURRENTUSER|/ALLUSERS [/RELAUNCH=yes]` and keeps its `AppId`. An installed copy has `unins000.exe` next to it.
- The disk image holds `winnow.app` at its root.
