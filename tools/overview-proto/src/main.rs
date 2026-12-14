//! overview-proto: throwaway go/no-go prototype for a Mission-Control-style
//! window overview on Hyprland. Opens a full-screen layer-shell surface on the
//! OVERLAY layer, captures one or more windows (by Hyprland address) and shows
//! them live, scaled down, until Esc or a timeout.
//!
//! Each preview is a desync wl_subsurface whose buffer IS the capture buffer,
//! scaled by wp_viewporter: the compositor does the scaling, the client never
//! touches pixels (zero-copy with dmabuf).
//!
//! See docs/overview-capture-prototype.md for the findings.

mod gbm;
mod procstat;

use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, OwnedFd};
use std::process::Command;
use std::time::{Duration, Instant};

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_callback::WlCallback, wl_compositor::WlCompositor, wl_keyboard,
    wl_keyboard::WlKeyboard, wl_output, wl_registry::WlRegistry, wl_seat, wl_seat::WlSeat, wl_shm,
    wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface, wl_surface::WlSurface,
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
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, ZwlrLayerSurfaceV1},
};

#[allow(
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    non_snake_case,
    unused_imports,
    clippy::all
)]
mod hyprland_export {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols_wlr::foreign_toplevel::v1::client::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-toplevel-export-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/hyprland-toplevel-export-v1.xml");
}
use hyprland_export::{
    hyprland_toplevel_export_frame_v1::{self as hframe, HyprlandToplevelExportFrameV1},
    hyprland_toplevel_export_manager_v1::HyprlandToplevelExportManagerV1,
};

const ARGB8888: u32 = 0x3432_5241; // 'AR24'
const XRGB8888: u32 = 0x3432_5258; // 'XR24'

fn shm_to_fourcc(f: u32) -> u32 {
    match f {
        0 => ARGB8888,
        1 => XRGB8888,
        x => x,
    }
}
fn fourcc_to_shm(f: u32) -> u32 {
    match f {
        ARGB8888 => 0,
        XRGB8888 => 1,
        x => x,
    }
}

// ---------------------------------------------------------------- options

#[derive(Clone, Copy, PartialEq, Debug)]
enum Proto {
    Hypr,
    Ext,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Shm,
    Dmabuf,
}

struct Opts {
    addrs: Vec<String>,
    all: bool,
    proto: Proto,
    kind: Kind,
    linear: bool,
    timeout: f64,
    ignore_damage: bool,
    verbose: bool,
    no_display: bool,
    pace_callback: bool,
    idle: bool,
    no_capture: bool,
    modifier: Option<u64>,
    fps: Option<f64>,
}

fn usage() -> ! {
    eprintln!(
        "usage: overview-proto [ADDR...] [--all] [--proto hypr|ext] [--buf shm|dmabuf] [--linear]\n\
         \x20                     [--timeout SECS] [--ignore-damage] [--no-display] [-v]\n\
         ADDR = Hyprland window address (0x...); default = active window.\n\
         --all            capture every mapped client (all workspaces)\n\
         --ignore-damage  copy every frame even if the window did not change\n\
         --no-display     capture but do not attach to the overlay (isolates capture cost)\n\
         --pace ready     request the next frame as soon as one is ready (default)\n\
         --pace callback  request it after the previous one was presented (wl_surface.frame)\n\
         --fps N          cap captures per window to N per second\n\
         --no-capture     show the overlay but capture nothing (baseline for the overlay itself)\n\
         --mod HEX        dmabuf modifier to allocate with for hyprland_toplevel_export\n\
         \x20                (it does not advertise any; default = gbm's implicit choice)\n\
         --idle           no overlay, no capture: just measure the compositor for --timeout secs\n\
         Esc or the timeout (default 30 s) exits."
    );
    std::process::exit(2)
}

fn parse_opts() -> Opts {
    let mut o = Opts {
        addrs: vec![],
        all: false,
        proto: Proto::Hypr,
        kind: Kind::Shm,
        linear: false,
        timeout: 30.0,
        ignore_damage: false,
        verbose: false,
        no_display: false,
        pace_callback: false,
        idle: false,
        no_capture: false,
        modifier: None,
        fps: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--all" => o.all = true,
            "--proto" => {
                o.proto = match it.next().as_deref() {
                    Some("hypr") => Proto::Hypr,
                    Some("ext") => Proto::Ext,
                    _ => usage(),
                }
            }
            "--buf" => {
                o.kind = match it.next().as_deref() {
                    Some("shm") => Kind::Shm,
                    Some("dmabuf") => Kind::Dmabuf,
                    _ => usage(),
                }
            }
            "--linear" => o.linear = true,
            "--timeout" => {
                o.timeout = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "--ignore-damage" => o.ignore_damage = true,
            "--no-display" => o.no_display = true,
            "--pace" => {
                o.pace_callback = match it.next().as_deref() {
                    Some("callback") => true,
                    Some("ready") => false,
                    _ => usage(),
                }
            }
            "--idle" => o.idle = true,
            "--no-capture" => o.no_capture = true,
            "--fps" => {
                o.fps = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .filter(|f: &f64| *f > 0.0)
                        .unwrap_or_else(|| usage()),
                )
            }
            "--mod" => {
                o.modifier = it
                    .next()
                    .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
                    .or_else(|| usage())
            }
            "-v" => o.verbose = true,
            "-h" | "--help" => usage(),
            s if s.starts_with("0x") => o.addrs.push(s.to_string()),
            _ => usage(),
        }
    }
    // never leave an unkillable overlay behind
    o.timeout = o.timeout.clamp(1.0, 120.0);
    o
}

