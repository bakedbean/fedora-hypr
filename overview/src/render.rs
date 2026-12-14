//! Drawing one overlay frame per monitor: backdrop, workspace panels and their
//! labels, the tiles (live previews, or a placeholder until the first capture
//! lands), the selection ring, the hovered tile's title and close button.
//!
//! Frames are paced by wl_surface.frame. While anything animates every overlay
//! redraws each frame; otherwise one commits only when something changed, at
//! most every IDLE_COMMIT, damaging only the tiles that changed.

use std::rc::Rc;
use std::time::Instant;

use crate::app::{App, Phase, TextTex, IDLE_COMMIT, LABEL_PX};
use crate::egl::Fill;
use crate::layout::Rect;
use crate::text::rgba;

const TILE_RADIUS: f64 = 10.0;
const PANEL_RADIUS: f64 = 16.0;
const TITLE_PX: f32 = 13.0;

impl App {
    /// Create or resize output `oi`'s EGL surface to its configured size.
    pub fn ensure_surface(&mut self, oi: usize) {
        let Some(egl) = self.egl.as_ref() else { return };
        let o = &mut self.outs[oi];
        if !o.configured {
            return;
        }
        let size = o.phys_size();
        if size.0 <= 0 || size.1 <= 0 {
            return;
        }
        match o.surf.as_mut() {
            Some(s) => egl.resize(s, size),
            None => {
                let Some(ws) = o.surface.as_ref() else { return };
                use wayland_client::Proxy;
                match unsafe { egl.surface(ws.id().as_ptr() as *mut _, size) } {
                    Ok(s) => o.surf = Some(s),
                    Err(e) => {
                        eprintln!("overview: {e}");
                        self.exit = Some("EGL surface failed".into());
                        return;
                    }
                }
            }
        }
        o.dirty = true;
        o.full = true;
    }

    /// Text at `px` (logical) for a surface of `scale`, cut to `max_w` (logical).
    fn text(&mut self, s: &str, px: f32, scale: f64, max_w: f64) -> Option<TextTex> {
        let ppx = px * scale as f32;
        let pmax = (max_w * scale).max(1.0).round() as f32;
        let key = (s.to_string(), ppx.to_bits(), pmax.to_bits());
        if let Some(t) = self.text_cache.get(&key) {
            return Some(*t);
        }
        let bmp = self.font.as_ref()?.render(s, ppx, pmax);
        let tex = self.egl.as_ref()?.alpha_texture(bmp.w as i32, bmp.h as i32, &bmp.data);
        let t = TextTex {
            tex,
            w: bmp.w as i32,
            h: bmp.h as i32,
        };
        self.text_cache.insert(key, t);
        Some(t)
    }

    /// Tile `wi` changed content: redraw its area on its overlay.
    pub fn damage_tile(&mut self, wi: usize, now: Instant) {
        let Some(oi) = self.wins[wi].out else { return };
        let r = self.tile_rect(wi, now);
        let o = &mut self.outs[oi];
        let s = o.scale;
        let m = 8.0;
        o.damage.push((
            ((r.x - m) * s).floor() as i32,
            ((r.y - m) * s).floor() as i32,
            ((r.w + 2.0 * m) * s).ceil() as i32,
            ((r.h + 2.0 * m) * s).ceil() as i32,
        ));
        o.dirty = true;
    }

    /// When the next held-back frame may be committed (None = nothing held back).
    pub fn next_commit_at(&self) -> Option<Instant> {
        self.outs
            .iter()
            .filter(|o| (o.dirty || o.kick) && !o.cb_pending)
            .filter_map(|o| o.last_commit.map(|l| l + IDLE_COMMIT))
            .min()
    }

    pub fn render_all(&mut self) {
        // labels are cached per string and width; a long session with many
        // relayouts must not collect them forever
        if self.text_cache.len() > 256 {
            if let Some(e) = &self.egl {
                for t in self.text_cache.values() {
                    e.delete_texture(t.tex);
                }
            }
            self.text_cache.clear();
        }
        let now = Instant::now();
        let animating = self.animating(now);
        for oi in 0..self.outs.len() {
            self.render(oi, now, animating);
        }
    }

