//! Where everything goes on one monitor: pure geometry, no Wayland.
//!
//! Each workspace is a *section*: a labelled panel holding its windows as tiles.
//! All tiles share one height `h` (their slot widths follow the window's aspect),
//! sections flow left to right into lines like words in a paragraph, a section
//! wider than the screen wraps its own tiles into rows, and the lines are
//! centred. `h` is the largest that fits (binary search), capped so a lone
//! window doesn't fill the screen.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w && py < self.y + self.h
    }
    pub fn center(&self) -> (f64, f64) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
    /// scaled by `s` around its centre
    pub fn scaled(&self, s: f64) -> Rect {
        let (cx, cy) = self.center();
        Rect::new(cx - self.w * s / 2.0, cy - self.h * s / 2.0, self.w * s, self.h * s)
    }
    pub fn lerp(&self, o: &Rect, t: f64) -> Rect {
        let l = |a: f64, b: f64| a + (b - a) * t;
        Rect::new(l(self.x, o.x), l(self.y, o.y), l(self.w, o.w), l(self.h, o.h))
    }
    pub fn offset(&self, dx: f64, dy: f64) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// space kept free around everything
    pub margin: f64,
    /// between tiles of a section
    pub gap: f64,
    /// between sections
    pub section_gap: f64,
    /// inside a section panel, around its tiles
    pub pad: f64,
    /// the workspace label above a section's tiles, and the space under it
    /// (room for the selected tile to grow into without covering the label)
    pub label_h: f64,
    pub label_gap: f64,
    /// slot aspect ratios are clamped to this range (the window is fitted inside)
    pub min_aspect: f64,
    pub max_aspect: f64,
    /// the tile height never exceeds this share of the usable height
    pub max_h_share: f64,
}

impl Default for Params {
    fn default() -> Self {
        Params {
            margin: 48.0,
            gap: 20.0,
            section_gap: 28.0,
            pad: 14.0,
            label_h: 24.0,
            label_gap: 14.0,
            min_aspect: 0.5,
            max_aspect: 2.6,
            max_h_share: 0.42,
        }
    }
}