// ---------------------------------------------------------------- hyprctl

#[derive(Clone, Debug)]
struct Client {
    addr: u64,
    stable_id: String,
    class: String,
    title: String,
    workspace: i64,
    size: (i32, i32),
}

fn hyprctl_json(args: &[&str]) -> serde_json::Value {
    let out = Command::new("hyprctl")
        .args(args)
        .output()
        .expect("hyprctl");
    serde_json::from_slice(&out.stdout).unwrap_or(serde_json::Value::Null)
}

fn parse_client(v: &serde_json::Value) -> Option<Client> {
    let addr = u64::from_str_radix(v["address"].as_str()?.trim_start_matches("0x"), 16).ok()?;
    Some(Client {
        addr,
        stable_id: v["stableId"].as_str().unwrap_or("").into(),
        class: v["class"].as_str().unwrap_or("").into(),
        title: v["title"].as_str().unwrap_or("").into(),
        workspace: v["workspace"]["id"].as_i64().unwrap_or(0),
        size: (
            v["size"][0].as_i64().unwrap_or(1) as i32,
            v["size"][1].as_i64().unwrap_or(1) as i32,
        ),
    })
}

fn pick_clients(o: &Opts) -> Vec<Client> {
    let all: Vec<Client> = hyprctl_json(&["clients", "-j"])
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|v| v["mapped"].as_bool().unwrap_or(true))
                .filter_map(parse_client)
                .collect()
        })
        .unwrap_or_default();
    if o.all {
        return all;
    }
    let wanted: Vec<u64> = if o.addrs.is_empty() {
        let a = hyprctl_json(&["activewindow", "-j"]);
        parse_client(&a).map(|c| vec![c.addr]).unwrap_or_default()
    } else {
        o.addrs
            .iter()
            .filter_map(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
            .collect()
    };
    wanted
        .iter()
        .filter_map(|w| all.iter().find(|c| c.addr == *w).cloned())
        .collect()
}

// ---------------------------------------------------------------- state

struct Buf {
    /// stable id, the wl_buffer's user data: indices shift when stale buffers are removed
    id: u64,
    wl: WlBuffer,
    busy: bool,
    w: u32,
    h: u32,
    fourcc: u32,
    stride: u32,
    /// ext session constraint generation the buffer was allocated for
    gen: u32,
    /// ext: source damage since this buffer was last filled; None = all of it
    damage: Option<Vec<(i32, i32, i32, i32)>>,
    kind: Kind,
    _fd: Option<OwnedFd>,
    _bo: Option<gbm::Bo>,
}

#[derive(Default)]
struct Stats {
    frames: u64,
    fails: u64,
    sec_frames: u64,
    lat_ms: Vec<f64>, // request -> ready
    age_ms: Vec<f64>, // compositor timestamp -> ready received
    damage_px: u64,
    damage_frac_sum: f64, // sum over frames of damaged area / buffer area
}

struct Target {
    c: Client,
    surface: WlSurface,
    _sub: WlSubsurface,
    vp: WpViewport,
    dest: (i32, i32),
    bufs: Vec<Buf>,
    attached: Option<usize>,
    // hyprland_toplevel_export frame in flight
    hf: Option<HyprlandToplevelExportFrameV1>,
    shm_fmt: Option<(u32, u32, u32, u32)>,
    dma_fmt: Option<(u32, u32, u32)>,
    // ext_image_copy_capture
    ext_handle: Option<ExtForeignToplevelHandleV1>,
    session: Option<ExtImageCopyCaptureSessionV1>,
    ef: Option<ExtImageCopyCaptureFrameV1>,
    ext_size: (u32, u32),
    ext_shm: Vec<u32>,
    ext_dma: Vec<(u32, Vec<u64>)>,
    ext_ready: bool,
    ext_fresh: bool, // next constraint event starts a new set
    // common
    copy_idx: Option<usize>,
    next_buf_id: u64,
    ext_gen: u32,
    y_invert: bool,
    t_req: Instant,
    pts: Option<(u64, u32)>,
    retry_at: Option<Instant>,
    last_req: Option<Instant>,
    cb_pending: bool,
    st: Stats,
    logged_fmt: bool,
}

struct ExtTop {
    handle: ExtForeignToplevelHandleV1,
    title: String,
    app_id: String,
    identifier: String,
}

struct App {
    o: Opts,
    compositor: WlCompositor,
    subcomp: WlSubcompositor,
    shm: WlShm,
    viewporter: WpViewporter,
    dmabuf: Option<ZwpLinuxDmabufV1>,
    hmgr: Option<HyprlandToplevelExportManagerV1>,
    ext_list: Option<ExtForeignToplevelListV1>,
    ext_src: Option<ExtForeignToplevelImageCaptureSourceManagerV1>,
    ext_copy: Option<ExtImageCopyCaptureManagerV1>,
    ext_tops: Vec<ExtTop>,
    gbm: Option<gbm::Gbm>,
    surface: WlSurface,
    layer: ZwlrLayerSurfaceV1,
    bg_vp: WpViewport,
    bg_buf: Option<(WlBuffer, OwnedFd)>,
    size: (i32, i32),
    configured: bool,
    targets: Vec<Target>,
    exit: Option<&'static str>,
}

fn mono_now() -> (u64, u32) {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    (t.tv_sec as u64, t.tv_nsec as u32)
}

