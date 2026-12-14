//! Live window contents: ext_image_copy_capture of each window's
//! ext_foreign_toplevel handle (identifier = Hyprland's stableId) into a dmabuf
//! of its own, imported as an EGLImage and box-filter-downscaled into the
//! window's tile texture. See docs/overview-capture-prototype.md for why each
//! piece is the way it is:
//!
//! - one buffer per window, at exactly the capture size: on amdgpu a smaller
//!   view of a larger tiled buffer does not import, so a shared pool can't
//!   count on views;
//! - modifiers = the compositor's offer that EGL can import for sampling, and
//!   never INVALID (implicit); gbm picks among them;
//! - a buffer is captured into again only after our read of it finished (our
//!   own fence): implicit sync was shown on i915, not on amdgpu;
//! - every capture request commits the overlay of the window's monitor (a
//!   "kick"): Hyprland serves a pending capture at that monitor's next repaint
//!   and does not schedule one itself;
//! - tiles that aren't selected are captured at IDLE_CAPTURE; the selected one
//!   as fast as it comes.

use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::rc::Rc;
use std::time::{Duration, Instant};

use wayland_client::protocol::wl_output;
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1,
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::zwp_linux_buffer_params_v1;

use crate::app::{App, BufState, CapBuf, Phase, Tile, Win, HOVER_GROW_MAX, HOVER_SCALE, IDLE_CAPTURE, TILE_BUFS};
use crate::{egl, gbm};

const ARGB8888: u32 = 0x3432_5241; // 'AR24'
const XRGB8888: u32 = 0x3432_5258; // 'XR24'
const MOD_LINEAR: u64 = 0;
/// give up on a window after this many failed captures in a row
const MAX_FAILS: u32 = 8;

/// A sync_file has signalled (POLLIN). A poll error or hangup counts as
/// signalled: such a fence never will, and waiting would freeze the tile for
/// good. The worst case is one torn preview frame, never memory unsafety
/// (the GPU keeps a buffer alive while a job uses it).
pub fn fence_done(fd: &OwnedFd) -> bool {
    use rustix::event::PollFlags as F;
    let mut p = [rustix::event::PollFd::new(fd, F::IN)];
    let zero = rustix::event::Timespec { tv_sec: 0, tv_nsec: 0 };
    match rustix::event::poll(&mut p, Some(&zero)) {
        Ok(_) => !p[0].revents().is_empty(),
        Err(_) => true,
    }
}

/// When window `w` may next be captured, or None if it is not waiting for the
/// clock (gone, given up, no session or monitor, a capture or our read in
/// flight, or closing with a preview already shown). The main loop sleeps
/// until the earliest of these, so anything that can never be requested must
/// be None here, or it would wake the loop at once forever.
pub fn capture_at(w: &Win, has_session: bool, selected: bool, closing: bool, now: Instant) -> Option<Instant> {
    if w.gone || w.cap_dead || !w.cap_ready || !has_session || w.frame.is_some() || w.out.is_none() {
        return None;
    }
    if !matches!(w.buf_state, BufState::Free) {
        return None;
    }
    if closing && w.tile.as_ref().is_some_and(|t| t.has_content) {
        return None;
    }
    let interval = if selected { Duration::ZERO } else { IDLE_CAPTURE };
    let t = w.last_req.map(|l| l + interval);
    match (t, w.retry_at) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        // never captured: due now (the caller's `now`: a fresh Instant would
        // be later than it, and never due)
        (None, None) => Some(now),
    }
}

impl App {
    /// One capture session per window that has an ext toplevel.
    pub fn setup_sessions(&mut self) {
        let (Some(src), Some(copy)) = (self.ext_src.clone(), self.ext_copy.clone()) else {
            eprintln!("overview: compositor lacks ext_image_copy_capture; previews stay empty");
            return;
        };
        if self.dmabuf.is_none() || self.gbm.is_none() {
            eprintln!("overview: no dmabuf support; previews stay empty");
            return;
        }
        let qh = self.qh.clone();
        for wi in 0..self.wins.len() {
            let sid = self.wins[wi].info.stable_id.clone();
            if sid.is_empty() {
                continue;
            }
            if self.off_monitor(wi) {
                // Hyprland never renders a window outside every monitor (a
                // scrolling layout parks windows there), so neither capture
                // protocol ever completes for it: show the placeholder
                self.log(format!(
                    "window {:#x} lies off its monitor: no preview",
                    self.wins[wi].info.addr
                ));
                continue;
            }
            // exact: Hyprland's ext identifier is the client's stableId
            let Some(t) = self.tops.iter().find(|t| t.identifier == sid) else {
                self.log(format!("no ext toplevel for stableId {sid}"));
                continue;
            };
            let source = src.create_source(&t.handle, &qh, ());
            let s = copy.create_session(&source, ext_image_copy_capture_manager_v1::Options::empty(), &qh, wi);
            source.destroy();
            self.wins[wi].top = Some(t.handle.clone());
            self.wins[wi].session = Some(s);
        }
    }

