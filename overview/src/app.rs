//! The overview itself: one full-screen layer surface per monitor (OVERLAY
//! layer), each drawing that monitor's workspaces with live previews of their
//! windows; pointer and keyboard input; the open/close/relayout animations.
//!
//! Capture and the downscale into tile textures are in capture.rs; drawing is
//! in render.rs. Both are `impl App` blocks on this state.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::{Duration, Instant};

use wayland_client::globals::GlobalListContents;
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor::WlCompositor, wl_keyboard, wl_keyboard::WlKeyboard,
    wl_output, wl_output::WlOutput, wl_pointer, wl_pointer::WlPointer, wl_registry::WlRegistry, wl_seat,
    wl_seat::WlSeat, wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1::{self, ExtForeignToplevelHandleV1},
    ext_foreign_toplevel_list_v1::{self, ExtForeignToplevelListV1},
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::ExtImageCopyCaptureFrameV1,
    ext_image_copy_capture_manager_v1::ExtImageCopyCaptureManagerV1,
    ext_image_copy_capture_session_v1::ExtImageCopyCaptureSessionV1,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::ZwlrLayerShellV1,
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

use crate::anim::Tween;
use crate::layout::{self, Rect};
use crate::{egl, gbm, hypr, scene, text};

/// Layer-shell namespace (layer rules match on it).
pub const NAMESPACE: &str = "fedora-hypr-overview";

pub const OPEN_SECS: f64 = 0.24;
pub const CLOSE_SECS: f64 = 0.2;
pub const HOVER_SECS: f64 = 0.14;
pub const RELAYOUT_SECS: f64 = 0.22;
/// how much the selected tile grows: this share of its size, at most
/// HOVER_GROW_MAX logical px on each side (it must not cover its label)
pub const HOVER_SCALE: f64 = 0.06;
pub const HOVER_GROW_MAX: f64 = 8.0;
/// capture interval of a tile that is not selected; the selected one runs free
pub const IDLE_CAPTURE: Duration = Duration::from_millis(125);
/// minimum time between commits of one overlay when nothing is animating:
/// Hyprland's cost follows our commits (docs/overview-capture-prototype.md)
pub const IDLE_COMMIT: Duration = Duration::from_millis(40);

// evdev key codes
const KEY_ESC: u32 = 1;
const KEY_TAB: u32 = 15;
const KEY_Q: u32 = 16;
const KEY_ENTER: u32 = 28;
const KEY_H: u32 = 35;
const KEY_J: u32 = 36;
const KEY_K: u32 = 37;
const KEY_L: u32 = 38;
const KEY_SPACE: u32 = 57;
const KEY_KPENTER: u32 = 96;
const KEY_UP: u32 = 103;
const KEY_LEFT: u32 = 105;
const KEY_RIGHT: u32 = 106;
const KEY_DOWN: u32 = 108;
const KEY_DELETE: u32 = 111;
const BTN_LEFT: u32 = 0x110;
const BTN_MIDDLE: u32 = 0x112;

/// A texture holding rendered text, physical px.
#[derive(Clone, Copy)]
pub struct TextTex {
    pub tex: u32,
    pub w: i32,
    pub h: i32,
}

pub struct Out {
    pub wl: WlOutput,
    pub name: String,
    /// index into `st.monitors`
    pub mon: Option<usize>,
    pub surface: Option<WlSurface>,
    pub layer: Option<ZwlrLayerSurfaceV1>,
    pub vp: Option<WpViewport>,
    pub frac: Option<WpFractionalScaleV1>,
    /// logical size, from configure
    pub size: (i32, i32),
    pub scale: f64,
    pub configured: bool,
    pub surf: Option<egl::Surf>,
    pub sections: Vec<scene::Section>,
    pub cb_pending: bool,
    pub dirty: bool,
    pub full: bool,
    pub damage: Vec<(i32, i32, i32, i32)>,
    pub kick: bool,
    pub last_commit: Option<Instant>,
}

impl Out {
    pub fn phys_size(&self) -> (i32, i32) {
        (
            (self.size.0 as f64 * self.scale).round() as i32,
            (self.size.1 as f64 * self.scale).round() as i32,
        )
    }
}

pub struct ExtTop {
    pub handle: ExtForeignToplevelHandleV1,
    pub identifier: String,
}

