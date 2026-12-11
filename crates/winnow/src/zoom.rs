//! The size of the whole UI, changed with Ctrl (Cmd on macOS) and + or −.
//!
//! GPUI Kit sets the window's rem size from the theme's font size, so text
//! and spacing in rems follow it. Fixed sizes in the views use [`u`] so they
//! follow it too.

use gpui_kit::component::theme::Theme;
use gpui_kit::*;

actions!(winnow, [ZoomIn, ZoomOut, ZoomReset]);

/// The font size at 100%.
const BASE: f32 = 16.;
pub const MIN: f32 = 0.7;
pub const MAX: f32 = 2.0;
const STEP: f32 = 0.1;

/// A length that grows and shrinks with the UI size: `n` pixels at 100%.
pub fn u(n: f32) -> Rems {
    rems(n / BASE)
}

/// The keys for zoom in (three ways to type +), zoom out and 100%. GPUI's
/// "secondary" modifier is not resolved by `KeyBinding::new`, so each
/// platform's own is named: Cmd on macOS, Ctrl elsewhere.
const KEYS: [&str; 5] = if cfg!(target_os = "macos") {
    ["cmd-=", "cmd-+", "cmd-shift-=", "cmd--", "cmd-0"]
} else {
    ["ctrl-=", "ctrl-+", "ctrl-shift-=", "ctrl--", "ctrl-0"]
};

pub fn bind_keys(cx: &mut App) {
    let [plus, plus2, plus3, minus, reset] = KEYS;
    cx.bind_keys([
        KeyBinding::new(plus, ZoomIn, None),
        KeyBinding::new(plus2, ZoomIn, None),
        KeyBinding::new(plus3, ZoomIn, None),
        KeyBinding::new(minus, ZoomOut, None),
        KeyBinding::new(reset, ZoomReset, None),
    ]);
}

/// The next size up or down from `scale`, kept within [`MIN`] and [`MAX`].
pub fn step(scale: f32, up: bool) -> f32 {
    let next = if up { scale + STEP } else { scale - STEP };
    // Round to whole tenths so repeated steps do not drift.
    ((next * 10.).round() / 10.).clamp(MIN, MAX)
}

/// Sets the UI size; 1.0 is 100%.
pub fn apply(scale: f32, cx: &mut App) {
    let scale = if scale.is_finite() {
        scale.clamp(MIN, MAX)
    } else {
        1.
    };
    Theme::global_mut(cx).font_size = px(BASE * scale);
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::{MAX, MIN, step};

    #[test]
    fn steps_move_by_tenths_and_stop_at_the_ends() {
        assert_eq!(step(1., true), 1.1);
        assert_eq!(step(1., false), 0.9);
        // Many steps up and back land exactly on 100%.
        let mut s = 1.;
        for _ in 0..5 {
            s = step(s, true);
        }
        for _ in 0..5 {
            s = step(s, false);
        }
        assert_eq!(s, 1.);
        assert_eq!(step(MAX, true), MAX);
        assert_eq!(step(MIN, false), MIN);
    }
}