pub struct SectionIn {
    /// width the label needs (it may make a one-tile section wider)
    pub label_w: f64,
    /// window aspect ratios (w / h), in display order
    pub aspects: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SectionOut {
    /// the panel
    pub rect: Rect,
    /// the label's line, top left of the panel
    pub label: Rect,
    /// per window, in input order: the tile (the window's own aspect, centred in its slot)
    pub tiles: Vec<Rect>,
}

struct Placed {
    w: f64,
    h: f64,
    /// tile slots relative to the panel's top left
    slots: Vec<Rect>,
}

/// Lay one section out at tile height `h`, wrapping at `max_w` (panel width).
fn place_section(s: &SectionIn, h: f64, max_w: f64, p: &Params) -> Placed {
    let inner = (max_w - 2.0 * p.pad).max(1.0);
    let widths: Vec<f64> = s
        .aspects
        .iter()
        .map(|a| (a.clamp(p.min_aspect, p.max_aspect) * h).min(inner))
        .collect();
    // greedy rows
    let mut rows: Vec<(usize, usize, f64)> = vec![]; // start, end, width
    let mut start = 0;
    let mut w = 0.0;
    for (i, &tw) in widths.iter().enumerate() {
        let add = if i == start { tw } else { p.gap + tw };
        if i > start && w + add > inner {
            rows.push((start, i, w));
            start = i;
            w = tw;
        } else {
            w += add;
        }
    }
    if start < widths.len() {
        rows.push((start, widths.len(), w));
    }
    let content_w = rows.iter().map(|r| r.2).fold(0.0, f64::max).max(s.label_w);
    let pw = (content_w + 2.0 * p.pad).min(max_w);
    let mut slots = vec![Rect::default(); widths.len()];
    let top = p.pad + p.label_h + p.label_gap;
    for (ri, &(a, b, rw)) in rows.iter().enumerate() {
        let mut x = (pw - rw) / 2.0;
        let y = top + ri as f64 * (h + p.gap);
        for (j, slot) in slots.iter_mut().enumerate().take(b).skip(a) {
            *slot = Rect::new(x, y, widths[j], h);
            x += widths[j] + p.gap;
        }
    }
    let rows_h = rows.len() as f64 * h + (rows.len().max(1) - 1) as f64 * p.gap;
    Placed {
        w: pw,
        h: top + rows_h + p.pad,
        slots,
    }
}

/// Flow sections into lines; returns (lines of section indices, total height).
fn flow(placed: &[Placed], avail_w: f64, p: &Params) -> (Vec<Vec<usize>>, f64) {
    let mut lines: Vec<Vec<usize>> = vec![];
    let mut w = 0.0;
    for (i, s) in placed.iter().enumerate() {
        match lines.last_mut() {
            Some(l) if w + p.section_gap + s.w <= avail_w => {
                l.push(i);
                w += p.section_gap + s.w;
            }
            _ => {
                lines.push(vec![i]);
                w = s.w;
            }
        }
    }
    let total = lines
        .iter()
        .map(|l| l.iter().map(|&i| placed[i].h).fold(0.0, f64::max))
        .sum::<f64>()
        + (lines.len().max(1) - 1) as f64 * p.section_gap;
    (lines, total)
}

/// Lay out `sections` in a `w` x `h` area (logical px). The result is in
/// input order; an empty input gives an empty output.
pub fn layout(w: f64, h: f64, sections: &[SectionIn], p: &Params) -> Vec<SectionOut> {
    if sections.is_empty() {
        return vec![];
    }
    let avail_w = (w - 2.0 * p.margin).max(50.0);
    let avail_h = (h - 2.0 * p.margin).max(50.0);
    let fits = |th: f64| {
        let placed: Vec<Placed> = sections
            .iter()
            .map(|s| place_section(s, th, avail_w, p))
            .collect();
        let (_, total) = flow(&placed, avail_w, p);
        total <= avail_h
    };
    let (mut lo, mut hi) = (8.0_f64, (avail_h * p.max_h_share).max(8.0));
    if fits(hi) {
        lo = hi;
    } else {
        for _ in 0..40 {
            let mid = (lo + hi) / 2.0;
            if fits(mid) {
                lo = mid
            } else {
                hi = mid
            }
        }
    }
    let th = lo.floor();
    let placed: Vec<Placed> = sections
        .iter()
        .map(|s| place_section(s, th, avail_w, p))
        .collect();
    let (lines, total) = flow(&placed, avail_w, p);
    let mut out = vec![None; sections.len()];
    let mut y = ((h - total) / 2.0).max(p.margin.min(h / 4.0));
    for line in &lines {
        let lw: f64 = line.iter().map(|&i| placed[i].w).sum::<f64>()
            + (line.len() - 1) as f64 * p.section_gap;
        let lh = line.iter().map(|&i| placed[i].h).fold(0.0, f64::max);
        let mut x = (w - lw) / 2.0;
        for &i in line {
            let pl = &placed[i];
            let (px, py) = (x.round(), (y + (lh - pl.h) / 2.0).round());
            let tiles = pl
                .slots
                .iter()
                .zip(&sections[i].aspects)
                .map(|(s, &a)| {
                    // fit the real aspect inside the (clamped) slot
                    let (tw, tht) = if a > s.w / s.h {
                        (s.w, s.w / a)
                    } else {
                        (s.h * a, s.h)
                    };
                    Rect::new(
                        (px + s.x + (s.w - tw) / 2.0).round(),
                        (py + s.y + (s.h - tht) / 2.0).round(),
                        tw.round().max(1.0),
                        tht.round().max(1.0),
                    )
                })
                .collect();
            out[i] = Some(SectionOut {
                rect: Rect::new(px, py, pl.w.round(), pl.h.round()),
                label: Rect::new(px + p.pad, py + p.pad, pl.w - 2.0 * p.pad, p.label_h),
                tiles,
            });
            x += pl.w + p.section_gap;
        }
        y += lh + p.section_gap;
    }
    out.into_iter().map(|s| s.expect("every section placed")).collect()
}

/// The tile nearest to `from` in direction (dx, dy) (one of the four unit
/// directions), among `rects` (any coordinate space shared by all). Prefers
/// tiles straight ahead; None at the edge.
pub fn neighbour(rects: &[Rect], from: usize, dx: f64, dy: f64) -> Option<usize> {
    let (fx, fy) = rects.get(from)?.center();
    rects
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != from)
        .filter_map(|(i, r)| {
            let (cx, cy) = r.center();
            let (vx, vy) = (cx - fx, cy - fy);
            let along = vx * dx + vy * dy;
            if along <= 1.0 {
                return None;
            }
            let across = (vx * dy - vy * dx).abs();
            // straight ahead beats diagonal: weight the sideways distance
            Some((i, along + 2.0 * across))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sec(aspects: &[f64]) -> SectionIn {
        SectionIn {
            label_w: 20.0,
            aspects: aspects.to_vec(),
        }
    }

    fn inside(r: &Rect, w: f64, h: f64) -> bool {
        r.x >= 0.0 && r.y >= 0.0 && r.x + r.w <= w + 0.5 && r.y + r.h <= h + 0.5
    }

    fn overlaps(a: &Rect, b: &Rect) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    #[test]
    fn single_window_is_capped_and_centred() {
        let p = Params::default();
        let out = layout(1600.0, 1000.0, &[sec(&[1.6])], &p);
        let t = out[0].tiles[0];
        assert!(t.h <= (1000.0 - 2.0 * p.margin) * p.max_h_share + 1.0);
        let (cx, _) = t.center();
        assert!((cx - 800.0).abs() < 2.0, "centred: {cx}");
        assert!((t.w / t.h - 1.6).abs() < 0.02);
    }

    #[test]
    fn everything_fits_and_nothing_overlaps() {
        let p = Params::default();
        for n_ws in 1..12 {
            let secs: Vec<_> = (0..n_ws)
                .map(|i| sec(&vec![[1.6, 0.8, 2.4, 1.0][i % 4]; 1 + i % 4]))
                .collect();
            for (w, h) in [(1600.0, 1000.0), (1440.0, 2560.0), (2560.0, 1440.0)] {
                let out = layout(w, h, &secs, &p);
                assert_eq!(out.len(), n_ws);
                let all: Vec<Rect> = out.iter().flat_map(|s| s.tiles.clone()).collect();
                for s in &out {
                    assert!(inside(&s.rect, w, h), "{n_ws} {w}x{h} panel {:?}", s.rect);
                    for t in &s.tiles {
                        assert!(
                            t.x >= s.rect.x - 0.5 && t.x + t.w <= s.rect.x + s.rect.w + 0.5,
                            "tile in panel"
                        );
                    }
                }
                for (i, a) in all.iter().enumerate() {
                    for b in &all[i + 1..] {
                        assert!(!overlaps(a, b), "{n_ws} {w}x{h}: {a:?} {b:?}");
                    }
                }
                for (i, a) in out.iter().enumerate() {
                    for b in &out[i + 1..] {
                        assert!(!overlaps(&a.rect, &b.rect));
                    }
                }
            }
        }
    }

    #[test]
    fn many_windows_in_one_workspace_wrap() {
        let p = Params::default();
        let out = layout(1600.0, 1000.0, &[sec(&[1.6; 12])], &p);
        let ys: std::collections::BTreeSet<i64> =
            out[0].tiles.iter().map(|t| t.y as i64).collect();
        assert!(ys.len() >= 2, "wrapped into rows: {ys:?}");
    }

    #[test]
    fn extreme_aspects_are_fitted_not_stretched() {
        let p = Params::default();
        let out = layout(1600.0, 1000.0, &[sec(&[10.0, 0.1])], &p);
        let (a, b) = (out[0].tiles[0], out[0].tiles[1]);
        assert!((a.w / a.h - 10.0).abs() < 0.5);
        assert!((b.w / b.h - 0.1).abs() < 0.05);
    }

    #[test]
    fn neighbours() {
        let r = |x, y| Rect::new(x, y, 10.0, 10.0);
        let rects = [r(0.0, 0.0), r(100.0, 0.0), r(0.0, 100.0), r(100.0, 100.0), r(200.0, 5.0)];
        assert_eq!(neighbour(&rects, 0, 1.0, 0.0), Some(1));
        assert_eq!(neighbour(&rects, 1, 1.0, 0.0), Some(4));
        assert_eq!(neighbour(&rects, 0, 0.0, 1.0), Some(2));
        assert_eq!(neighbour(&rects, 3, 0.0, -1.0), Some(1));
        assert_eq!(neighbour(&rects, 0, -1.0, 0.0), None);
    }
}
