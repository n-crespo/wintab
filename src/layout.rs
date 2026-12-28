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

    /// The largest whole-pixel rect of the given aspect ratio, centred in `self`.
    pub fn fit(&self, aspect: f32) -> Rect {
        let w = self.w.min(self.h * aspect).round();
        let h = (w / aspect).min(self.h).round();
        Rect { x: (self.x + (self.w - w) / 2.0).round(), y: (self.y + (self.h - h) / 2.0).round(), w, h }
    }
}

/// Sizes in physical pixels.
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub scale: f32,
    pub pad: f32,
    pub gap: f32,
    /// Corner radius of what is in a card. The curves around it follow it.
    pub content_radius: f32,
    pub inner: f32,
    /// Height of what is in a card: an icon or a preview.
    pub content: f32,
    pub icon: f32,
    /// Height of the line under each row, where the selected title goes.
    pub title: f32,
}

impl Metrics {
    pub fn new(scale: f32, previews: bool) -> Self {
        // Windows have smaller corners than app icons. The icon's is slightly
        // less than its real one, or the curves around it get too round.
        let (content, icon, content_radius) = if previews { (160.0, 64.0, 8.0) } else { (88.0, 88.0, 16.0) };
        Self {
            scale,
            pad: 10.0 * scale,
            gap: 4.0 * scale,
            content_radius: content_radius * scale,
            inner: 6.0 * scale,
            content: (content * scale).round(),
            icon: (icon * scale).round(),
            title: 26.0 * scale,
        }
    }

    pub fn card_radius(&self) -> f32 {
        self.content_radius + self.inner
    }

    pub fn panel_radius(&self) -> f32 {
        self.card_radius() + self.pad
    }

    pub fn content_area(&self, card: Rect) -> Rect {
        let inset = self.inner;
        Rect { x: card.x + inset, y: card.y + inset, w: card.w - 2.0 * inset, h: card.h - 2.0 * inset }
    }

    /// Whole pixels, so that the icon is not blurred.
    pub fn icon_area(&self, card: Rect) -> Rect {
        let area = self.content_area(card);
        let size = self.icon.min(area.w).min(area.h);
        Rect { x: area.x + (area.w - size) / 2.0, y: area.y + (area.h - size) / 2.0, w: size, h: size }.fit(1.0)
    }

    /// The app icon on a preview: centred on its bottom edge, down to the
    /// edge of the card.
    pub fn badge(&self, card: Rect) -> Rect {
        let size = (self.icon / 2.0).min(card.h / 3.0);
        Rect { x: card.x + (card.w - size) / 2.0, y: card.y + card.h - size, w: size, h: size }.fit(1.0)
    }

    pub fn close_button(&self, card: Rect) -> Rect {
        let size = 22.0 * self.scale;
        let inset = 4.0 * self.scale;
        Rect { x: card.x + card.w - inset - size, y: card.y + inset, w: size, h: size }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub cards: Vec<Rect>,
}

impl Layout {
    /// Picks the largest content size whose rows fit in `max_w` x `max_h`.
    pub fn new(aspects: &[f32], max_w: f32, max_h: f32, m: &Metrics) -> Self {
        let mut content = m.content;
        loop {
            let card = (content + 2.0 * m.inner).round();
            let width = |a: &f32| (a.clamp(0.5, 2.2) * content + 2.0 * m.inner).round();
            let widths: Vec<f32> = aspects.iter().map(width).collect();
            let limit = max_w - 2.0 * m.pad;
            let rows = pack(&widths, limit, m.gap).len().max(1) as f32;
            // The title line already adds space at the bottom.
            let height = 1.5 * m.pad + rows * (card + m.title) + (rows - 1.0) * m.gap;
            if height > max_h && content > 16.0 * m.scale {
                content *= 0.95;
                continue;
            }
            let row_w = balanced_width(&widths, limit, m.gap);
            // With no cards, leave room for the "No open windows" message.
            let content = if aspects.is_empty() { 240.0 * m.scale } else { row_w };
            let width = (content + 2.0 * m.pad).min(max_w).ceil();
            let mut layout = Layout { width, height: height.ceil(), cards: Vec::new() };
            layout.place(&widths, card, m);
            return layout;
        }
    }

    fn place(&mut self, widths: &[f32], card: f32, m: &Metrics) {
        // The slack absorbs float rounding from the width computed in `new`.
        let rows = pack(widths, self.width - 2.0 * m.pad + 0.5, m.gap);
        let mut y = m.pad;
        for row in rows {
            let row = &widths[row];
            let total = row.iter().sum::<f32>() + m.gap * (row.len() - 1) as f32;
            let mut x = ((self.width - total) / 2.0).round();
            for &w in row {
                self.cards.push(Rect { x, y, w, h: card });
                x += w + m.gap;
            }
            y += card + m.title + m.gap;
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
        Layout::new(&vec![1.0; n], 1300.0, 750.0, &Metrics::new(1.0, false))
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
    fn panel_hugs_a_single_card() {
        let (l, pad) = (layout(1), Metrics::new(1.0, false).pad);
        assert!((l.cards[0].x - pad).abs() <= 1.0, "{l:?}");
    }

    #[test]
    fn rows_are_balanced() {
        let l = layout(16);
        let last = l.cards.last().unwrap().y;
        assert_eq!(l.cards.iter().filter(|c| c.y == last).count(), 8);
    }

    #[test]
    fn vertical_navigation_wraps_and_keeps_the_column() {
        let l = layout(16);
        assert_eq!(l.vertical(1, true), 9);
        assert_eq!(l.vertical(9, true), 1);
        assert_eq!(l.vertical(0, false), 8);
        assert_eq!(layout(2).vertical(1, true), 1);
        assert_eq!(layout(0).vertical(0, true), 0);
    }

    #[test]
    fn previews_of_any_shape_fit() {
        let m = Metrics::new(1.0, true);
        let aspects: Vec<f32> = [0.4, 1.0, 1.6, 3.5].into_iter().cycle().take(30).collect();
        let l = Layout::new(&aspects, 1300.0, 750.0, &m);
        assert!(l.width <= 1300.0 && l.height <= 750.0, "{}x{}", l.width, l.height);
        for (&card, &aspect) in l.cards.iter().zip(&aspects) {
            let (area, r) = (m.content_area(card), m.content_area(card).fit(aspect));
            assert!(r.x >= area.x - 1.0 && r.x + r.w <= area.x + area.w + 1.0, "{r:?} in {area:?}");
            assert!(r.y >= area.y - 1.0 && r.y + r.h <= area.y + area.h + 1.0, "{r:?} in {area:?}");
            assert!(card.x >= 0.0 && card.x + card.w <= l.width);
        }
    }
}
