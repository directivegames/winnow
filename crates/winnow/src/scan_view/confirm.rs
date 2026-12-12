//! The question Winnow asks before it removes anything: a dialog in the
//! window, in the app's theme, that says what goes, how much space that
//! frees, and whether it can come back.
//!
//! It opens at once. When finding what would go takes a while (git's dry
//! run walks every untracked folder), it says so and fills in the list when
//! it is known; until then there is nothing to confirm.

use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use winnow_core::format;

use crate::assets::FOLDER_SOLID;
use crate::zoom::u;

/// One item that would go.
pub struct Item {
    pub is_dir: bool,
    pub name: SharedString,
    /// Bytes on disk, when the scan knows.
    pub size: Option<u64>,
}

pub struct Question {
    pub icon: IconName,
    /// Drawn in the warning colour, for what cannot be undone.
    pub warn: bool,
    pub title: SharedString,
    /// The folder it is about.
    pub path: SharedString,
    pub text: SharedString,
    /// Short figures above the list, such as "Items" and "Frees".
    pub stats: Vec<(SharedString, SharedString)>,
    /// Largest first.
    pub items: Vec<Item>,
    /// The line under the list, if any: a warning when the items cannot
    /// come back.
    pub note: SharedString,
    pub ok: SharedString,
    /// Whether Enter answers yes. Off for what cannot be undone, where only
    /// a click on the button does.
    pub enter_confirms: bool,
}

/// What runs when the user says yes, with how many items were listed.
type OnOk = Rc<dyn Fn(usize, &mut Window, &mut App)>;

enum State {
    /// Still finding what would go: says what it is doing.
    Waiting(SharedString),
    Ready,
    /// Finding what would go failed: says why.
    Failed(SharedString),
}

/// The open question, which [`Confirm::ready`] fills in once what would go
/// is known.
pub struct Confirm {
    q: Question,
    state: State,
    on_ok: OnOk,
}

const ROW: f32 = 26.;
const ROWS_SHOWN: usize = 7;