pub enum BufState {
    Free,
    /// the compositor is filling it
    Capture,
    /// our GPU is still reading it: free once this sync_file signals
    Reading(OwnedFd),
}

/// The dmabuf a window is captured into, imported for our downscale.
pub struct CapBuf {
    pub _bo: gbm::Bo,
    pub modifier: u64,
    pub wl: WlBuffer,
    pub img: egl::Ptr,
    pub tex: u32,
    pub w: u32,
    pub h: u32,
    pub fourcc: u32,
}

/// A window's preview, triple-buffered: a downscale goes into the next
/// texture, which becomes the front (the one drawn) once the GPU finished it,
/// and is written again only after the frame that last sampled it is done.
pub const TILE_BUFS: usize = 3;
pub struct Tile {
    pub tex: [u32; TILE_BUFS],
    pub fbo: [u32; TILE_BUFS],
    pub w: i32,
    pub h: i32,
    pub front: usize,
    /// the window's write count when this tile was made: flips of older
    /// writes (into a replaced tile) are ignored
    pub base: u64,
    pub read_by: [Option<Rc<OwnedFd>>; TILE_BUFS],
    pub has_content: bool,
}

pub struct Win {
    pub info: hypr::Window,
    /// index into `outs`
    pub out: Option<usize>,
    /// where the layout puts it (logical, output-local), and where it was
    /// before the last relayout
    pub slot: Rect,
    pub prev_slot: Rect,
    pub relayout: Tween,
    /// the real window on its monitor (logical, output-local) when it is shown
    /// there: the open animation starts from it, the close animation ends on it
    pub real: Option<Rect>,
    pub hover: Tween,
    pub gone: bool,
    pub close_requested: bool,
    // capture
    pub top: Option<ExtForeignToplevelHandleV1>,
    pub session: Option<ExtImageCopyCaptureSessionV1>,
    pub frame: Option<ExtImageCopyCaptureFrameV1>,
    pub cap_size: (u32, u32),
    pub cap_dma: Vec<(u32, Vec<u64>)>,
    pub cap_ready: bool,
    pub cap_fresh: bool,
    pub cap_dead: bool,
    pub buf: Option<CapBuf>,
    pub buf_state: BufState,
    pub y_invert: bool,
    pub last_req: Option<Instant>,
    pub retry_at: Option<Instant>,
    pub fails: u32,
    pub tile: Option<Tile>,
    pub writes: u64,
    /// captures completed (for -v)
    pub captures: u64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Phase {
    Open,
    Closing,
}

pub struct App {
    pub qh: QueueHandle<App>,
    pub compositor: WlCompositor,
    pub layer_shell: ZwlrLayerShellV1,
    pub viewporter: WpViewporter,
    pub frac_mgr: Option<WpFractionalScaleManagerV1>,
    pub cursor_mgr: Option<WpCursorShapeManagerV1>,
    pub dmabuf: Option<ZwpLinuxDmabufV1>,
    pub ext_src: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    pub ext_copy: Option<ExtImageCopyCaptureManagerV1>,
    pub cursor_dev: Option<WpCursorShapeDeviceV1>,
    pub outs: Vec<Out>,
    pub tops: Vec<ExtTop>,
    pub wins: Vec<Win>,
    pub st: hypr::State,
    pub gbm: Option<gbm::Gbm>,
    pub egl: Option<egl::Egl>,
    pub font: Option<text::Font>,
    pub theme: text::Theme,
    pub text_cache: HashMap<(String, u32, u32), TextTex>,
    /// downscales in flight: (fence, window, its write number)
    pub flips: Vec<(OwnedFd, usize, u64)>,
    pub sel: Option<usize>,
    /// (output, x, y) logical, surface-local
    pub pointer: Option<(usize, f64, f64)>,
    pub shift: bool,
    pub open: Tween,
    pub phase: Phase,
    pub picked: Option<usize>,
    pub exit: Option<String>,
    pub last_input: Instant,
    pub threads: Vec<std::thread::JoinHandle<()>>,
    pub verbose: bool,
    pub layout_params: layout::Params,
}

impl App {
    pub fn log(&self, msg: impl AsRef<str>) {
        if self.verbose {
            eprintln!("overview: {}", msg.as_ref());
        }
    }

