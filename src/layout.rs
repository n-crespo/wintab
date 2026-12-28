//! Pure geometry: arranges cards into centred rows and handles 2D navigation.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    /// The smallest whole-pixel rect that covers `self`.
    pub fn to_pixels(self) -> Rect {
        let (x, y) = (self.x.floor(), self.y.floor());
        Rect { x, y, w: (self.x + self.w).ceil() - x, h: (self.y + self.h).ceil() - y }
    }

    /// The largest rect of the given aspect ratio, centred in `self`.
    pub fn fit(&self, aspect: f32) -> Rect {
        let w = self.w.min(self.h * aspect);
        let h = w / aspect;
        Rect { x: self.x + (self.w - w) / 2.0, y: self.y + (self.h - h) / 2.0, w, h }
    }
}

/// Sizes in physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub scale: f32,
    pub pad: f32,
    pub gap: f32,
    pub inner: f32,
    pub header: f32,
    pub footer: f32,
    pub thumb: f32,
    pub min_card: f32,
}

impl Metrics {
    pub fn new(scale: f32) -> Self {
        Self {
            scale,
            pad: 16.0 * scale,
            gap: 4.0 * scale,
            inner: 10.0 * scale,
            header: 32.0 * scale,
            footer: 32.0 * scale,
            thumb: 170.0 * scale,
            min_card: 130.0 * scale,
        }
    }

    pub fn thumb_area(&self, card: Rect) -> Rect {
        Rect {
            x: card.x + self.inner,
            y: card.y + self.header,
            w: card.w - 2.0 * self.inner,
            h: card.h - self.header - self.inner,
        }
    }

    pub fn close_button(&self, card: Rect) -> Rect {
        let size = 22.0 * self.scale;
        let inset = (self.header - size) / 2.0;
        Rect { x: card.x + card.w - inset - size, y: card.y + inset, w: size, h: size }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub thumb: f32,
    pub cards: Vec<Rect>,
}

impl Layout {
    /// Picks the largest thumbnail size whose rows fit in `max_w` x `max_h`.
    pub fn new(aspects: &[f32], max_w: f32, max_h: f32, m: &Metrics) -> Self {
        let mut thumb = m.thumb;
        loop {
            let widths = card_widths(aspects, thumb, m);
            let limit = max_w - 2.0 * m.pad;
            let rows = pack(&widths, limit, m.gap).len().max(1) as f32;
            let card_h = thumb + m.header + m.inner;
            let height = 2.0 * m.pad + rows * card_h + (rows - 1.0) * m.gap + m.footer;
            if height > max_h && thumb > 24.0 * m.scale {
                thumb *= 0.95;
                continue;
            }
            let row_w = balanced_width(&widths, limit, m.gap);
            let width = (row_w + 2.0 * m.pad).max(400.0 * m.scale).min(max_w).ceil();
            let mut layout = Layout { width, height: height.ceil(), thumb, cards: Vec::new() };
            layout.place(aspects, m);
            return layout;
        }
    }

    /// Re-places cards without changing the panel or thumbnail size, so the
    /// panel stays still while the user types a filter.
    pub fn place(&mut self, aspects: &[f32], m: &Metrics) {
        let widths = card_widths(aspects, self.thumb, m);
        // The slack absorbs float rounding from the width computed in `new`.
        let rows = pack(&widths, self.width - 2.0 * m.pad + 0.5, m.gap);
        let card_h = (self.thumb + m.header + m.inner).floor();
        self.cards.clear();
        let mut y = m.pad;
        for row in rows {
            let row = &widths[row];
            let total = row.iter().sum::<f32>() + m.gap * (row.len() - 1) as f32;
            let mut x = ((self.width - total) / 2.0).round();
            for &w in row {
                self.cards.push(Rect { x, y, w, h: card_h });
                x += w + m.gap;
            }
            y += card_h + m.gap;
        }
    }