/// Opens the question. With `waiting`, the list is not known yet: the
/// dialog says that until [`Confirm::ready`] or [`Confirm::failed`].
/// `on_ok` runs if the user says yes.
pub fn ask(
    question: Question,
    waiting: Option<SharedString>,
    window: &mut Window,
    cx: &mut App,
    on_ok: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Entity<Confirm> {
    let title = question.title.clone();
    let header = Rc::new((question.icon, question.warn, title, question.path.clone()));
    let enter_confirms = question.enter_confirms;
    let confirm = cx.new(|_| Confirm {
        q: question,
        state: waiting.map_or(State::Ready, State::Waiting),
        on_ok: Rc::new(on_ok),
    });
    let view = confirm.clone();
    window.open_dialog(cx, move |dialog, window, cx| {
        let (icon, warn, title, path) = &*header;
        let view = view.clone();
        dialog
            .w(u(480.).to_pixels(window.rem_size()))
            .close_button(false)
            .title(render_header(*icon, *warn, title.clone(), path.clone(), cx))
            .child(view.clone())
            // Enter: yes, when that is allowed and there is something to
            // confirm; otherwise it only closes.
            .on_ok(move |_, window, cx| {
                let c = view.read(cx);
                if enter_confirms && c.can_confirm() {
                    let (on_ok, count) = (c.on_ok.clone(), c.q.items.len());
                    on_ok(count, window, cx);
                }
                true
            })
    });
    confirm
}

impl Confirm {
    /// What would go is known: `fill` sets the list, the figures and the
    /// button's label.
    pub fn ready(&mut self, fill: impl FnOnce(&mut Question), cx: &mut Context<Self>) {
        fill(&mut self.q);
        self.state = State::Ready;
        cx.notify();
    }

    pub fn failed(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.state = State::Failed(why.into());
        cx.notify();
    }

    fn can_confirm(&self) -> bool {
        matches!(self.state, State::Ready) && !self.q.items.is_empty()
    }

    fn rows(&self, range: std::ops::Range<usize>, cx: &App) -> Vec<AnyElement> {
        let theme = cx.theme();
        range
            .filter_map(|i| self.q.items.get(i))
            .map(|item| {
                let icon = if item.is_dir {
                    Icon::empty().path(FOLDER_SOLID)
                } else {
                    Icon::new(IconName::File)
                };
                h_flex()
                    .h(u(ROW))
                    .px_3()
                    .gap_2()
                    .text_sm()
                    .child(icon.xsmall().text_color(theme.muted_foreground))
                    .child(div().flex_1().min_w_0().truncate().child(item.name.clone()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground)
                            .child(item.size.map(format::size).unwrap_or_default()),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

fn render_header(
    icon: IconName,
    warn: bool,
    title: SharedString,
    path: SharedString,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let tone = if warn {
        theme.warning
    } else {
        theme.muted_foreground
    };
    h_flex()
        .gap_3()
        .items_start()
        .child(
            div()
                .flex_shrink_0()
                .size(u(32.))
                .rounded_md()
                .bg(tone.opacity(0.15))
                .text_color(tone)
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(icon).small()),
        )
        .child(
            v_flex()
                .min_w_0()
                .child(div().text_base().child(title))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::NORMAL)
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(path),
                ),
        )
        .into_any_element()
}

impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let q = &self.q;
        let shown = q.items.len().clamp(1, ROWS_SHOWN);
        let list_box = || {
            div()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .overflow_hidden()
        };
        // In place of the list while there is none: the same height, so the
        // dialog does not jump when it comes.
        let instead = |text: SharedString, color: Hsla| {
            list_box()
                .h(u(ROW * ROWS_SHOWN as f32))
                .flex()
                .items_center()
                .justify_center()
                .px_4()
                .text_color(color)
                .child(text)
        };
        let list = match &self.state {
            State::Waiting(what) => instead(what.clone(), theme.muted_foreground),
            State::Failed(why) => instead(why.clone(), theme.danger),
            State::Ready if q.items.is_empty() => {
                instead("Nothing to remove.".into(), theme.muted_foreground)
            }
            State::Ready => list_box().child(
                uniform_list(
                    "confirm-items",
                    q.items.len(),
                    cx.processor(|this, range, _, cx| this.rows(range, cx)),
                )
                .h(u(ROW * shown as f32)),
            ),
        };
        let waiting = matches!(self.state, State::Waiting(_));
        let can_confirm = self.can_confirm();
        let ok = Button::new("confirm-ok").label(q.ok.clone()).small();
        let ok = if q.warn { ok.danger() } else { ok.primary() };
        let on_ok = self.on_ok.clone();
        let count = q.items.len();
        v_flex()
            .gap_3()
            .text_sm()
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .child(q.text.clone()),
            )
            .when(!q.stats.is_empty(), |d| {
                d.child(
                    h_flex()
                        .gap_3()
                        .children(q.stats.iter().map(|(label, value)| {
                            v_flex()
                                .flex_1()
                                .px_3()
                                .py_2()
                                .rounded_md()
                                .bg(theme.muted)
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(label.clone()),
                                )
                                .child(
                                    div()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(if waiting { "…".into() } else { value.clone() }),
                                )
                        })),
                )
            })
            .child(list)
            .when(!q.note.is_empty(), |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .text_xs()
                        .text_color(if q.warn {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .when(q.warn, |d| {
                            d.child(Icon::new(IconName::TriangleAlert).xsmall())
                        })
                        .child(q.note.clone()),
                )
            })
            .child(
                h_flex()
                    .w_full()
                    .pt_2()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("confirm-cancel")
                            .label(if can_confirm || waiting {
                                "Cancel"
                            } else {
                                "Close"
                            })
                            .small()
                            .outline()
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .when(can_confirm || waiting, |d| {
                        d.child(ok.disabled(!can_confirm).on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            on_ok(count, window, cx);
                        }))
                    }),
            )
    }
}