fn memfd(size: usize) -> OwnedFd {
    let fd =
        rustix::fs::memfd_create("overview-proto", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
    rustix::fs::ftruncate(&fd, size as u64).expect("ftruncate");
    fd
}

impl App {
    fn layout(&mut self) {
        // grid of equal cells, each preview fitted to the window's aspect
        let n = self.targets.len().max(1);
        let cols = (n as f64).sqrt().ceil() as i32;
        let rows = (n as i32 + cols - 1) / cols;
        let (w, h) = self.size;
        let m = 40;
        let cw = (w - m) / cols;
        let ch = (h - m) / rows;
        for (i, t) in self.targets.iter_mut().enumerate() {
            let (cx, cy) = (m + (i as i32 % cols) * cw, m + (i as i32 / cols) * ch);
            let (aw, ah) = (cw - m, ch - m);
            let s = (aw as f64 / t.c.size.0 as f64).min(ah as f64 / t.c.size.1 as f64);
            let (dw, dh) = (
                ((t.c.size.0 as f64) * s) as i32,
                ((t.c.size.1 as f64) * s) as i32,
            );
            t.dest = (dw.max(1), dh.max(1));
            t._sub.set_position(cx + (aw - dw) / 2, cy + (ah - dh) / 2);
            t.vp.set_destination(t.dest.0, t.dest.1);
        }
    }

    fn draw_bg(&mut self, qh: &QueueHandle<App>) {
        if self.bg_buf.is_none() {
            let fd = memfd(4);
            File::from(fd.try_clone().unwrap())
                .write_all(&[0x0c, 0x0c, 0x0c, 0xd8])
                .unwrap(); // premultiplied BGRA
            let pool = self.shm.create_pool(fd.as_fd(), 4, qh, ());
            let b =
                pool.create_buffer(0, 1, 1, 4, wl_shm::Format::Argb8888, qh, (usize::MAX, 0u64));
            pool.destroy();
            self.bg_buf = Some((b, fd));
        }
        self.surface
            .attach(Some(&self.bg_buf.as_ref().unwrap().0), 0, 0);
        self.bg_vp.set_destination(self.size.0, self.size.1);
        self.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
    }

    /// A free buffer of the right shape for target `ti`, allocating if needed.
    #[allow(clippy::too_many_arguments)]
    fn get_buf(
        &mut self,
        ti: usize,
        kind: Kind,
        fourcc: u32,
        w: u32,
        h: u32,
        stride: u32,
        mods: &[u64],
        qh: &QueueHandle<App>,
    ) -> Option<usize> {
        let t = &mut self.targets[ti];
        let gen = t.ext_gen;
        let fits = |b: &Buf| {
            b.kind == kind
                && b.w == w
                && b.h == h
                && b.fourcc == fourcc
                && b.stride == stride
                && b.gen == gen
        };
        // drop free buffers that no longer fit (resize, new ext constraints); never the
        // attached one or one in flight. Callbacks find buffers by id, so removal is safe.
        let mut i = 0;
        while i < t.bufs.len() {
            if !t.bufs[i].busy
                && Some(i) != t.attached
                && t.copy_idx != Some(i)
                && !fits(&t.bufs[i])
            {
                t.bufs.remove(i).wl.destroy();
                if let Some(a) = t.attached.as_mut() {
                    if *a > i {
                        *a -= 1
                    }
                }
                if let Some(c) = t.copy_idx.as_mut() {
                    if *c > i {
                        *c -= 1
                    }
                }
            } else {
                i += 1
            }
        }
        if let Some(i) = (0..t.bufs.len())
            .find(|&i| !t.bufs[i].busy && Some(i) != t.attached && fits(&t.bufs[i]))
        {
            return Some(i);
        }
        if t.bufs.len() >= 4 {
            return None; // all busy: try again later
        }
        let bi = t.bufs.len();
        let id = t.next_buf_id;
        t.next_buf_id += 1;
        let buf = match kind {
            Kind::Shm => {
                let size = (stride * h) as usize;
                let fd = memfd(size);
                let pool = self.shm.create_pool(fd.as_fd(), size as i32, qh, ());
                let fmt = wl_shm::Format::try_from(fourcc_to_shm(fourcc)).ok()?;
                let wl =
                    pool.create_buffer(0, w as i32, h as i32, stride as i32, fmt, qh, (ti, id));
                pool.destroy();
                Buf {
                    id,
                    wl,
                    busy: false,
                    w,
                    h,
                    fourcc,
                    stride,
                    gen,
                    damage: None,
                    kind,
                    _fd: Some(fd),
                    _bo: None,
                }
            }
            Kind::Dmabuf => {
                let gbm = self.gbm.as_ref()?;
                let bo = match gbm.alloc(w, h, fourcc, mods, self.o.linear) {
                    Ok(b) => b,
                    Err(e) => {
                        eprintln!("[{ti}] {e}");
                        return None;
                    }
                };
                let params = self.dmabuf.as_ref()?.create_params(qh, ());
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
                    qh,
                    (ti, id),
                );
                params.destroy();
                if self.o.verbose {
                    eprintln!(
                        "[{ti}] dmabuf {w}x{h} {} modifier {:#018x} planes {}",
                        gbm::fourcc_str(fourcc),
                        bo.modifier,
                        bo.planes.len()
                    );
                }
                Buf {
                    id,
                    wl,
                    busy: false,
                    w,
                    h,
                    fourcc,
                    stride,
                    gen,
                    damage: None,
                    kind,
                    _fd: None,
                    _bo: Some(bo),
                }
            }
        };
        self.targets[ti].bufs.push(buf);
        Some(bi)
    }

    fn request(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let t = &mut self.targets[ti];
        if t.hf.is_some() || t.ef.is_some() {
            return;
        }
        if let Some(fps) = self.o.fps {
            let period = Duration::from_secs_f64(1.0 / fps);
            if let Some(last) = t.last_req {
                if last.elapsed() < period {
                    // the main loop calls request() again at retry_at
                    t.retry_at.get_or_insert(last + period);
                    return;
                }
            }
            t.last_req = Some(Instant::now());
        }
        match self.o.proto {
            Proto::Hypr => self.hypr_request(ti, qh),
            Proto::Ext => self.ext_request(ti, qh),
        }
    }

    // ---- hyprland_toplevel_export_v1

    fn hypr_request(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let Some(m) = self.hmgr.as_ref() else { return };
        let t = &mut self.targets[ti];
        if t.hf.is_some() {
            return;
        }
        t.shm_fmt = None;
        t.dma_fmt = None;
        t.y_invert = false;
        t.st.damage_px = 0;
        t.t_req = Instant::now();
        // the handle is the low 32 bits of the address shown by `hyprctl clients`
        t.hf = Some(m.capture_toplevel(0, t.c.addr as u32, qh, ti));
    }

    fn hypr_buffer_done(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let kind = self.o.kind;
        let (shm, dma) = (self.targets[ti].shm_fmt, self.targets[ti].dma_fmt);
        let pick = match (kind, shm, dma) {
            (Kind::Dmabuf, _, Some((f, w, h))) => Some((Kind::Dmabuf, f, w, h, 0)),
            (_, Some((f, w, h, s)), _) => Some((Kind::Shm, shm_to_fourcc(f), w, h, s)),
            _ => None,
        };
        if !self.targets[ti].logged_fmt {
            self.targets[ti].logged_fmt = true;
            eprintln!(
                "[{ti}] offered: shm={:?} dmabuf={:?} -> using {:?}",
                shm.map(|(f, w, h, s)| (gbm::fourcc_str(shm_to_fourcc(f)), w, h, s)),
                dma.map(|(f, w, h)| (gbm::fourcc_str(f), w, h)),
                pick.map(|p| p.0)
            );
        }
        let Some((k, f, w, h, s)) = pick else {
            self.fail(ti, "no usable buffer type");
            return;
        };
        let mods: Vec<u64> = self.o.modifier.into_iter().collect();
        let Some(bi) = self.get_buf(ti, k, f, w, h, s, &mods, qh) else {
            self.fail(ti, "no free buffer");
            return;
        };
        let ign = self.o.ignore_damage || self.targets[ti].st.frames == 0;
        let t = &mut self.targets[ti];
        t.bufs[bi].busy = true;
        t.copy_idx = Some(bi);
        t.hf.as_ref().unwrap().copy(&t.bufs[bi].wl, ign as i32);
    }

    // ---- ext_image_copy_capture_v1

    fn ext_setup(&mut self, qh: &QueueHandle<App>) {
        let (Some(src), Some(copy)) = (self.ext_src.clone(), self.ext_copy.clone()) else {
            eprintln!("ext capture globals missing");
            self.exit = Some("ext globals missing");
            return;
        };
        let mut used = vec![false; self.ext_tops.len()];
        for ti in 0..self.targets.len() {
            let c = self.targets[ti].c.clone();
            // Hyprland's ext identifier is the client's `stableId` in hyprctl clients -j;
            // fall back to class + title for a compositor that does not match
            // never fall back when a stableId exists but matches nothing: a title match
            // could pick another window with the same title
            let by_id = !c.stable_id.is_empty();
            let Some(j) = (0..self.ext_tops.len()).find(|&j| {
                !used[j]
                    && if by_id {
                        self.ext_tops[j].identifier == c.stable_id
                    } else {
                        self.ext_tops[j].app_id == c.class && self.ext_tops[j].title == c.title
                    }
            }) else {
                eprintln!(
                    "[{ti}] no ext toplevel matches stableId={:?} class={:?} title={:?}",
                    c.stable_id, c.class, c.title
                );
                continue;
            };
            used[j] = true;
            let et = &self.ext_tops[j];
            eprintln!(
                "[{ti}] {:#x} <-> ext identifier {:?} ({})",
                c.addr,
                et.identifier,
                if by_id {
                    "by stableId"
                } else {
                    "FALLBACK by class+title"
                }
            );
            let source = src.create_source(&et.handle, qh, ());
            let s = copy.create_session(
                &source,
                ext_image_copy_capture_manager_v1::Options::empty(),
                qh,
                ti,
            );
            let t = &mut self.targets[ti];
            t.ext_handle = Some(et.handle.clone());
            t.session = Some(s);
        }
    }

    fn ext_request(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let t = &self.targets[ti];
        if t.ef.is_some() || !t.ext_ready || t.session.is_none() {
            return;
        }
        let (w, h) = t.ext_size;
        let pick = match self.o.kind {
            Kind::Dmabuf => t
                .ext_dma
                .iter()
                .find(|(f, _)| *f == XRGB8888)
                .or_else(|| t.ext_dma.iter().find(|(f, _)| *f == ARGB8888))
                .map(|(f, m)| (Kind::Dmabuf, *f, m.clone())),
            Kind::Shm => t
                .ext_shm
                .iter()
                .map(|f| shm_to_fourcc(*f))
                .find(|f| *f == XRGB8888 || *f == ARGB8888)
                .map(|f| (Kind::Shm, f, vec![])),
        };
        if !t.logged_fmt {
            eprintln!(
                "[{ti}] session: {}x{} shm={:?} dmabuf={:?} -> {:?}",
                w,
                h,
                t.ext_shm
                    .iter()
                    .map(|f| gbm::fourcc_str(shm_to_fourcc(*f)))
                    .collect::<Vec<_>>(),
                t.ext_dma
                    .iter()
                    .map(|(f, m)| (gbm::fourcc_str(*f), m.len()))
                    .collect::<Vec<_>>(),
                pick.as_ref().map(|p| p.0)
            );
            self.targets[ti].logged_fmt = true;
        }
        let Some((k, f, mods)) = pick else {
            self.fail(ti, "no usable ext format");
            return;
        };
        // implicit modifier (INVALID) means "let gbm choose"
        let mods: Vec<u64> = if self.o.linear {
            vec![0]
        } else {
            mods.into_iter()
                .filter(|m| *m != gbm::MOD_INVALID)
                .collect()
        };
        let Some(bi) = self.get_buf(ti, k, f, w, h, w * 4, &mods, qh) else {
            self.fail(ti, "no free buffer");
            return;
        };
        let t = &mut self.targets[ti];
        t.bufs[bi].busy = true;
        t.copy_idx = Some(bi);
        t.t_req = Instant::now();
        t.pts = None;
        t.st.damage_px = 0;
        let fr = t.session.as_ref().unwrap().create_frame(qh, ti);
        fr.attach_buffer(&t.bufs[bi].wl);
        // buffer damage = what changed in the source since this buffer was last filled
        // (accumulated from other frames' damage events); the compositor adds its own
        match t.bufs[bi].damage.replace(vec![]) {
            None => fr.damage_buffer(0, 0, w as i32, h as i32),
            Some(rects) => rects
                .iter()
                .for_each(|&(x, y, rw, rh)| fr.damage_buffer(x, y, rw, rh)),
        }
        fr.capture();
        t.ef = Some(fr);
    }

    // ---- common

    fn fail(&mut self, ti: usize, why: &str) {
        let t = &mut self.targets[ti];
        t.st.fails += 1;
        if t.st.fails <= 5 || self.o.verbose {
            eprintln!("[{ti}] capture failed: {why}");
        }
        if let Some(f) = t.hf.take() {
            f.destroy()
        }
        if let Some(f) = t.ef.take() {
            f.destroy()
        }
        if let Some(i) = t.copy_idx.take() {
            t.bufs[i].busy = false;
            t.bufs[i].damage = None; // contents undefined after a failed copy
        }
        t.retry_at = Some(Instant::now() + Duration::from_millis(250));
    }

    fn ready(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let no_display = self.o.no_display;
        let pace_cb = self.o.pace_callback;
        let t = &mut self.targets[ti];
        let lat = t.t_req.elapsed().as_secs_f64() * 1e3;
        if let Some((s, ns)) = t.pts {
            let (ns_, nns) = mono_now();
            let age = (ns_ as f64 - s as f64) * 1e3 + (nns as f64 - ns as f64) / 1e6;
            if age.abs() < 10_000.0 {
                t.st.age_ms.push(age)
            }
        }
        t.st.frames += 1;
        t.st.sec_frames += 1;
        if t.st.frames > 1 {
            t.st.lat_ms.push(lat); // the first copy ignores damage, keep it out of the numbers
        }
        if let Some(f) = t.hf.take() {
            f.destroy()
        }
        if let Some(f) = t.ef.take() {
            f.destroy()
        }
        let Some(bi) = t.copy_idx.take() else { return };
        let area = (t.bufs[bi].w as u64 * t.bufs[bi].h as u64).max(1);
        if t.st.frames > 1 {
            t.st.damage_frac_sum += (t.st.damage_px as f64 / area as f64).min(1.0);
        }
        if no_display {
            t.bufs[bi].busy = false;
            self.request(ti, qh);
            return;
        }
        t.surface.attach(Some(&t.bufs[bi].wl), 0, 0);
        t.surface.set_buffer_transform(if t.y_invert {
            wl_output::Transform::Flipped180
        } else {
            wl_output::Transform::Normal
        });
        t.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        if pace_cb {
            t.surface.frame(qh, ti);
            t.cb_pending = true;
        }
        t.surface.commit();
        // the buffer stays busy until the compositor releases it
        t.attached = Some(bi);
        if !pace_cb {
            self.request(ti, qh);
        }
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
delegate_noop!(App: WlSubcompositor);
delegate_noop!(App: WlShmPool);
delegate_noop!(App: WlSubsurface);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: ZwlrLayerShellV1);
delegate_noop!(App: HyprlandToplevelExportManagerV1);
delegate_noop!(App: ExtForeignToplevelImageCaptureSourceManagerV1);
delegate_noop!(App: ExtImageCopyCaptureManagerV1);
delegate_noop!(App: ExtImageCaptureSourceV1);
delegate_noop!(App: ignore WlShm);
delegate_noop!(App: ignore WlSurface);
delegate_noop!(App: ignore ZwpLinuxDmabufV1);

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
            eprintln!("dmabuf import failed");
            s.exit = Some("dmabuf import failed");
        }
    }
}

