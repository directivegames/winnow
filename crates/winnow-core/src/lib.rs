//! Winnow's logic and storage. No UI code and no GPUI dependency:
//! everything that can be tested without a window lives here.

pub mod analysis;
pub mod format;
pub mod git;
pub mod refresh;
pub mod scan;
pub mod settings;
mod sys;
pub mod tree;
pub mod watch;

pub use sys::{Volume, bin_name, file_manager_name, open_terminal, trash, volumes};

use std::path::PathBuf;

/// The folder Winnow keeps its files in. `WINNOW_HOME` overrides
/// it, so tests and smoke tests do not touch the user's own files.
pub fn data_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("WINNOW_HOME") {
        return PathBuf::from(home);
    }
    dirs::config_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("winnow")
}
