//! Fixed sizes that follow the size of the whole UI, which dg-ui's `zoom`
//! changes with Ctrl (Cmd on macOS) and + or −, as in every DG app.
//!
//! GPUI Kit sets the window's rem size from the theme's font size, which
//! dg-ui scales, so text and spacing in rems follow it. Fixed sizes in the
//! views use [`u`] so they follow it too.

use gpui_kit::*;

/// The font size at 100%.
const BASE: f32 = 16.;

/// A length that grows and shrinks with the UI size: `n` pixels at 100%.
pub fn u(n: f32) -> Rems {
    rems(n / BASE)
}
