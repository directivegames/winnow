//! The user's settings, saved as JSON in [`crate::data_dir`]. The colour
//! theme is not here: dg-ui keeps it, in `theme.json` beside this file;
//! [`legacy_theme`] reads the one Winnow 0.1 kept here.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

/// Where the window was when the app last closed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowPlace {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The size of the whole UI; 1.0 is 100%.
    pub ui_scale: f32,
    pub window: Option<WindowPlace>,
    /// Folders and drives scanned lately, newest first.
    pub recent: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            ui_scale: 1.,
            window: None,
            recent: Vec::new(),
        }
    }
}

/// How many recent locations are kept.
pub const RECENT_KEPT: usize = 10;

impl Settings {
    /// The default settings file.
    pub fn default_file() -> PathBuf {
        crate::data_dir().join("settings.json")
    }

    /// Reads `file`. A missing or damaged file gives the defaults: settings
    /// must never stop the app from starting.
    pub fn load(file: &Path) -> Self {
        std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Puts `path` first in the recent locations, once.
    pub fn add_recent(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_path_buf());
        self.recent.truncate(RECENT_KEPT);
    }

    /// Writes `file` through a temporary file and a rename, so a crash never
    /// leaves half a file.
    pub fn save(&self, file: &Path) -> Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("{}", dir.display()))?;
        }
        let json = serde_json::to_vec_pretty(self)?;
        let tmp = file.with_extension("json.tmp");
        std::fs::write(&tmp, json).with_context(|| format!("{}", tmp.display()))?;
        std::fs::rename(&tmp, file).with_context(|| format!("{}", file.display()))
    }
}

/// `system`, `light` or `dark`: the theme Winnow 0.1 kept in the settings
/// file `file`, before dg-ui kept it in `theme.json`. "github-dark" from
/// 0.1.0 reads as dark, as GitHub Dark is the dark theme.
pub fn legacy_theme(file: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Old {
        theme: Option<String>,
    }
    let old: Old = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    Some(match old.theme? {
        theme if theme == "github-dark" => "dark".into(),
        theme => theme,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_settings_load_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested").join("settings.json");
        let settings = Settings {
            ui_scale: 1.2,
            window: Some(WindowPlace {
                x: 10.,
                y: 20.,
                width: 800.,
                height: 600.,
            }),
            recent: vec![PathBuf::from("C:\\data"), PathBuf::from("/Users/me")],
        };
        settings.save(&file).unwrap();
        assert_eq!(Settings::load(&file), settings);
    }

    #[test]
    fn a_recent_location_moves_to_the_front_once() {
        let mut s = Settings::default();
        for i in 0..12 {
            s.add_recent(Path::new(&format!("/d{i}")));
        }
        assert_eq!(s.recent.len(), RECENT_KEPT);
        assert_eq!(s.recent[0], Path::new("/d11"));
        s.add_recent(Path::new("/d5"));
        assert_eq!(s.recent[0], Path::new("/d5"));
        assert_eq!(
            s.recent.iter().filter(|p| *p == Path::new("/d5")).count(),
            1
        );
    }

    #[test]
    fn settings_from_before_the_ui_size_open_at_100_percent() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, r#"{"theme":"dark","recent":[]}"#).unwrap();
        assert_eq!(Settings::load(&file).ui_scale, 1.);
    }

    #[test]
    fn the_theme_winnow_0_1_saved_is_read_once_for_dg_ui() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert_eq!(legacy_theme(&file), None);
        std::fs::write(&file, r#"{"ui_scale":1.2,"recent":[]}"#).unwrap();
        assert_eq!(legacy_theme(&file), None);
        std::fs::write(&file, r#"{"theme":"light","recent":[]}"#).unwrap();
        assert_eq!(legacy_theme(&file).as_deref(), Some("light"));
        // 0.1.0 had a GitHub dark choice; GitHub Dark is now the dark theme.
        std::fs::write(&file, r#"{"theme":"github-dark"}"#).unwrap();
        assert_eq!(legacy_theme(&file).as_deref(), Some("dark"));
        // Settings ignores it, and drops it at the next save.
        assert_eq!(Settings::load(&file), Settings::default());
    }

    #[test]
    fn a_missing_or_damaged_file_gives_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert_eq!(Settings::load(&file), Settings::default());
        std::fs::write(&file, b"{ not json").unwrap();
        assert_eq!(Settings::load(&file), Settings::default());
    }
}