impl Dispatch<WlBuffer, (usize, u64)> for App {
    fn event(
        s: &mut Self,
        _: &WlBuffer,
        _: wayland_client::protocol::wl_buffer::Event,
        d: &(usize, u64),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let Some(t) = s.targets.get_mut(d.0) {
            if let Some(i) = t.bufs.iter().position(|b| b.id == d.1) {
                // ignore a release of the buffer a copy is writing into right now
                if t.copy_idx != Some(i) {
                    t.bufs[i].busy = false
                }
            }
        }
    }
}

impl Dispatch<WlCallback, usize> for App {
    fn event(
        s: &mut Self,
        _: &WlCallback,
        _: wayland_client::protocol::wl_callback::Event,
        ti: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        // the previous frame was presented: pace the next capture to the display
        s.targets[*ti].cb_pending = false;
        s.request(*ti, qh);
    }
}

impl Dispatch<WlSeat, ()> for App {
    fn event(
        _: &mut Self,
        seat: &WlSeat,
        e: wl_seat::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(c),
        } = e
        {
            if c.contains(wl_seat::Capability::Keyboard) {
                seat.get_keyboard(qh, ());
            }
        }
    }
}

impl Dispatch<WlKeyboard, ()> for App {
    fn event(
        s: &mut Self,
        _: &WlKeyboard,
        e: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_keyboard::Event::Key {
            key: 1,
            state: WEnum::Value(wl_keyboard::KeyState::Pressed),
            ..
        } = e
        {
            s.exit = Some("Esc");
        }
    }
}