    /// The window's rect does not touch its monitor's.
    fn off_monitor(&self, wi: usize) -> bool {
        let w = &self.wins[wi].info;
        let Some(m) = self.st.monitors.iter().find(|m| m.name == w.monitor) else {
            return false;
        };
        let (x, y, ww, wh) = (w.at.0, w.at.1, w.size.0, w.size.1);
        x >= m.x + m.w || y >= m.y + m.h || x + ww <= m.x || y + wh <= m.y
    }

    fn capture_at(&self, wi: usize, now: Instant) -> Option<Instant> {
        let w = &self.wins[wi];
        capture_at(
            w,
            w.session.is_some(),
            self.sel == Some(wi),
            self.phase == Phase::Closing,
            now,
        )
    }

    /// The next time a capture becomes due (None: nothing will by the clock alone).
    pub fn next_capture_at(&self) -> Option<Instant> {
        let now = Instant::now();
        (0..self.wins.len()).filter_map(|wi| self.capture_at(wi, now)).min()
    }

    pub fn request_due(&mut self) {
        let now = Instant::now();
        for wi in 0..self.wins.len() {
            if self.capture_at(wi, now).is_some_and(|t| now >= t) {
                self.request(wi, now);
            }
        }
    }

    /// Modifiers to allocate `fourcc` with: the compositor's offer that EGL imports.
    fn usable_mods(&self, fourcc: u32, offered: &[u64]) -> Vec<u64> {
        let ours = self.egl.as_ref().map(|e| e.modifiers(fourcc)).unwrap_or_default();
        offered
            .iter()
            .copied()
            .filter(|m| *m != gbm::MOD_INVALID && ours.contains(m))
            .collect()
    }

    /// A buffer for window `wi` at its capture size, (re)allocated if needed.
    fn ensure_buf(&mut self, wi: usize) -> Result<(), String> {
        let (w, h) = self.wins[wi].cap_size;
        if w == 0 || h == 0 {
            return Err("no capture size".into());
        }
        // XR24 first (no alpha to blend), AR24 otherwise: the first format with a
        // modifier both sides support
        let offers: Vec<(u32, Vec<u64>)> = [XRGB8888, ARGB8888]
            .iter()
            .filter_map(|f| self.wins[wi].cap_dma.iter().find(|(o, _)| o == f).cloned())
            .collect();
        if offers.is_empty() {
            return Err("no XR24/AR24 dmabuf format offered".into());
        }
        let (fourcc, mods) = offers
            .iter()
            .map(|(f, offered)| (*f, self.usable_mods(*f, offered)))
            .find(|(_, m)| !m.is_empty())
            .unwrap_or((offers[0].0, vec![]));
        if let Some(b) = &self.wins[wi].buf {
            if (b.w, b.h, b.fourcc) == (w, h, fourcc) && mods.contains(&b.modifier) {
                return Ok(());
            }
        }
        self.drop_buf(wi);
        if mods.is_empty() {
            return Err("no modifier both the compositor and EGL support".into());
        }
        // the driver's choice among them first; LINEAR as the last resort
        let mut tries = vec![mods.clone()];
        if mods.contains(&MOD_LINEAR) && mods.len() > 1 {
            tries.push(vec![MOD_LINEAR]);
        }
        let mut err = String::new();
        for m in tries {
            match self.alloc_buf(w, h, fourcc, &m) {
                Ok(b) => {
                    self.log(format!(
                        "window {:#x}: {w}x{h} {} modifier {:#018x}, {:.1} MB",
                        self.wins[wi].info.addr,
                        gbm::fourcc_str(fourcc),
                        b.modifier,
                        b._bo.bytes() as f64 / 1e6
                    ));
                    self.wins[wi].buf = Some(b);
                    return Ok(());
                }
                Err(e) => err = e,
            }
        }
        Err(err)
    }

