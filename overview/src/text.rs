//! Labels: one font (fontconfig's bold sans, found with `fc-match`), rendered
//! to alpha bitmaps with fontdue. Strings are short and drawn often, so each
//! is rasterised once into its own texture by the caller.

use std::process::Command;

pub struct Font {
    f: fontdue::Font,
}

/// A rendered string: alpha, rows top to bottom.
pub struct Bitmap {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

impl Font {
    pub fn load() -> Option<Font> {
        let path = std::env::var("FH_OVERVIEW_FONT").ok().or_else(|| {
            let out = Command::new("fc-match")
                .args(["-f", "%{file}", "sans:bold"])
                .output()
                .ok()?;
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        })?;
        let bytes = std::fs::read(path.trim()).ok()?;
        let f = fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()?;
        Some(Font { f })
    }

    fn advance(&self, c: char, px: f32) -> f32 {
        self.f.metrics(c, px).advance_width
    }

    pub fn measure(&self, s: &str, px: f32) -> f32 {
        s.chars().map(|c| self.advance(c, px)).sum()
    }

    /// `s` at `px`, cut with an ellipsis to fit `max_w`.
    pub fn render(&self, s: &str, px: f32, max_w: f32) -> Bitmap {
        let mut chars: Vec<char> = s.chars().filter(|c| !c.is_control()).collect();
        if self.measure(&chars.iter().collect::<String>(), px) > max_w {
            let ell = self.advance('…', px);
            let mut w = 0.0;
            let mut keep = 0;
            for (i, &c) in chars.iter().enumerate() {
                let a = self.advance(c, px);
                if w + a + ell > max_w {
                    break;
                }
                w += a;
                keep = i + 1;
            }
            chars.truncate(keep);
            while chars.last().is_some_and(|c| c.is_whitespace()) {
                chars.pop();
            }
            chars.push('…');
        }
        let lm = self.f.horizontal_line_metrics(px);
        let (ascent, descent) = lm
            .map(|m| (m.ascent, m.descent))
            .unwrap_or((px * 0.8, -px * 0.2));
        let h = (ascent - descent).ceil().max(1.0) as usize;
        let w = (chars.iter().map(|&c| self.advance(c, px)).sum::<f32>().ceil() as usize).max(1);
        let mut data = vec![0u8; w * h];
        let mut x = 0.0f32;
        for &c in &chars {
            let (m, bmp) = self.f.rasterize(c, px);
            // glyph box: xmin from the pen, ymin above the baseline (bottom edge)
            let gx = (x + m.xmin as f32).round() as i64;
            let gy = (ascent - m.height as f32 - m.ymin as f32).round() as i64;
            for row in 0..m.height {
                for col in 0..m.width {
                    let (px_, py_) = (gx + col as i64, gy + row as i64);
                    if px_ < 0 || py_ < 0 || px_ >= w as i64 || py_ >= h as i64 {
                        continue;
                    }
                    let d = &mut data[py_ as usize * w + px_ as usize];
                    *d = (*d).max(bmp[row * m.width + col]);
                }
            }
            x += m.advance_width;
        }
        Bitmap { w, h, data }
    }
}

/// The current fedora-hypr theme's colours (`colors.toml`), premultiplied RGBA
/// is up to the caller. Falls back to a neutral dark palette.
pub struct Theme {
    pub accent: [f32; 3],
    pub background: [f32; 3],
    pub foreground: [f32; 3],
}

fn hex(s: &str) -> Option<[f32; 3]> {
    let s = s.trim().trim_matches('"').trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some([
        ((v >> 16) & 255) as f32 / 255.0,
        ((v >> 8) & 255) as f32 / 255.0,
        (v & 255) as f32 / 255.0,
    ])
}

impl Theme {
    pub fn parse(toml: &str) -> Theme {
        let mut t = Theme {
            accent: [0.54, 0.71, 0.98],
            background: [0.07, 0.07, 0.09],
            foreground: [0.9, 0.9, 0.92],
        };
        for line in toml.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let Some(c) = hex(v) else { continue };
            match k.trim() {
                "accent" => t.accent = c,
                "background" => t.background = c,
                "foreground" => t.foreground = c,
                _ => {}
            }
        }
        t
    }

    pub fn load() -> Theme {
        let home = std::env::var("HOME").unwrap_or_default();
        let p = format!("{home}/.config/fedora-hypr/current/theme/colors.toml");
        Theme::parse(&std::fs::read_to_string(p).unwrap_or_default())
    }
}

/// premultiplied RGBA
pub fn rgba(c: [f32; 3], a: f32) -> [f32; 4] {
    [c[0] * a, c[1] * a, c[2] * a, a]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_colours() {
        let t = Theme::parse("accent = \"#9ccfd8\"\nbackground = \"#191724\"\ncolor0 = \"#000000\"\nbogus\n");
        assert!((t.accent[0] - 0x9c as f32 / 255.0).abs() < 1e-6);
        assert!((t.background[2] - 0x24 as f32 / 255.0).abs() < 1e-6);
        // unset keys keep the fallback
        assert!(t.foreground[0] > 0.8);
    }
}