    fn render(&mut self, oi: usize, now: Instant, animating: bool) {
        {
            let o = &mut self.outs[oi];
            if !o.configured || o.surf.is_none() || o.cb_pending {
                return;
            }
            if o.kick {
                // a 1 px commit makes Hyprland repaint this monitor, which serves
                // pending captures of windows on it
                o.kick = false;
                o.dirty = true;
                o.damage.push((0, 0, 1, 1));
            }
            if animating {
                o.dirty = true;
                o.full = true;
            }
            if !o.dirty {
                return;
            }
            if !animating && o.last_commit.is_some_and(|l| now < l + IDLE_COMMIT) {
                return; // main loop wakes at next_commit_at
            }
        }
        self.draw(oi, now);
        let qh = self.qh.clone();
        let o = &mut self.outs[oi];
        o.surface.as_ref().unwrap().frame(&qh, oi);
        o.cb_pending = true;
        let damage = if o.full {
            None
        } else {
            Some(std::mem::take(&mut o.damage))
        };
        let egl = self.egl.as_ref().unwrap();
        if !egl.swap(o.surf.as_ref().unwrap(), damage.as_deref()) {
            self.exit = Some("eglSwapBuffers failed".into());
            return;
        }
        o.damage.clear();
        o.full = false;
        o.dirty = false;
        o.last_commit = Some(now);
        // the tiles' front textures are in use until this frame is done
        match egl.fence(true) {
            Ok(f) => self.mark_sampled(oi, Rc::new(f)),
            Err(e) => {
                eprintln!("overview: {e}");
                self.exit = Some("frame fence failed".into());
            }
        }
    }