    fn alloc_buf(&mut self, w: u32, h: u32, fourcc: u32, mods: &[u64]) -> Result<CapBuf, String> {
        let bo = self.gbm.as_ref().ok_or("no gbm")?.alloc(w, h, fourcc, mods, false)?;
        let planes: Vec<egl::PlaneDesc> = bo
            .planes
            .iter()
            .map(|p| egl::PlaneDesc {
                fd: p.fd.as_raw_fd(),
                offset: p.offset,
                stride: p.stride,
            })
            .collect();
        let (img, tex) = self
            .egl
            .as_ref()
            .ok_or("no EGL")?
            .import(w, h, fourcc, bo.modifier, &planes)?;
        let params = self
            .dmabuf
            .as_ref()
            .ok_or("no linux_dmabuf")?
            .create_params(&self.qh, ());
        for (pi, p) in bo.planes.iter().enumerate() {
            params.add(
                p.fd.as_fd(),
                pi as u32,
                p.offset,
                p.stride,
                (bo.modifier >> 32) as u32,
                bo.modifier as u32,
            );
        }
        let wl = params.create_immed(
            w as i32,
            h as i32,
            fourcc,
            zwp_linux_buffer_params_v1::Flags::empty(),
            &self.qh,
            (),
        );
        params.destroy();
        Ok(CapBuf {
            modifier: bo.modifier,
            _bo: bo,
            wl,
            img,
            tex,
            w,
            h,
            fourcc,
        })
    }

    fn drop_buf(&mut self, wi: usize) {
        // only ever called with the buffer Free: neither the compositor nor our
        // GPU work uses it (GL defers deleting an image a queued job reads)
        if let Some(b) = self.wins[wi].buf.take() {
            b.wl.destroy();
            if let Some(e) = &self.egl {
                e.release(b.img, b.tex);
            }
        }
    }

    fn request(&mut self, wi: usize, now: Instant) {
        if let Err(e) = self.ensure_buf(wi) {
            self.fail(wi, &e);
            return;
        }
        let w = &mut self.wins[wi];
        let (bw, bh) = w.cap_size;
        let b = w.buf.as_ref().unwrap();
        let fr = w.session.as_ref().unwrap().create_frame(&self.qh, wi);
        fr.attach_buffer(&b.wl);
        // the buffer is ours alone, but its content is a frame old: all of it is stale
        fr.damage_buffer(0, 0, bw as i32, bh as i32);
        fr.capture();
        w.frame = Some(fr);
        w.buf_state = BufState::Capture;
        w.last_req = Some(now);
        w.retry_at = None;
        // make the window's monitor repaint, so the capture is served
        if let Some(oi) = w.out {
            self.outs[oi].kick = true;
        }
    }

    pub fn fail(&mut self, wi: usize, why: &str) {
        let w = &mut self.wins[wi];
        if let Some(f) = w.frame.take() {
            f.destroy();
        }
        if matches!(w.buf_state, BufState::Capture) {
            w.buf_state = BufState::Free;
        }
        w.fails += 1;
        w.retry_at = Some(Instant::now() + Duration::from_millis(250));
        if w.fails >= MAX_FAILS && !w.cap_dead {
            w.cap_dead = true;
            eprintln!("overview: giving up on capturing window {:#x}: {why}", w.info.addr);
        } else {
            self.log(format!("capture of {:#x} failed: {why}", self.wins[wi].info.addr));
        }
    }

    /// The tile texture size for window `wi`: its layout slot at the selected
    /// size, in its output's physical pixels.
    fn tile_size(&self, wi: usize) -> Option<(i32, i32)> {
        let w = &self.wins[wi];
        let o = &self.outs[w.out?];
        let grow = 1.0 + (HOVER_SCALE).min(2.0 * HOVER_GROW_MAX / w.slot.w.max(w.slot.h).max(1.0));
        let s = o.scale * grow;
        Some((
            (w.slot.w * s).round().max(1.0) as i32,
            (w.slot.h * s).round().max(1.0) as i32,
        ))
    }

