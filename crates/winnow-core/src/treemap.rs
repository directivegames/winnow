//! Squarified treemap layout (Bruls, Huizing and van Wijk): splits a
//! rectangle into one rectangle per value, each with an area in proportion to
//! its value and as close to square as the order allows.

/// A rectangle in whatever units the caller draws in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn area(&self) -> f32 {
        self.w * self.h
    }

    /// The rectangle with `by` taken off every side (never below zero size).
    pub fn inset(&self, by: f32) -> Rect {
        let bx = by.min(self.w / 2.);
        let byy = by.min(self.h / 2.);
        Rect::new(
            self.x + bx,
            self.y + byy,
            self.w - 2. * bx,
            self.h - 2. * byy,
        )
    }
}

/// The worst aspect ratio of a row of `areas` laid along a side `side` long.
fn worst(areas: &[f32], side: f32) -> f32 {
    let sum: f32 = areas.iter().sum();
    if sum <= 0. || side <= 0. {
        return f32::INFINITY;
    }
    let (min, max) = areas
        .iter()
        .fold((f32::INFINITY, 0f32), |(lo, hi), &a| (lo.min(a), hi.max(a)));
    let s2 = side * side;
    let sum2 = sum * sum;
    (s2 * max / sum2).max(sum2 / (s2 * min))
}

/// One rectangle per value, in the same order. `values` should be sorted
/// largest first for the best shapes. Zero values get empty rectangles.
pub fn layout(values: &[u64], rect: Rect) -> Vec<Rect> {
    let mut out = vec![Rect::new(rect.x, rect.y, 0., 0.); values.len()];
    let total: f64 = values.iter().map(|&v| v as f64).sum();
    if total <= 0. || rect.w <= 0. || rect.h <= 0. {
        return out;
    }
    let scale = f64::from(rect.area()) / total;
    let areas: Vec<f32> = values.iter().map(|&v| (v as f64 * scale) as f32).collect();
    let mut free = rect;
    let mut start = 0;
    // Zero values sort last; stop at the first.
    let n = areas.iter().rposition(|&a| a > 0.).map_or(0, |i| i + 1);
    while start < n {
        let side = free.w.min(free.h);
        let mut end = start + 1;
        while end < n && worst(&areas[start..=end], side) <= worst(&areas[start..end], side) {
            end += 1;
        }
        let row = &areas[start..end];
        let sum: f32 = row.iter().sum();
        if free.w >= free.h {
            // A column along the left side.
            let w = if free.h > 0. {
                (sum / free.h).min(free.w)
            } else {
                0.
            };
            let mut y = free.y;
            for (i, &a) in row.iter().enumerate() {
                let h = if w > 0. { a / w } else { 0. };
                out[start + i] = Rect::new(free.x, y, w, h);
                y += h;
            }
            free = Rect::new(free.x + w, free.y, free.w - w, free.h);
        } else {
            // A row along the top.
            let h = if free.w > 0. {
                (sum / free.w).min(free.h)
            } else {
                0.
            };
            let mut x = free.x;
            for (i, &a) in row.iter().enumerate() {
                let w = if h > 0. { a / h } else { 0. };
                out[start + i] = Rect::new(x, free.y, w, h);
                x += w;
            }
            free = Rect::new(free.x, free.y + h, free.w, free.h - h);
        }
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rectangles_fill_the_area_in_proportion_to_their_values() {
        let values = [600, 300, 60, 30, 10];
        let rect = Rect::new(10., 20., 300., 200.);
        let rects = layout(&values, rect);
        let total: u64 = values.iter().sum();
        for (v, r) in values.iter().zip(&rects) {
            let want = rect.area() * *v as f32 / total as f32;
            assert!(
                (r.area() - want).abs() < 0.5,
                "{r:?} should have area {want}"
            );
            assert!(r.x >= rect.x - 0.01 && r.y >= rect.y - 0.01);
            assert!(r.x + r.w <= rect.x + rect.w + 0.01);
            assert!(r.y + r.h <= rect.y + rect.h + 0.01);
        }
    }

    #[test]
    fn rectangles_do_not_overlap() {
        let values = [50, 40, 30, 20, 10, 5, 5, 1];
        let rects = layout(&values, Rect::new(0., 0., 120., 80.));
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let ox = (a.x + a.w).min(b.x + b.w) - a.x.max(b.x);
                let oy = (a.y + a.h).min(b.y + b.h) - a.y.max(b.y);
                assert!(ox <= 0.01 || oy <= 0.01, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn equal_values_in_a_square_make_squares() {
        let rects = layout(&[1, 1, 1, 1], Rect::new(0., 0., 100., 100.));
        for r in rects {
            assert!(
                (r.w - 50.).abs() < 0.01 && (r.h - 50.).abs() < 0.01,
                "{r:?}"
            );
        }
    }

    #[test]
    fn zero_values_and_empty_areas_give_empty_rectangles() {
        let rects = layout(&[10, 0], Rect::new(0., 0., 10., 10.));
        assert_eq!(rects[1].area(), 0.);
        let rects = layout(&[0, 0], Rect::new(0., 0., 10., 10.));
        assert!(rects.iter().all(|r| r.area() == 0.));
        let rects = layout(&[5], Rect::new(0., 0., 0., 10.));
        assert_eq!(rects[0].area(), 0.);
    }
}