    pub fn now() -> Instant {
        Instant::now()
    }

    /// Something other than tile content changed on every overlay.
    pub fn redraw_all(&mut self) {
        for o in &mut self.outs {
            o.dirty = true;
            o.full = true;
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        !self.open.done(now)
            || self
                .wins
                .iter()
                .any(|w| !w.gone && (!w.hover.done(now) || !w.relayout.done(now)))
    }

    // ------------------------------------------------------------ scene

    /// The real window's rect on its output, if its workspace is shown there.
    /// `visible` lists (monitor, active workspace, special workspace).
    fn real_rect(&self, w: &hypr::Window, visible: &[(String, String, Option<String>)]) -> Option<Rect> {
        let (mname, active, special) = visible.iter().find(|v| v.0 == w.monitor)?;
        // an open special workspace covers the normal one
        let shown = match special {
            Some(s) => *s == w.workspace,
            None => *active == w.workspace,
        };
        if !shown || w.hidden {
            return None;
        }
        let m = self.st.monitors.iter().find(|m| &m.name == mname)?;
        Some(Rect::new(
            (w.at.0 - m.x) as f64,
            (w.at.1 - m.y) as f64,
            w.size.0 as f64,
            w.size.1 as f64,
        ))
    }

    fn visible_now(&self) -> Vec<(String, String, Option<String>)> {
        self.st
            .monitors
            .iter()
            .map(|m| (m.name.clone(), m.active_ws.clone(), m.special_ws.clone()))
            .collect()
    }

    pub fn set_real_rects(&mut self, visible: &[(String, String, Option<String>)]) {
        let reals: Vec<Option<Rect>> = self.wins.iter().map(|w| self.real_rect(&w.info, visible)).collect();
        for (w, r) in self.wins.iter_mut().zip(reals) {
            w.real = r;
        }
    }

    pub fn measure_label(&self, s: &str) -> f64 {
        self.font
            .as_ref()
            .map(|f| f.measure(s, LABEL_PX) as f64)
            .unwrap_or(s.chars().count() as f64 * 9.0)
    }

    /// (Re)lay every output out from the windows still alive. `animate` moves
    /// tiles from where they are to their new slots.
    pub fn relayout(&mut self, animate: bool) {
        let now = Self::now();
        let alive: Vec<usize> = (0..self.wins.len()).filter(|&i| !self.wins[i].gone).collect();
        let st = hypr::State {
            monitors: self.st.monitors.clone(),
            workspaces: self.st.workspaces.clone(),
            windows: alive.iter().map(|&i| self.wins[i].info.clone()).collect(),
        };
        let sizes: Vec<Option<(f64, f64)>> = (0..st.monitors.len())
            .map(|mi| {
                self.outs
                    .iter()
                    .find(|o| o.mon == Some(mi) && o.configured)
                    .map(|o| (o.size.0 as f64, o.size.1 as f64))
            })
            .collect();
        let measure = |s: &str| self.measure_label(s);
        let scenes = scene::build(&st, &|mi| sizes[mi], &measure, &self.layout_params);
        for sc in scenes {
            let Some(oi) = self.outs.iter().position(|o| o.mon == Some(sc.monitor)) else {
                continue;
            };
            let mut sections = sc.sections;
            for s in &mut sections {
                for (k, wi) in s.windows.iter_mut().enumerate() {
                    *wi = alive[*wi];
                    let new = s.out.tiles[k];
                    let w = &mut self.wins[*wi];
                    w.out = Some(oi);
                    if animate && w.slot != new && w.slot.w > 0.0 {
                        w.prev_slot = w.slot_now(now);
                        w.relayout = Tween::new(0.0);
                        w.relayout.set(1.0, RELAYOUT_SECS, now);
                    }
                    w.slot = new;
                }
            }
            self.outs[oi].sections = sections;
        }
        self.redraw_all();
    }

    // ------------------------------------------------------------ actions

    pub fn start_close(&mut self, pick: Option<usize>) {
        if self.phase == Phase::Closing {
            return;
        }
        let now = Self::now();
        self.phase = Phase::Closing;
        self.picked = pick;
        // what will be on screen once we are gone: the picked window's
        // workspace replaces what its monitor showed
        let mut visible = self.visible_now();
        if let Some(p) = pick {
            let w = &self.wins[p].info;
            if let Some(v) = visible.iter_mut().find(|v| v.0 == w.monitor) {
                if w.workspace.starts_with("special:") {
                    v.2 = Some(w.workspace.clone());
                } else {
                    v.1 = w.workspace.clone();
                    v.2 = None;
                }
            }
        }
        self.set_real_rects(&visible);
        self.open.set(0.0, CLOSE_SECS, now);
        self.redraw_all();
    }

    pub fn pick(&mut self, wi: usize) {
        if self.phase == Phase::Closing || self.wins[wi].gone {
            return;
        }
        let addr = self.wins[wi].info.addr;
        self.log(format!("focus {addr:#x}"));
        self.threads.push(std::thread::spawn(move || hypr::focus_window(addr)));
        self.start_close(Some(wi));
    }

    pub fn close_window(&mut self, wi: usize) {
        if self.phase == Phase::Closing || self.wins[wi].gone || self.wins[wi].close_requested {
            return;
        }
        let addr = self.wins[wi].info.addr;
        self.log(format!("close {addr:#x}"));
        self.wins[wi].close_requested = true;
        self.threads.push(std::thread::spawn(move || hypr::close_window(addr)));
        self.redraw_all();
    }

    /// The window is gone (its toplevel closed): drop its tile and relayout.
    pub fn remove_window(&mut self, wi: usize) {
        if self.wins[wi].gone {
            return;
        }
        self.log(format!("window {:#x} gone", self.wins[wi].info.addr));
        let out = self.wins[wi].out;
        if self.sel == Some(wi) {
            // the nearest tile on the same output, else any
            let rects: Vec<(usize, Rect)> = self
                .wins
                .iter()
                .enumerate()
                .filter(|(i, w)| *i != wi && !w.gone && w.out.is_some())
                .map(|(i, w)| (i, w.slot))
                .collect();
            let (cx, cy) = self.wins[wi].slot.center();
            self.sel = rects
                .iter()
                .filter(|(i, _)| self.wins[*i].out == out)
                .chain(rects.iter())
                .min_by(|a, b| {
                    let d = |r: &Rect| {
                        let (x, y) = r.center();
                        (x - cx).hypot(y - cy)
                    };
                    d(&a.1).total_cmp(&d(&b.1))
                })
                .map(|(i, _)| *i);
            if let Some(s) = self.sel {
                self.wins[s].hover.set(1.0, HOVER_SECS, Self::now());
            }
        }
        let w = &mut self.wins[wi];
        w.gone = true;
        if let Some(f) = w.frame.take() {
            f.destroy();
            // the compositor drops a destroyed frame's copy; the kernel keeps the
            // buffer alive under any GPU job still writing it
            w.buf_state = BufState::Free;
        }
        if let Some(s) = w.session.take() {
            s.destroy();
        }
        self.relayout(true);
    }

    pub fn select(&mut self, wi: Option<usize>) {
        if wi == self.sel {
            return;
        }
        let now = Self::now();
        if let Some(old) = self.sel {
            self.wins[old].hover.set(0.0, HOVER_SECS, now);
        }
        if let Some(new) = wi {
            self.wins[new].hover.set(1.0, HOVER_SECS, now);
        }
        self.sel = wi;
        self.redraw_all();
    }

    fn visible_wins(&self) -> Vec<usize> {
        (0..self.wins.len())
            .filter(|&i| !self.wins[i].gone && self.wins[i].out.is_some())
            .collect()
    }

    /// Move the selection in a direction, across monitors (global coordinates).
    fn step(&mut self, dx: f64, dy: f64) {
        let vis = self.visible_wins();
        if vis.is_empty() {
            return;
        }
        let Some(cur) = self.sel.and_then(|s| vis.iter().position(|&v| v == s)) else {
            self.select(Some(vis[0]));
            return;
        };
        let rects: Vec<Rect> = vis.iter().map(|&i| self.global_slot(i)).collect();
        if let Some(n) = layout::neighbour(&rects, cur, dx, dy) {
            self.select(Some(vis[n]));
        }
    }

    /// Tab order: monitors left to right, then the layout order.
    fn cycle(&mut self, back: bool) {
        let mut order: Vec<usize> = vec![];
        let mut outs: Vec<usize> = (0..self.outs.len()).collect();
        outs.sort_by_key(|&o| {
            self.outs[o]
                .mon
                .map(|m| (self.st.monitors[m].x, self.st.monitors[m].y))
                .unwrap_or((i32::MAX, 0))
        });
        for o in outs {
            for s in &self.outs[o].sections {
                order.extend(s.windows.iter().filter(|&&i| !self.wins[i].gone));
            }
        }
        if order.is_empty() {
            return;
        }
        let pos = self.sel.and_then(|s| order.iter().position(|&o| o == s));
        let n = order.len();
        let next = match (pos, back) {
            (None, _) => 0,
            (Some(p), false) => (p + 1) % n,
            (Some(p), true) => (p + n - 1) % n,
        };
        self.select(Some(order[next]));
    }

    fn global_slot(&self, wi: usize) -> Rect {
        let w = &self.wins[wi];
        let (ox, oy) = w
            .out
            .and_then(|o| self.outs[o].mon)
            .map(|m| (self.st.monitors[m].x as f64, self.st.monitors[m].y as f64))
            .unwrap_or((0.0, 0.0));
        w.slot.offset(ox, oy)
    }

    pub fn key(&mut self, key: u32) {
        self.last_input = Self::now();
        if self.phase == Phase::Closing {
            return;
        }
        match key {
            KEY_ESC => self.start_close(None),
            KEY_ENTER | KEY_KPENTER | KEY_SPACE => match self.sel {
                Some(s) => self.pick(s),
                None => self.start_close(None),
            },
            KEY_LEFT | KEY_H => self.step(-1.0, 0.0),
            KEY_RIGHT | KEY_L => self.step(1.0, 0.0),
            KEY_UP | KEY_K => self.step(0.0, -1.0),
            KEY_DOWN | KEY_J => self.step(0.0, 1.0),
            KEY_TAB => self.cycle(self.shift),
            KEY_Q | KEY_DELETE => {
                if let Some(s) = self.sel {
                    self.close_window(s)
                }
            }
            _ => {}
        }
    }

    /// The tile under a point of output `oi`, topmost first.
    pub fn hit(&self, oi: usize, x: f64, y: f64) -> Option<usize> {
        let now = Self::now();
        let mut order = self.draw_order(oi);
        order.reverse();
        order.into_iter().find(|&wi| self.tile_rect(wi, now).contains(x, y))
    }

    /// Windows of output `oi` in drawing order (the selected one last, on top).
    pub fn draw_order(&self, oi: usize) -> Vec<usize> {
        let mut v: Vec<usize> = self.outs[oi]
            .sections
            .iter()
            .flat_map(|s| s.windows.iter().copied())
            .filter(|&i| !self.wins[i].gone)
            .collect();
        if let Some(s) = self.sel {
            if let Some(p) = v.iter().position(|&i| i == s) {
                v.remove(p);
                v.push(s);
            }
        }
        v
    }

    /// The close button of tile `wi` (logical, output-local): a circle in its
    /// top right corner, as (centre x, centre y, radius).
    pub fn close_button(&self, wi: usize, now: Instant) -> (f64, f64, f64) {
        let r = self.tile_rect(wi, now);
        let rad = 11.0;
        (r.x + r.w - rad - 6.0, r.y + rad + 6.0, rad)
    }

    pub fn over_close_button(&self, wi: usize, x: f64, y: f64) -> bool {
        let (cx, cy, r) = self.close_button(wi, Self::now());
        (x - cx).hypot(y - cy) <= r + 3.0
    }

    pub fn motion(&mut self, oi: usize, x: f64, y: f64) {
        self.last_input = Self::now();
        let prev_over = self.pointer.map(|(o, px, py)| (o, self.hit(o, px, py)));
        self.pointer = Some((oi, x, y));
        if self.phase == Phase::Closing {
            return;
        }
        let h = self.hit(oi, x, y);
        if h.is_some() {
            self.select(h);
        }
        // the close button's highlight and the hover-only parts follow the pointer
        if prev_over != Some((oi, h)) || h.is_some() {
            if let Some(o) = self.outs.get_mut(oi) {
                o.dirty = true;
                o.full = true;
            }
        }
    }

    pub fn button(&mut self, button: u32) {
        self.last_input = Self::now();
        if self.phase == Phase::Closing {
            return;
        }
        let Some((oi, x, y)) = self.pointer else { return };
        let h = self.hit(oi, x, y);
        match (button, h) {
            (BTN_LEFT, Some(wi)) if self.over_close_button(wi, x, y) => self.close_window(wi),
            (BTN_LEFT, Some(wi)) => self.pick(wi),
            (BTN_LEFT, None) => self.start_close(None),
            (BTN_MIDDLE, Some(wi)) => self.close_window(wi),
            _ => {}
        }
    }
}

pub const LABEL_PX: f32 = 15.0;

impl Win {
    pub fn new(info: hypr::Window) -> Win {
        Win {
            info,
            out: None,
            slot: Rect::default(),
            prev_slot: Rect::default(),
            relayout: Tween::new(1.0),
            real: None,
            hover: Tween::new(0.0),
            gone: false,
            close_requested: false,
            top: None,
            session: None,
            frame: None,
            cap_size: (0, 0),
            cap_dma: vec![],
            cap_ready: false,
            cap_fresh: true,
            cap_dead: false,
            buf: None,
            buf_state: BufState::Free,
            y_invert: false,
            last_req: None,
            retry_at: None,
            fails: 0,
            tile: None,
            writes: 0,
            captures: 0,
        }
    }