    fn ready(&mut self, wi: usize) {
        let w = &mut self.wins[wi];
        if let Some(f) = w.frame.take() {
            f.destroy();
        }
        w.fails = 0;
        w.captures += 1;
        let Some((tw, th)) = self.tile_size(wi) else {
            self.wins[wi].buf_state = BufState::Free;
            return;
        };
        let Some(egl) = self.egl.as_ref() else { return };
        let w = &mut self.wins[wi];
        if w.tile.as_ref().is_some_and(|t| (t.w, t.h) != (tw, th)) {
            let t = w.tile.take().unwrap();
            for k in 0..TILE_BUFS {
                egl.delete_tile(t.tex[k], t.fbo[k]);
            }
        }
        if w.tile.is_none() {
            let mut tex = [0; TILE_BUFS];
            let mut fbo = [0; TILE_BUFS];
            for k in 0..TILE_BUFS {
                match egl.tile(tw, th) {
                    Ok((t, f)) => {
                        tex[k] = t;
                        fbo[k] = f;
                    }
                    Err(e) => {
                        for j in 0..k {
                            egl.delete_tile(tex[j], fbo[j]);
                        }
                        w.buf_state = BufState::Free;
                        eprintln!("overview: {e}");
                        return;
                    }
                }
            }
            w.tile = Some(Tile {
                tex,
                fbo,
                w: tw,
                h: th,
                front: 0,
                base: w.writes,
                read_by: Default::default(),
                has_content: false,
            });
        }
        let b = w.buf.as_ref().expect("ready without a buffer");
        let t = w.tile.as_mut().unwrap();
        w.writes += 1;
        let back = (t.front + 1) % TILE_BUFS;
        // an overlay frame may still be sampling this texture: make the copy
        // context's GPU queue wait for that frame first
        if let Some(f) = t.read_by[back].take() {
            if !fence_done(&f) {
                if let Err(e) = egl.gpu_wait(&f) {
                    eprintln!("overview: {e}");
                    self.exit = Some("gpu wait failed".into());
                    return;
                }
            }
        }
        egl.downscale(b.tex, b.w, b.h, t.fbo[back], tw, th, w.y_invert);
        match egl.fence(false) {
            Ok(fd) => match fd.try_clone() {
                Ok(dup) => {
                    self.flips.push((dup, wi, w.writes));
                    w.buf_state = BufState::Reading(fd);
                }
                Err(e) => {
                    eprintln!("overview: dup: {e}");
                    self.exit = Some("fence dup failed".into());
                }
            },
            Err(e) => {
                eprintln!("overview: {e}");
                self.exit = Some("fence failed".into());
            }
        }
    }

    /// Flip tiles whose downscale finished and free buffers whose read did.
    pub fn poll_fences(&mut self) {
        let mut flipped: Vec<usize> = vec![];
        let wins = &mut self.wins;
        self.flips.retain(|(fd, wi, n)| {
            if !fence_done(fd) {
                return true;
            }
            let w = &mut wins[*wi];
            if let Some(t) = w.tile.as_mut() {
                if w.writes == *n && *n > t.base {
                    t.front = (t.front + 1) % TILE_BUFS;
                    t.has_content = true;
                    flipped.push(*wi);
                }
            }
            false
        });
        for w in self.wins.iter_mut() {
            if let BufState::Reading(fd) = &w.buf_state {
                if fence_done(fd) {
                    w.buf_state = BufState::Free;
                }
            }
        }
        let now = Instant::now();
        for wi in flipped {
            self.damage_tile(wi, now);
        }
        self.reclaim();
    }

    /// Free the GPU memory of closed windows once nothing uses it any more: the
    /// capture buffer when our read of it finished, the tile textures when no
    /// downscale into them is pending and the last frame sampling them is done.
    fn reclaim(&mut self) {
        for wi in 0..self.wins.len() {
            if !self.wins[wi].gone {
                continue;
            }
            if self.wins[wi].buf.is_some() && matches!(self.wins[wi].buf_state, BufState::Free) {
                self.drop_buf(wi);
                self.log(format!("window {:#x}: capture buffer freed", self.wins[wi].info.addr));
            }
            let pending = self.flips.iter().any(|f| f.1 == wi);
            let w = &mut self.wins[wi];
            let idle = w
                .tile
                .as_ref()
                .is_some_and(|t| t.read_by.iter().flatten().all(|f| fence_done(f)));
            if idle && !pending {
                let t = w.tile.take().unwrap();
                let addr = w.info.addr;
                self.log(format!("window {addr:#x}: tile textures freed"));
                if let Some(e) = &self.egl {
                    for k in 0..TILE_BUFS {
                        e.delete_tile(t.tex[k], t.fbo[k]);
                    }
                }
            }
        }
    }

    /// The fds the main loop should wake for (GPU work finishing).
    pub fn fence_fds(&self) -> Vec<&OwnedFd> {
        let mut v: Vec<&OwnedFd> = self.flips.iter().map(|f| &f.0).collect();
        v.extend(self.wins.iter().filter_map(|w| match &w.buf_state {
            BufState::Reading(fd) => Some(fd),
            _ => None,
        }));
        v
    }

