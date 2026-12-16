//! The scene as half blocks: one character cell is two pixels, the upper in the foreground colour
//! of '▀' and the lower in the background colour. Only cells that changed are sent.

use crate::scene::{H, W};
use std::fmt::Write;

pub type Cell = [[u8; 3]; 2];

/// The wordmark with its reflection needs this many columns of the scene.
const WORDMARK: usize = 420;

/// Screen pixels per scene pixel: enough to cover the window, unless that cuts into the wordmark
/// (a portrait monitor), where black bars are the lesser evil.
pub fn scale(width: usize, height: usize) -> usize {
    let cover = width.div_ceil(W).max(height.div_ceil(H));
    cover.min(width / WORDMARK).max(1)
}

pub struct Screen {
    pub cols: usize,
    pub rows: usize,
    /// What the terminal shows; None until drawn.
    shown: Vec<Option<Cell>>,
}

/// 8x8 ordered-dither threshold in 0..1.
fn bayer(x: usize, y: usize) -> f32 {
    let v = (0..3).fold(0, |v, i| {
        let (a, b) = (x >> i & 1, y >> i & 1);
        v << 2 | (a ^ b) << 1 | b
    });
    (v as f32 + 0.5) / 64.0
}

impl Screen {
    pub fn new(cols: usize, rows: usize) -> Self {
        Screen {
            cols,
            rows,
            shown: vec![None; cols * rows],
        }
    }

    /// Scene pixel at a screen pixel, centred: cropped or with black around it.
    fn sample(&self, px: &[[u8; 3]], x: usize, y: usize, reveal: f32) -> [u8; 3] {
        let at = |v: usize, screen: usize, scene: usize| {
            let v = v as isize + (scene as isize - screen as isize).div_euclid(2);
            (0..scene as isize).contains(&v).then_some(v as usize)
        };
        match (at(x, self.cols, W), at(y, self.rows * 2, H)) {
            (Some(x), Some(y)) if reveal >= 1.0 || bayer(x, y) < reveal => px[y * W + x],
            _ => [0; 3],
        }
    }

    /// Append what turns the terminal's picture into this one. `reveal` (0..1) dissolves from black.
    pub fn draw(&mut self, px: &[[u8; 3]], reveal: f32, out: &mut String) {
        let (mut fg, mut bg) = (None, None);
        // a synchronized update: the terminal shows the frame whole
        out.push_str("\x1b[?2026h");
        for row in 0..self.rows {
            let mut pen = None;
            for col in 0..self.cols {
                let cell = [0, 1].map(|half| self.sample(px, col, row * 2 + half, reveal));
                if self.shown[row * self.cols + col] == Some(cell) {
                    continue;
                }
                self.shown[row * self.cols + col] = Some(cell);
                if pen != Some(col) {
                    let _ = write!(out, "\x1b[{};{}H", row + 1, col + 1);
                }
                pen = Some(col + 1);
                let [top, bottom] = cell;
                if bg != Some(bottom) {
                    let _ = write!(out, "\x1b[48;2;{};{};{}m", bottom[0], bottom[1], bottom[2]);
                    bg = Some(bottom);
                }
                if top == bottom {
                    out.push(' ');
                    continue;
                }
                if fg != Some(top) {
                    let _ = write!(out, "\x1b[38;2;{};{};{}m", top[0], top[1], top[2]);
                    fg = Some(top);
                }
                out.push('▀');
            }
        }
        out.push_str("\x1b[0m\x1b[?2026l");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales() {
        assert_eq!(scale(1920, 1200), 3); // Framework 12
        assert_eq!(scale(2560, 1600), 4); // Framework 16
        assert_eq!(scale(2560, 1440), 4);
        assert_eq!(scale(3840, 2160), 6);
        assert_eq!(scale(1200, 1920), 2); // portrait: the wordmark stays whole
        assert_eq!(scale(300, 200), 1);
    }

    /// Just enough of a terminal to read back what draw() sends.
    fn replay(grid: &mut [Cell], cols: usize, out: &str) {
        let (mut at, mut fg, mut bg) = (0, [0u8; 3], [0u8; 3]);
        let mut rest = out;
        while let Some(c) = rest.chars().next() {
            rest = &rest[c.len_utf8()..];
            match c {
                '\x1b' => {
                    let end = rest.find(|c: char| c.is_ascii_alphabetic()).unwrap();
                    let (args, kind) = (&rest[1..end], &rest[end..=end]);
                    let n: Vec<usize> = args.split(';').filter_map(|n| n.parse().ok()).collect();
                    match (kind, n.as_slice()) {
                        ("H", [r, c]) => at = (r - 1) * cols + c - 1,
                        ("m", [38, 2, rgb @ ..]) => fg = [0, 1, 2].map(|i| rgb[i] as u8),
                        ("m", [48, 2, rgb @ ..]) => bg = [0, 1, 2].map(|i| rgb[i] as u8),
                        _ => {}
                    }
                    rest = &rest[end + 1..];
                }
                ' ' => (grid[at], at) = ([bg, bg], at + 1),
                '▀' => (grid[at], at) = ([fg, bg], at + 1),
                _ => panic!("unexpected {c:?}"),
            }
        }
    }

    #[test]
    fn a_terminal_ends_up_showing_the_scene() {
        let mut scene = crate::scene::Scene::new(5);
        // exact, cropped, and with bars on every side
        for (cols, rows) in [(W, H / 2), (451, 127), (700, 230)] {
            let mut screen = Screen::new(cols, rows);
            let mut grid = vec![[[9; 3]; 2]; cols * rows];
            for (t, reveal) in [(0.0, 0.3), (0.1, 1.0), (0.2, 1.0), (0.3, 0.5)] {
                let px = scene.render(t).to_vec();
                let mut out = String::new();
                screen.draw(&px, reveal, &mut out);
                replay(&mut grid, cols, &out);
                for (i, cell) in grid.iter().enumerate() {
                    for half in 0..2 {
                        assert_eq!(cell[half], screen.sample(&px, i % cols, i / cols * 2 + half, reveal));
                    }
                }
            }
        }
    }

    #[test]
    fn the_dissolve_covers_everything_once() {
        let mut seen: Vec<_> = (0..64).map(|i| (bayer(i % 8, i / 8) * 64.0) as usize).collect();
        seen.sort();
        assert_eq!(seen, (0..64).collect::<Vec<_>>());
    }
}
