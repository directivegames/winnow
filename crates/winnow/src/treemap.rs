//! The treemap of the folder shown: one box per item, its area in proportion
//! to its size, two levels deep. Folders take the colour of their place in
//! the folder; files the colour of their type. Click selects, double-click
//! opens.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use winnow_core::analysis::{Category, extension};
use winnow_core::format;
use winnow_core::tree::{NodeId, Tree};
use winnow_core::treemap::{Rect, layout};

use crate::scan_view::{ScanView, category_color};

/// Items drawn per folder; the rest share one grey box.
const TOP_ITEMS: usize = 120;
const NESTED_ITEMS: usize = 40;
/// Folders smaller than this on screen are not split.
const NEST_MIN: f32 = 48.;
/// Room for a folder's name above its contents.
const HEADER: f32 = 16.;

const HUES: [f32; 10] = [0.58, 0.08, 0.33, 0.97, 0.75, 0.5, 0.15, 0.88, 0.42, 0.66];

#[derive(Clone)]
pub struct Item {
    /// None for the box that stands for the smaller items.
    id: Option<NodeId>,
    rect: Rect,
    color: Hsla,
    /// The label inside the box, when it fits.
    label: Option<SharedString>,
    folder_header: bool,
}

/// The last layout, kept until the folder, the size or the tree changes.
#[derive(Default)]
pub struct MapCache {
    key: Option<(NodeId, u64, i32, i32)>,
    items: Vec<Item>,
    size: Size<Pixels>,
}

fn rest_color() -> Hsla {
    hsla(0., 0., 0.55, 0.5)
}

fn file_color(tree: &Tree, id: NodeId, light: f32) -> Hsla {
    let mut c = category_color(Category::of(&extension(tree.name(id))));
    c.l = light;
    c
}

/// The items of `ids` (largest first) in `rect`, plus a box for the rest of
/// `total`.
fn place(
    tree: &Tree,
    ids: &[NodeId],
    total: u64,
    limit: usize,
    rect: Rect,
) -> Vec<(Option<NodeId>, Rect)> {
    let shown: Vec<NodeId> = ids
        .iter()
        .copied()
        .filter(|&c| tree.size(c) > 0)
        .take(limit)
        .collect();
    let mut values: Vec<u64> = shown.iter().map(|&c| tree.size(c)).collect();
    let rest = total.saturating_sub(values.iter().sum());
    if rest > 0 {
        values.push(rest);
    }
    let rects = layout(&values, rect);
    let mut out: Vec<(Option<NodeId>, Rect)> = shown
        .into_iter()
        .map(Some)
        .zip(rects.iter().copied())
        .collect();
    if rest > 0 {
        out.push((None, rects[rects.len() - 1]));
    }
    out
}

fn label(tree: &Tree, id: NodeId, r: &Rect) -> Option<SharedString> {
    (r.w >= 56. && r.h >= 18.).then(|| {
        format!(
            "{}  {}",
            tree.name(id).to_string_lossy(),
            format::size(tree.size(id))
        )
        .into()
    })
}

fn build(tree: &Tree, current: NodeId, w: f32, h: f32) -> Vec<Item> {
    let mut items = Vec::new();
    let top = place(
        tree,
        &tree.children(current),
        tree.size(current),
        TOP_ITEMS,
        Rect::new(0., 0., w, h),
    );
    for (i, (id, r)) in top.into_iter().enumerate() {
        if r.w < 2. || r.h < 2. {
            continue;
        }
        let Some(id) = id else {
            items.push(Item {
                id: None,
                rect: r,
                color: rest_color(),
                label: None,
                folder_header: false,
            });
            continue;
        };
        let hue = HUES[i % HUES.len()];
        if !tree.is_dir(id) {
            items.push(Item {
                id: Some(id),
                rect: r,
                color: file_color(tree, id, 0.45),
                label: label(tree, id, &r),
                folder_header: false,
            });
            continue;
        }
        let nest = r.w >= NEST_MIN && r.h >= NEST_MIN;
        items.push(Item {
            id: Some(id),
            rect: r,
            color: hsla(hue, 0.4, 0.32, 1.),
            label: label(tree, id, &r),
            folder_header: nest,
        });
        if !nest {
            continue;
        }
        let inner = Rect::new(r.x + 2., r.y + HEADER, r.w - 4., r.h - HEADER - 2.);
        let kids = place(tree, &tree.children(id), tree.size(id), NESTED_ITEMS, inner);
        for (j, (kid, kr)) in kids.into_iter().enumerate() {
            if kr.w < 2. || kr.h < 2. {
                continue;
            }
            let (color, text) = match kid {
                None => (rest_color(), None),
                Some(k) if tree.is_dir(k) => (
                    hsla(hue, 0.5, 0.42 + 0.06 * (j % 3) as f32, 1.),
                    label(tree, k, &kr),
                ),
                Some(k) => (file_color(tree, k, 0.55), label(tree, k, &kr)),
            };
            items.push(Item {
                id: kid,
                rect: kr,
                color,
                label: text,
                folder_header: false,
            });
        }
    }
    items
}

impl ScanView {
    pub(crate) fn render_treemap(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let size = self.map.size;
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        if let Some(tree) = &self.tree {
            let key = (self.current, self.version, w as i32, h as i32);
            if self.map.key != Some(key) {
                self.map.items = if w > 4. && h > 4. {
                    build(tree, self.current, w, h)
                } else {
                    Vec::new()
                };
                self.map.key = Some(key);
            }
        }
        let selected = self.selected;
        let view = cx.entity();
        // Measures the space the map has; a change lays it out again.
        let measure = canvas(
            move |bounds, _, cx| {
                view.update(cx, |this, cx| {
                    if this.map.size != bounds.size {
                        this.map.size = bounds.size;
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let boxes = self.map.items.iter().enumerate().map(|(i, item)| {
            let r = item.rect;
            let is_selected = item.id.is_some() && item.id == selected;
            let mut b = div()
                .id(("map", i))
                .absolute()
                .left(px(r.x))
                .top(px(r.y))
                .w(px(r.w))
                .h(px(r.h))
                .bg(item.color)
                .border_1()
                .border_color(theme.background)
                .overflow_hidden()
                .text_xs()
                .text_color(hsla(0., 0., 1., 0.92))
                .px_1();
            if is_selected {
                b = b.border_2().border_color(theme.foreground);
            }
            if let Some(text) = item.label.clone() {
                b = b.child(div().truncate().line_height(px(HEADER - 2.)).child(text));
            }
            if let Some(id) = item.id {
                b = b
                    .cursor_pointer()
                    .when(!item.folder_header, |d| d.hover(|d| d.opacity(0.85)))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        if e.click_count() >= 2 {
                            this.open(id, cx);
                        } else {
                            this.select(id, cx);
                        }
                    }));
            }
            b
        });
        div()
            .id("treemap")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded_md()
            .overflow_hidden()
            .bg(theme.muted)
            .child(measure)
            .children(boxes)
    }
}