    /// Index of the card one row away from `from`, closest horizontally.
    /// Wraps between the first and last rows.
    pub fn vertical(&self, from: usize, down: bool) -> usize {
        let Some(cur) = self.cards.get(from) else { return 0 };
        let mut ys: Vec<f32> = self.cards.iter().map(|c| c.y).collect();
        ys.dedup();
        let row = ys.iter().position(|&y| y == cur.y).unwrap_or(0);
        let target = ys[(row + if down { 1 } else { ys.len() - 1 }) % ys.len()];
        if target == cur.y {
            return from;
        }
        let centre = |c: &Rect| c.x + c.w / 2.0;
        let distance = |i: usize| (centre(&self.cards[i]) - centre(cur)).abs();
        (0..self.cards.len())
            .filter(|&i| self.cards[i].y == target)
            .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
            .unwrap_or(from)
    }
}

fn card_widths(aspects: &[f32], thumb: f32, m: &Metrics) -> Vec<f32> {
    let width = |a: &f32| (a.clamp(0.5, 2.2) * thumb + 2.0 * m.inner).max(m.min_card).round();
    aspects.iter().map(width).collect()
}

/// Greedily splits cards into rows no wider than `limit`.
fn pack(widths: &[f32], limit: f32, gap: f32) -> Vec<std::ops::Range<usize>> {
    let mut rows = Vec::new();
    let (mut start, mut used) = (0, 0.0);
    for (i, &w) in widths.iter().enumerate() {
        if i > start && used + gap + w > limit {
            rows.push(start..i);
            start = i;
            used = w;
        } else {
            used += if i > start { gap + w } else { w };
        }
    }
    if start < widths.len() {
        rows.push(start..widths.len());
    }
    rows
}

/// The narrowest row width that needs no more rows than `limit` does, which
/// avoids leaving a lone card on the last row.
fn balanced_width(widths: &[f32], limit: f32, gap: f32) -> f32 {
    let rows = pack(widths, limit, gap).len();
    let (mut lo, mut hi) = (0.0, limit);
    while hi - lo > 1.0 {
        let mid = (lo + hi) / 2.0;
        if pack(widths, mid, gap).len() <= rows && widths.iter().all(|&w| w <= mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(n: usize) -> Layout {
        Layout::new(&vec![1.6; n], 1300.0, 750.0, &Metrics::new(1.0))
    }

    #[test]
    fn cards_stay_inside_the_panel_without_overlapping() {
        for n in 0..=60 {
            let l = layout(n);
            assert_eq!(l.cards.len(), n);
            assert!(l.width <= 1300.0 && l.height <= 750.0, "{n} cards: {}x{}", l.width, l.height);
            for (i, a) in l.cards.iter().enumerate() {
                assert!(a.x >= 0.0 && a.x + a.w <= l.width && a.y + a.h <= l.height, "{n}: {a:?}");
                for b in &l.cards[i + 1..] {
                    let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                    assert!(apart, "{n}: {a:?} overlaps {b:?}");
                }
            }
        }
    }

    #[test]
    fn rows_are_balanced() {
        let l = layout(6);
        let last = l.cards.last().unwrap().y;
        assert_eq!(l.cards.iter().filter(|c| c.y == last).count(), 3);
    }

    #[test]
    fn filtering_keeps_the_panel_size() {
        let mut l = layout(8);
        let (w, h) = (l.width, l.height);
        l.place(&[1.6, 1.0], &Metrics::new(1.0));
        assert_eq!((l.width, l.height, l.cards.len()), (w, h, 2));
    }

    #[test]
    fn vertical_navigation_wraps_and_keeps_the_column() {
        let l = layout(6);
        assert_eq!(l.vertical(1, true), 4);
        assert_eq!(l.vertical(4, true), 1);
        assert_eq!(l.vertical(0, false), 3);
        assert_eq!(layout(2).vertical(1, true), 1);
        assert_eq!(layout(0).vertical(0, true), 0);
    }

    #[test]
    fn fit_preserves_aspect() {
        let r = Rect { x: 0.0, y: 0.0, w: 100.0, h: 100.0 }.fit(2.0);
        assert_eq!(r, Rect { x: 0.0, y: 25.0, w: 100.0, h: 50.0 });
    }
}
