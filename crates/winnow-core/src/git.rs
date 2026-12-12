//! Cleaning a git working tree: what `git clean -fxd` would delete, and
//! deleting it. Unlike moving to the bin, this deletes for good, so the UI
//! shows what will go and asks first.

use std::path::Path;

use anyhow::{Context as _, bail};

use crate::sys;

/// What `git clean -fxd` would delete in the working tree at `dir`:
/// untracked and ignored files and folders, as paths relative to it.
/// Folders end in `/`. Runs git: call it off the UI thread.
pub fn clean_preview(dir: &Path) -> anyhow::Result<Vec<String>> {
    let out = run(dir, &["clean", "-n", "-x", "-d"])?;
    Ok(out
        .lines()
        .filter_map(|l| l.strip_prefix("Would remove "))
        .map(str::to_owned)
        .collect())
}

/// Runs `git clean -fxd` in the working tree at `dir`: deletes its
/// untracked and ignored files for good. Call it off the UI thread.
pub fn clean(dir: &Path) -> anyhow::Result<()> {
    run(dir, &["clean", "-f", "-x", "-d"]).map(|_| ())
}

fn run(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
    let out = sys::command("git")
        // Names as they are, not quoted and escaped.
        .args(["-c", "core.quotePath=false"])
        .args(args)
        .current_dir(dir)
        // These would point git at another repository than `dir`.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .with_context(|| format!("cannot run git in {}", dir.display()))?;
    if !out.status.success() {
        bail!(
            "git {} failed in {}: {}",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) {
        let ok = sys::command("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?} failed");
    }

    #[test]
    fn git_clean_lists_then_deletes_untracked_and_ignored_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q"]);
        fs::write(root.join(".gitignore"), "*.log\n").unwrap();
        fs::write(root.join("kept.txt"), "kept").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-q", "-m", "first"]);
        fs::write(root.join("debug.log"), "ignored").unwrap();
        fs::create_dir(root.join("build")).unwrap();
        fs::write(root.join("build/out.o"), "untracked").unwrap();

        let mut preview = clean_preview(root).unwrap();
        preview.sort();
        assert_eq!(preview, ["build/", "debug.log"]);

        clean(root).unwrap();
        assert!(!root.join("debug.log").exists());
        assert!(!root.join("build").exists());
        assert!(root.join("kept.txt").exists());
        assert!(root.join(".gitignore").exists());
        assert!(clean_preview(root).unwrap().is_empty());
    }

    #[test]
    fn git_clean_outside_a_repository_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        // GIT_CEILING_DIRECTORIES is not set here, so a temp folder inside
        // a repository would be found; the system temp folder is not.
        if run(dir.path(), &["rev-parse", "--git-dir"]).is_ok() {
            return;
        }
        assert!(clean_preview(dir.path()).is_err());
    }
}