    /// The layout slot, moving from the previous one after a relayout.
    pub fn slot_now(&self, now: Instant) -> Rect {
        self.prev_slot.lerp(&self.slot, self.relayout.value(now))
    }
}

impl App {
    /// Where tile `wi` is drawn now (logical, output-local) and how opaque.
    pub fn tile_geom(&self, wi: usize, now: Instant) -> (Rect, f64) {
        let w = &self.wins[wi];
        let p = self.open.value(now);
        let slot = w.slot_now(now);
        let (base, alpha) = match w.real {
            Some(r) => (r.lerp(&slot, p), 1.0),
            None => (slot.scaled(0.9 + 0.1 * p), p),
        };
        let alpha = if w.close_requested { alpha * 0.5 } else { alpha };
        let grow = (HOVER_SCALE * base.w.max(base.h) / 2.0).min(HOVER_GROW_MAX);
        let k = grow * w.hover.value(now) * p;
        // uniform scale: the longer side grows by k on each side
        (base.scaled(1.0 + 2.0 * k / base.w.max(base.h).max(1.0)), alpha)
    }

    pub fn tile_rect(&self, wi: usize, now: Instant) -> Rect {
        self.tile_geom(wi, now).0
    }
}

// ---------------------------------------------------------------- dispatch

impl Dispatch<WlRegistry, GlobalListContents> for App {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

delegate_noop!(App: WlCompositor);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: ZwlrLayerShellV1);
delegate_noop!(App: WpFractionalScaleManagerV1);
delegate_noop!(App: WpCursorShapeManagerV1);
delegate_noop!(App: WpCursorShapeDeviceV1);
delegate_noop!(App: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(App: ExtImageCopyCaptureManagerV1);
delegate_noop!(App: ExtImageCaptureSourceV1);
delegate_noop!(App: ignore WlSurface);
delegate_noop!(App: ignore ZwpLinuxDmabufV1);
// ext_image_copy_capture does not use wl_buffer.release
delegate_noop!(App: ignore WlBuffer);

impl Dispatch<ZwpLinuxBufferParamsV1, ()> for App {
    fn event(
        s: &mut Self,
        _: &ZwpLinuxBufferParamsV1,
        e: zwp_linux_buffer_params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_linux_buffer_params_v1::Event::Failed = e {
            // create_immed: the compositor rejected a buffer. The capture using it
            // fails too and is retried; nothing else to do here.
            s.log("dmabuf import failed in the compositor");
        }
    }
}

impl Dispatch<WlOutput, usize> for App {
    fn event(s: &mut Self, _: &WlOutput, e: wl_output::Event, oi: &usize, _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = e {
            if let Some(o) = s.outs.get_mut(*oi) {
                o.name = name;
            }
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, usize> for App {
    fn event(
        s: &mut Self,
        ls: &ZwlrLayerSurfaceV1,
        e: zwlr_layer_surface_v1::Event,
        oi: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                ls.ack_configure(serial);
                let oi = *oi;
                let size = (width as i32, height as i32);
                let changed = s.outs[oi].size != size || !s.outs[oi].configured;
                {
                    let o = &mut s.outs[oi];
                    o.size = size;
                    o.configured = true;
                    if let Some(vp) = &o.vp {
                        vp.set_destination(size.0.max(1), size.1.max(1));
                    }
                }
                s.ensure_surface(oi);
                if changed {
                    s.relayout(false);
                }
            }
            zwlr_layer_surface_v1::Event::Closed => s.exit = Some("layer surface closed".into()),
            _ => {}
        }
    }
}

impl Dispatch<WpFractionalScaleV1, usize> for App {
    fn event(
        s: &mut Self,
        _: &WpFractionalScaleV1,
        e: wp_fractional_scale_v1::Event,
        oi: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            let v = scale as f64 / 120.0;
            if v > 0.0 && (s.outs[*oi].scale - v).abs() > 1e-6 {
                s.outs[*oi].scale = v;
                s.ensure_surface(*oi);
                s.redraw_all();
            }
        }
    }
}

impl Dispatch<WlCallback, usize> for App {
    fn event(
        s: &mut Self,
        _: &WlCallback,
        _: wayland_client::protocol::wl_callback::Event,
        oi: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(o) = s.outs.get_mut(*oi) {
            o.cb_pending = false;
        }
    }
}

impl Dispatch<WlSeat, ()> for App {
    fn event(s: &mut Self, seat: &WlSeat, e: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(c),
        } = e
        {
            if c.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
            if c.contains(wl_seat::Capability::Pointer) {
                let p = seat.get_pointer(qh, ());
                if let Some(m) = &s.cursor_mgr {
                    s.cursor_dev = Some(m.get_pointer(&p, qh, ()));
                }
            }
        }
    }
}

impl Dispatch<WlPointer, ()> for App {
    fn event(s: &mut Self, _: &WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                if let Some(d) = &s.cursor_dev {
                    d.set_shape(serial, wp_cursor_shape_device_v1::Shape::Default);
                }
                if let Some(oi) = s.outs.iter().position(|o| o.surface.as_ref() == Some(&surface)) {
                    s.motion(oi, surface_x, surface_y);
                }
            }
            wl_pointer::Event::Motion {
                surface_x, surface_y, ..
            } => {
                if let Some((oi, _, _)) = s.pointer {
                    s.motion(oi, surface_x, surface_y);
                }
            }
            wl_pointer::Event::Leave { .. } => {
                if let Some((oi, _, _)) = s.pointer.take() {
                    if let Some(o) = s.outs.get_mut(oi) {
                        o.dirty = true;
                        o.full = true;
                    }
                }
            }
            wl_pointer::Event::Button {
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => s.button(button),
            _ => {}
        }
    }
}

impl Dispatch<WlKeyboard, ()> for App {
    fn event(s: &mut Self, _: &WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_keyboard::Event::Key {
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => s.key(key),
            // xkb's Shift is the first modifier bit in every standard keymap
            wl_keyboard::Event::Modifiers { mods_depressed, .. } => s.shift = mods_depressed & 1 != 0,
            _ => {}
        }
    }
}

impl Dispatch<ExtForeignToplevelListV1, ()> for App {
    fn event(
        s: &mut Self,
        _: &ExtForeignToplevelListV1,
        e: ext_foreign_toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_foreign_toplevel_list_v1::Event::Toplevel { toplevel } = e {
            s.tops.push(ExtTop {
                handle: toplevel,
                identifier: String::new(),
            });
        }
    }
    wayland_client::event_created_child!(App, ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ExtForeignToplevelHandleV1, ()> for App {
    fn event(
        s: &mut Self,
        h: &ExtForeignToplevelHandleV1,
        e: ext_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                if let Some(t) = s.tops.iter_mut().find(|t| &t.handle == h) {
                    t.identifier = identifier;
                }
            }
            ext_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(wi) = s.wins.iter().position(|w| w.top.as_ref() == Some(h)) {
                    s.remove_window(wi);
                }
                s.tops.retain(|t| &t.handle != h);
                h.destroy();
            }
            _ => {}
        }
    }
}
