//! Packaging commands, run as `cargo xtask <command>` (alias in
//! `.cargo/config.toml`). `cargo xtask dist` builds the installer for this
//! platform in `target/dist`; `cargo xtask --help` says more. The work is
//! done by `dg-dist` (https://github.com/directivegames/dg-app-kit), shared
//! with grit, periscope and model-viewer.

use std::path::Path;
use std::process::ExitCode;

const SPEC: dg_update::AppSpec = include!("../../app-spec.rs");

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in the workspace root");
    dg_dist::main(&dg_dist::Dist {
        spec: SPEC,
        // The disk image's volume name.
        title: "Winnow",
        root,
        // The workspace crates that make the shipped files.
        packages: &["winnow-app"],
        // The files staged on Windows (and signed with $WINNOW_SIGN).
        windows: &["winnow.exe"],
        // Linux packaging: see references/linux-and-web.md in the skill.
        linux: &[],
        linux_files: &[],
        // (file in the repo, name in the package): add the licence texts
        // once the repo has them.
        licenses: &[],
        // Some(dg_dist::Notices { .. }) adds `cargo xtask notices` and a
        // THIRD-PARTY-NOTICES.txt to every package.
        notices: None,
        // More `cargo xtask <name>` commands of the app's own.
        commands: &[],
    })
}