    /// Remember the frame that sampled each tile's front texture.
    pub fn mark_sampled(&mut self, oi: usize, fence: Rc<OwnedFd>) {
        for w in self.wins.iter_mut().filter(|w| w.out == Some(oi)) {
            if let Some(t) = w.tile.as_mut() {
                t.read_by[t.front] = Some(Rc::clone(&fence));
            }
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, usize> for App {
    fn event(
        s: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        e: ext_image_copy_capture_session_v1::Event,
        wi: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event as E;
        let w = &mut s.wins[*wi];
        if w.cap_fresh && !matches!(e, E::Done | E::Stopped) {
            // constraints arrive in any order; a set ends with done and a new
            // one replaces it wholesale
            w.cap_fresh = false;
            w.cap_dma.clear();
        }
        match e {
            E::BufferSize { width, height } => w.cap_size = (width, height),
            E::DmabufFormat { format, modifiers } => {
                let m = modifiers
                    .chunks_exact(8)
                    .map(|c| u64::from_ne_bytes(c.try_into().unwrap()))
                    .collect();
                w.cap_dma.push((format, m));
            }
            E::Done => {
                w.cap_fresh = true;
                w.cap_ready = true;
            }
            E::Stopped => {
                w.cap_ready = false;
                w.cap_dead = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, usize> for App {
    fn event(
        s: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        e: ext_image_copy_capture_frame_v1::Event,
        wi: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event as E;
        let wi = *wi;
        if s.wins[wi].gone {
            return;
        }
        match e {
            E::Transform { transform } => {
                s.wins[wi].y_invert = matches!(transform, WEnum::Value(wl_output::Transform::Flipped180))
            }
            E::Ready => s.ready(wi),
            E::Failed { reason } => {
                use ext_image_copy_capture_frame_v1::FailureReason as R;
                match reason {
                    // new constraints follow; capture again once they're done
                    WEnum::Value(R::BufferConstraints) => {
                        let w = &mut s.wins[wi];
                        if let Some(f) = w.frame.take() {
                            f.destroy();
                        }
                        w.buf_state = BufState::Free;
                    }
                    WEnum::Value(R::Stopped) => {
                        let w = &mut s.wins[wi];
                        if let Some(f) = w.frame.take() {
                            f.destroy();
                        }
                        w.buf_state = BufState::Free;
                        w.cap_dead = true;
                    }
                    r => s.fail(wi, &format!("{r:?}")),
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hypr;

    fn win() -> Win {
        let mut w = Win::new(hypr::Window {
            addr: 1,
            stable_id: "1".into(),
            class: "c".into(),
            title: "t".into(),
            workspace: "1".into(),
            monitor: "m".into(),
            at: (0, 0),
            size: (100, 100),
            focus_history: 0,
            hidden: false,
        });
        w.out = Some(0);
        w.cap_ready = true;
        w
    }

    #[test]
    fn ineligible_windows_never_set_a_wakeup() {
        let past = Instant::now() - Duration::from_secs(5);
        let mut w = win();
        w.last_req = Some(past);
        w.retry_at = Some(past);
        assert!(capture_at(&w, true, false, false, Instant::now()).is_some());
        // gave up after repeated failures: its old deadline must not count
        w.cap_dead = true;
        assert_eq!(capture_at(&w, true, false, false, Instant::now()), None);
        w.cap_dead = false;
        assert_eq!(capture_at(&w, false, false, false, Instant::now()), None, "no session");
        w.gone = true;
        assert_eq!(capture_at(&w, true, false, false, Instant::now()), None);
    }

    #[test]
    fn a_window_never_captured_is_due_now() {
        let now = Instant::now();
        assert_eq!(capture_at(&win(), true, false, false, now), Some(now));
    }

    #[test]
    fn selected_runs_free_and_retries_wait() {
        let now = Instant::now();
        let mut w = win();
        w.last_req = Some(now);
        assert_eq!(capture_at(&w, true, true, false, now), Some(now));
        assert_eq!(
            capture_at(&w, true, false, false, Instant::now()),
            Some(now + IDLE_CAPTURE)
        );
        w.retry_at = Some(now + Duration::from_secs(1));
        assert_eq!(
            capture_at(&w, true, true, false, now),
            Some(now + Duration::from_secs(1))
        );
    }
}