    fn draw(&mut self, oi: usize, now: Instant) {
        let p = self.open.value(now);
        let scale = self.outs[oi].scale;
        let (bg, fg, accent) = (self.theme.background, self.theme.foreground, self.theme.accent);
        let ph = |r: &Rect| {
            (
                (r.x * scale) as f32,
                (r.y * scale) as f32,
                (r.w * scale) as f32,
                (r.h * scale) as f32,
            )
        };
        // text textures first: creating one switches GL state
        let sections: Vec<(Rect, Rect, bool, Option<TextTex>)> = self.outs[oi]
            .sections
            .clone()
            .iter()
            .map(|s| {
                let t = self.text(&s.label, LABEL_PX, scale, s.out.label.w.max(10.0));
                (s.out.rect, s.out.label, s.active, t)
            })
            .collect();
        let order = self.draw_order(oi);
        let pointer = self.pointer.filter(|(o, _, _)| *o == oi);
        // per tile: the selected tile's title pill, and the placeholder's app
        // name and title (no preview yet, or none possible)
        let mut texts: Vec<(Option<TextTex>, Option<TextTex>, Option<TextTex>)> = vec![];
        for &wi in &order {
            // text is cut to the layout slot, not the animated rect: one texture
            // per string, not one per frame of an animation
            let r = self.wins[wi].slot;
            let sel = self.sel == Some(wi);
            let title = if sel {
                let t = self.wins[wi].info.title.clone();
                let t = if t.is_empty() {
                    self.wins[wi].info.class.clone()
                } else {
                    t
                };
                self.text(&t, TITLE_PX, scale, (r.w - 40.0).max(20.0))
            } else {
                None
            };
            let has = self.wins[wi].tile.as_ref().is_some_and(|t| t.has_content);
            let (class, ptitle) = if has {
                (None, None)
            } else {
                let info = self.wins[wi].info.clone();
                let c = self.text(&info.class, LABEL_PX, scale, (r.w - 20.0).max(20.0));
                // the selected tile shows its title in the pill already
                let t = if sel || info.title.is_empty() {
                    None
                } else {
                    self.text(&info.title, TITLE_PX, scale, (r.w - 20.0).max(20.0))
                };
                (c, t)
            };
            texts.push((title, class, ptitle));
        }
        let cross = self.text("×", 17.0, scale, 40.0);
        let empty =
            if self.wins.iter().all(|w| w.gone) && self.outs[oi].mon.is_some_and(|m| self.st.monitors[m].focused) {
                self.text("No open windows", LABEL_PX, scale, 400.0)
            } else {
                None
            };

        let egl = self.egl.as_ref().unwrap();
        let o = &self.outs[oi];
        let surf = o.surf.as_ref().unwrap();
        let sc = scale as f32;
        egl.begin(surf, rgba(bg, (0.95 * p) as f32));
        let pa = p as f32;
        for (rect, label, active, t) in &sections {
            let fill = rgba(fg, if *active { 0.10 } else { 0.05 });
            egl.draw(
                surf,
                ph(rect),
                Fill::Solid(fill),
                (PANEL_RADIUS * scale) as f32,
                pa,
                0.0,
            );
            if let Some(t) = t {
                let c = if *active { rgba(accent, 1.0) } else { rgba(fg, 0.75) };
                let y = label.y * scale + (label.h * scale - t.h as f64) / 2.0;
                egl.draw(
                    surf,
                    ((label.x * scale) as f32, y as f32, t.w as f32, t.h as f32),
                    Fill::Mask(t.tex, c),
                    0.0,
                    pa,
                    0.0,
                );
            }
        }
        if let Some(t) = empty {
            let (w, h) = (o.size.0 as f64 * scale, o.size.1 as f64 * scale);
            let r = (
                ((w - t.w as f64) / 2.0) as f32,
                ((h - t.h as f64) / 2.0) as f32,
                t.w as f32,
                t.h as f32,
            );
            egl.draw(surf, r, Fill::Mask(t.tex, rgba(fg, 0.8)), 0.0, pa, 0.0);
        }
        let radius = (TILE_RADIUS * scale) as f32;
        for (k, &wi) in order.iter().enumerate() {
            let (r, a) = self.tile_geom(wi, now);
            let a = a as f32;
            let w = &self.wins[wi];
            let sel = self.sel == Some(wi);
            if sel {
                let h = (w.hover.value(now) * p) as f32;
                let ring = Rect::new(r.x - 4.0, r.y - 4.0, r.w + 8.0, r.h + 8.0);
                egl.draw(
                    surf,
                    ph(&ring),
                    Fill::Solid(rgba(accent, 1.0)),
                    radius + 4.0 * sc,
                    a * h,
                    3.0 * sc,
                );
            }
            match w.tile.as_ref().filter(|t| t.has_content) {
                Some(t) => egl.draw(surf, ph(&r), Fill::Tex(t.tex[t.front]), radius, a, 0.0),
                None => {
                    egl.draw(surf, ph(&r), Fill::Solid(rgba(fg, 0.10)), radius, a, 0.0);
                    // app name, and the title under it, centred together
                    let (c, t) = (texts[k].1, texts[k].2);
                    let gap = 6.0 * sc;
                    let total = c.map_or(0.0, |c| c.h as f32) + t.map_or(0.0, |t| t.h as f32 + gap);
                    let (cx, cy) = r.center();
                    let (cx, mut y) = ((cx * scale) as f32, (cy * scale) as f32 - total / 2.0);
                    if let Some(c) = c {
                        egl.draw(
                            surf,
                            (cx - c.w as f32 / 2.0, y, c.w as f32, c.h as f32),
                            Fill::Mask(c.tex, rgba(fg, 0.85)),
                            0.0,
                            a,
                            0.0,
                        );
                        y += c.h as f32 + gap;
                    }
                    if let Some(t) = t {
                        egl.draw(
                            surf,
                            (cx - t.w as f32 / 2.0, y, t.w as f32, t.h as f32),
                            Fill::Mask(t.tex, rgba(fg, 0.55)),
                            0.0,
                            a,
                            0.0,
                        );
                    }
                }
            }
            if !sel || self.phase != Phase::Open {
                continue;
            }
            if let Some(t) = texts[k].0 {
                let (tw, th) = (t.w as f64 / scale, t.h as f64 / scale);
                let pill = Rect::new(
                    r.x + (r.w - tw - 20.0) / 2.0,
                    r.y + r.h - th - 10.0 - 10.0,
                    tw + 20.0,
                    th + 10.0,
                );
                egl.draw(
                    surf,
                    ph(&pill),
                    Fill::Solid([0.0, 0.0, 0.0, 0.7]),
                    (pill.h / 2.0 * scale) as f32,
                    a,
                    0.0,
                );
                let tr = Rect::new(pill.x + 10.0, pill.y + 5.0, tw, th);
                egl.draw(surf, ph(&tr), Fill::Mask(t.tex, rgba(fg, 1.0)), 0.0, a, 0.0);
            }
            if let Some((_, px, py)) = pointer {
                if r.contains(px, py) {
                    let (cx, cy, rad) = self.close_button(wi, now);
                    let over = (px - cx).hypot(py - cy) <= rad + 3.0;
                    let c = if over { rgba(accent, 1.0) } else { [0.0, 0.0, 0.0, 0.75] };
                    let b = Rect::new(cx - rad, cy - rad, 2.0 * rad, 2.0 * rad);
                    egl.draw(surf, ph(&b), Fill::Solid(c), (rad * scale) as f32, a, 0.0);
                    if let Some(t) = cross {
                        let xr = (
                            (cx * scale) as f32 - t.w as f32 / 2.0,
                            (cy * scale) as f32 - t.h as f32 / 2.0,
                            t.w as f32,
                            t.h as f32,
                        );
                        let xc = if over { rgba(bg, 1.0) } else { rgba(fg, 1.0) };
                        egl.draw(surf, xr, Fill::Mask(t.tex, xc), 0.0, a, 0.0);
                    }
                }
            }
        }
    }
}
