//! The icons the app draws. GPUI Kit builds in only its own default set;
//! the other Lucide icons Winnow uses are added here, so a missing one is
//! not blank, and so are Winnow's own icons.

use std::borrow::Cow;

use gpui_kit::{AssetSource, Result, SharedString};

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        Trash,
        FolderSearch,
        FileCode,
        FileImage,
        FilePlay,
        FileMusic,
        FileArchive,
        Eraser,
    ]
);

/// A solid folder, drawn in the folder colour in the lists.
pub const FOLDER_SOLID: &str = "icons/winnow/folder-solid.svg";

/// Winnow's own icons, by asset path.
const OWN: &[(&str, &[u8])] = &[(
    FOLDER_SOLID,
    include_bytes!("../resources/icons/folder-solid.svg"),
)];

/// GPUI Kit's icons plus [`ExtraIcons`] and Winnow's own.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = OWN.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.extend(
            OWN.iter()
                .map(|(p, _)| *p)
                .filter(|p| p.starts_with(path))
                .map(SharedString::from),
        );
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