impl Dispatch<ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        s: &mut Self,
        ls: &ZwlrLayerSurfaceV1,
        e: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match e {
            zwlr_layer_surface_v1::Event::Configure {
                serial,
                width,
                height,
            } => {
                ls.ack_configure(serial);
                s.size = (width as i32, height as i32);
                s.layout();
                s.draw_bg(qh);
                if !s.configured {
                    s.configured = true;
                    if s.o.no_capture {
                        return;
                    }
                    eprintln!("overlay configured {width}x{height} (logical)");
                    match s.o.proto {
                        Proto::Hypr => (0..s.targets.len()).for_each(|i| s.request(i, qh)),
                        Proto::Ext => s.ext_setup(qh),
                    }
                }
            }
            zwlr_layer_surface_v1::Event::Closed => s.exit = Some("layer surface closed"),
            _ => {}
        }
    }
}

impl Dispatch<HyprlandToplevelExportFrameV1, usize> for App {
    fn event(
        s: &mut Self,
        _: &HyprlandToplevelExportFrameV1,
        e: hframe::Event,
        ti: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let ti = *ti;
        match e {
            hframe::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                let f: u32 = match format {
                    WEnum::Value(v) => v as u32,
                    WEnum::Unknown(u) => u,
                };
                s.targets[ti].shm_fmt = Some((f, width, height, stride))
            }
            hframe::Event::LinuxDmabuf {
                format,
                width,
                height,
            } => s.targets[ti].dma_fmt = Some((format, width, height)),
            hframe::Event::BufferDone => s.hypr_buffer_done(ti, qh),
            hframe::Event::Damage { width, height, .. } => {
                s.targets[ti].st.damage_px += width as u64 * height as u64
            }
            hframe::Event::Flags { flags } => {
                s.targets[ti].y_invert =
                    matches!(flags, WEnum::Value(f) if f.contains(hframe::Flags::YInvert))
            }
            hframe::Event::Ready {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => {
                s.targets[ti].pts = Some((((tv_sec_hi as u64) << 32) | tv_sec_lo as u64, tv_nsec));
                s.ready(ti, qh)
            }
            hframe::Event::Failed => s.fail(ti, "failed event"),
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
            s.ext_tops.push(ExtTop {
                handle: toplevel,
                title: String::new(),
                app_id: String::new(),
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
        let Some(t) = s.ext_tops.iter_mut().find(|t| &t.handle == h) else {
            return;
        };
        match e {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => t.title = title,
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => t.app_id = app_id,
            ext_foreign_toplevel_handle_v1::Event::Identifier { identifier } => {
                t.identifier = identifier
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, usize> for App {
    fn event(
        s: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        e: ext_image_copy_capture_session_v1::Event,
        ti: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event as E;
        let ti = *ti;
        let t = &mut s.targets[ti];
        if t.ext_fresh && !matches!(e, E::Done | E::Stopped) {
            // constraints arrive in any order (Hyprland sends formats before the size);
            // a set ends with done and a new one replaces it wholesale
            t.ext_fresh = false;
            t.ext_shm.clear();
            t.ext_dma.clear();
        }
        match e {
            E::BufferSize { width, height } => {
                t.ext_size = (width, height);
            }
            E::ShmFormat { format } => t.ext_shm.push(match format {
                WEnum::Value(v) => v as u32,
                WEnum::Unknown(u) => u,
            }),
            E::DmabufFormat { format, modifiers } => {
                let m = modifiers
                    .chunks_exact(8)
                    .map(|c| u64::from_ne_bytes(c.try_into().unwrap()))
                    .collect();
                t.ext_dma.push((format, m));
            }
            E::Done => {
                t.ext_gen += 1; // buffers from older constraints are not reused
                t.ext_fresh = true;
                t.ext_ready = true;
                if t.ef.is_none() && !t.cb_pending {
                    s.ext_request(ti, qh)
                }
            }
            E::Stopped => {
                eprintln!("[{ti}] session stopped");
                t.ext_ready = false;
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
        ti: &usize,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::Event as E;
        let ti = *ti;
        match e {
            E::Transform { transform } => {
                s.targets[ti].y_invert =
                    matches!(transform, WEnum::Value(wl_output::Transform::Flipped180))
            }
            E::Damage {
                x,
                y,
                width,
                height,
            } => {
                let t = &mut s.targets[ti];
                t.st.damage_px += width as u64 * height as u64;
                // every other buffer is now stale in this region
                for (i, b) in t.bufs.iter_mut().enumerate() {
                    if t.copy_idx == Some(i) {
                        continue;
                    }
                    let full = match b.damage.as_mut() {
                        Some(v) if v.len() < 32 => {
                            v.push((x, y, width, height));
                            false
                        }
                        Some(_) => true,
                        None => false,
                    };
                    if full {
                        b.damage = None
                    }
                }
            }
            E::PresentationTime {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
            } => s.targets[ti].pts = Some((((tv_sec_hi as u64) << 32) | tv_sec_lo as u64, tv_nsec)),
            E::Ready => s.ready(ti, qh),
            E::Failed { reason } => s.fail(ti, &format!("ext failed: {reason:?}")),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------- main

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn main() {
    let o = parse_opts();
    if o.idle {
        let pid = procstat::pidof("Hyprland");
        let a = procstat::sample(pid);
        std::thread::sleep(Duration::from_secs_f64(o.timeout));
        let (_, _, cc, cg) = procstat::delta(&a, &procstat::sample(pid));
        println!(
            "idle {:.1}s: Hyprland CPU {cc:.1}%  Hyprland GPU {}",
            o.timeout,
            procstat::fmt_gpu(cg)
        );
        return;
    }
    let clients = pick_clients(&o);
    if clients.is_empty() {
        eprintln!("no matching window (hyprctl clients -j)");
        std::process::exit(1);
    }
    for c in &clients {
        eprintln!(
            "target {:#x} handle {:#010x} ws {} {} {:?} {}x{}",
            c.addr, c.addr as u32, c.workspace, c.class, c.title, c.size.0, c.size.1
        );
    }

    // independent watchdog: the main loop checks the deadline every 50 ms, but a
    // hung dispatch, roundtrip or driver call would never get there
    let hard = Duration::from_secs_f64(o.timeout + 5.0);
    std::thread::spawn(move || {
        std::thread::sleep(hard);
        eprintln!(
            "watchdog: still running {:.0}s after start, exiting",
            hard.as_secs_f64()
        );
        std::process::exit(3);
    });
    let conn = Connection::connect_to_env().expect("wayland");
    let (globals, mut queue) = registry_queue_init::<App>(&conn).expect("registry");
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 4..=6, ()).expect("wl_compositor");
    let subcomp: WlSubcompositor = globals.bind(&qh, 1..=1, ()).expect("wl_subcompositor");
    let shm: WlShm = globals.bind(&qh, 1..=1, ()).expect("wl_shm");
    let viewporter: WpViewporter = globals.bind(&qh, 1..=1, ()).expect("wp_viewporter");
    let layer_shell: ZwlrLayerShellV1 = globals.bind(&qh, 1..=4, ()).expect("layer shell");
    let seat: WlSeat = globals.bind(&qh, 1..=7, ()).expect("wl_seat");
    let dmabuf: Option<ZwpLinuxDmabufV1> = globals.bind(&qh, 3..=4, ()).ok();
    let hmgr: Option<HyprlandToplevelExportManagerV1> = globals.bind(&qh, 1..=2, ()).ok();
    let ext_src = globals.bind(&qh, 1..=1, ()).ok();
    let ext_copy = globals.bind(&qh, 1..=1, ()).ok();
    let ext_list: Option<ExtForeignToplevelListV1> = if o.proto == Proto::Ext {
        globals.bind(&qh, 1..=1, ()).ok()
    } else {
        None
    };
    let _ = seat;
    eprintln!(
        "globals: hyprland_toplevel_export={} ext_image_copy_capture={} ext_toplevel_source={} linux_dmabuf={}",
        hmgr.is_some(),
        ext_copy.is_some(),
        ext_src.is_some(),
        dmabuf.is_some()
    );
    let gbm = if o.kind == Kind::Dmabuf {
        match gbm::Gbm::open("/dev/dri/renderD128") {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("gbm: {e}");
                std::process::exit(1)
            }
        }
    } else {
        None
    };

    let surface = compositor.create_surface(&qh, ());
    let bg_vp = viewporter.get_viewport(&surface, &qh, ());
    let layer = layer_shell.get_layer_surface(
        &surface,
        None,
        zwlr_layer_shell_v1::Layer::Overlay,
        "overview-proto".into(),
        &qh,
        (),
    );
    use zwlr_layer_surface_v1::Anchor;
    layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
    layer.set_size(0, 0);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::Exclusive);

    let targets = clients
        .into_iter()
        .map(|c| {
            let s = compositor.create_surface(&qh, ());
            let sub = subcomp.get_subsurface(&s, &surface, &qh, ());
            sub.set_desync();
            let vp = viewporter.get_viewport(&s, &qh, ());
            Target {
                c,
                surface: s,
                _sub: sub,
                vp,
                dest: (1, 1),
                bufs: vec![],
                attached: None,
                hf: None,
                shm_fmt: None,
                dma_fmt: None,
                ext_handle: None,
                session: None,
                ef: None,
                ext_size: (0, 0),
                ext_shm: vec![],
                ext_dma: vec![],
                ext_ready: false,
                ext_fresh: true,
                copy_idx: None,
                next_buf_id: 0,
                ext_gen: 0,
                y_invert: false,
                t_req: Instant::now(),
                pts: None,
                retry_at: None,
                last_req: None,
                cb_pending: false,
                st: Stats::default(),
                logged_fmt: false,
            }
        })
        .collect();

    let mut app = App {
        o,
        compositor,
        subcomp,
        shm,
        viewporter,
        dmabuf,
        hmgr,
        ext_list,
        ext_src,
        ext_copy,
        ext_tops: vec![],
        gbm,
        surface,
        layer,
        bg_vp,
        bg_buf: None,
        size: (0, 0),
        configured: false,
        targets,
        exit: None,
    };
    let _ = (
        &app.compositor,
        &app.subcomp,
        &app.viewporter,
        &app.ext_list,
        &app.layer,
    );
    // ext toplevel list: collect titles/app_ids/identifiers before configuring
    if app.o.proto == Proto::Ext {
        queue.roundtrip(&mut app).unwrap();
        queue.roundtrip(&mut app).unwrap();
        if app.o.verbose {
            for t in &app.ext_tops {
                eprintln!(
                    "ext toplevel {:?} {:?} id={:?}",
                    t.app_id, t.title, t.identifier
                );
            }
        }
    }
    app.surface.commit();

    let comp_pid = procstat::pidof("Hyprland");
    let start = Instant::now();
    let deadline = start + Duration::from_secs_f64(app.o.timeout);
    let mut s0: Option<procstat::Sample> = None; // after warm-up
    let mut last_tick = Instant::now();
    let mut warm = false;
    loop {
        queue.dispatch_pending(&mut app).expect("dispatch");
        if app.exit.is_some() || Instant::now() >= deadline {
            break;
        }
        queue.flush().ok();
        if let Some(guard) = queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = [rustix::event::PollFd::new(
                &fd,
                rustix::event::PollFlags::IN,
            )];
            // wake for the earliest throttled/retried capture, at most 50 ms later
            let wait = app
                .targets
                .iter()
                .filter_map(|t| t.retry_at)
                .min()
                .map(|r| r.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_millis(50))
                .min(Duration::from_millis(50));
            let ts = rustix::event::Timespec {
                tv_sec: 0,
                tv_nsec: wait.as_nanos() as i64,
            };
            let ready = rustix::event::poll(&mut fds, Some(&ts)).unwrap_or(0);
            if ready > 0 {
                if let Err(e) = guard.read() {
                    eprintln!("wayland read: {e}");
                    break;
                }
            }
        }
        let now = Instant::now();
        for i in 0..app.targets.len() {
            if app.targets[i].retry_at.is_some_and(|r| now >= r) {
                app.targets[i].retry_at = None;
                app.request(i, &qh);
            }
        }
        if now.duration_since(last_tick) >= Duration::from_secs(1) {
            last_tick = now;
            if !warm && now.duration_since(start) >= Duration::from_secs(2) {
                warm = true;
                s0 = Some(procstat::sample(comp_pid));
                for t in app.targets.iter_mut() {
                    t.st.damage_frac_sum = 0.0;
                    t.st.lat_ms.clear();
                    t.st.age_ms.clear();
                    t.st.frames = 0;
                }
            }
            let line: Vec<String> = app
                .targets
                .iter_mut()
                .map(|t| {
                    let f = t.st.sec_frames;
                    t.st.sec_frames = 0;
                    format!("{}:{}", t.c.class.rsplit('.').next().unwrap_or(""), f)
                })
                .collect();
            if app.o.verbose || app.targets.len() <= 4 {
                eprintln!(
                    "t={:>4.1}s fps {}",
                    now.duration_since(start).as_secs_f64(),
                    line.join(" ")
                );
            } else {
                let tot: u64 = line
                    .iter()
                    .filter_map(|s| s.rsplit(':').next()?.parse::<u64>().ok())
                    .sum();
                eprintln!(
                    "t={:>4.1}s total fps {} over {} windows",
                    now.duration_since(start).as_secs_f64(),
                    tot,
                    app.targets.len()
                );
            }
        }
    }
    let s1 = procstat::sample(comp_pid);
    let (rss, hwm) = procstat::rss_kib();
    println!(
        "\n== exit: {} after {:.1}s ==",
        app.exit.unwrap_or("timeout"),
        start.elapsed().as_secs_f64()
    );
    let measured = s0
        .map(|s| s1.t.duration_since(s.t).as_secs_f64())
        .unwrap_or(0.0);
    let mut tot_frames = 0;
    for (i, t) in app.targets.iter_mut().enumerate() {
        let b = t.bufs.first();
        tot_frames += t.st.frames;
        println!(
            "[{i}] {:<22} ws {:>3}  buf {:>9} {:?}  frames {:>5} ({:>5.1} fps)  fails {:>3}  latency p50 {:>6.2} ms p95 {:>6.2} ms  age p50 {:>6.2} ms  damage {:>3.0}%",
            t.c.class,
            t.c.workspace,
            b.map(|b| format!("{}x{}", b.w, b.h)).unwrap_or("-".into()),
            b.map(|b| b.kind),
            t.st.frames,
            if measured > 0.0 { t.st.frames as f64 / measured } else { 0.0 },
            t.st.fails,
            pct(&mut t.st.lat_ms, 0.5),
            pct(&mut t.st.lat_ms, 0.95),
            pct(&mut t.st.age_ms, 0.5),
            if t.st.frames > 0 { t.st.damage_frac_sum / t.st.frames as f64 * 100.0 } else { 0.0 },
        );
    }
    if let Some(s0) = s0 {
        let (sc, sg, cc, cg) = procstat::delta(&s0, &s1);
        println!(
            "over {measured:.1}s after warm-up: {tot_frames} frames ({:.1}/s)  self CPU {sc:.1}%  self GPU {}  Hyprland CPU {cc:.1}%  Hyprland GPU {}",
            tot_frames as f64 / measured,
            procstat::fmt_gpu(sg),
            procstat::fmt_gpu(cg)
        );
    }
    println!("RSS {} KiB (peak {} KiB)", rss, hwm);
}
