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

mod egl;
mod gbm;
mod procstat;

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::process::Command;
use std::rc::Rc;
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
    /// draw captures client-side with EGL instead of attaching them to subsurfaces
    egl: bool,
    /// EGL mode: shared capture buffers (0 = one per window)
    pool: usize,
    /// EGL mode: box-filter downscale (false = single bilinear tap)
    box_filter: bool,
    /// EGL mode: downscale in the window surface's GL context (shows the stall)
    one_context: bool,
    /// EGL mode: a buffer is reusable as soon as our read is flushed (implicit
    /// sync), not only once it finished
    reuse_flush: bool,
    /// EGL mode: report the whole surface damaged on every frame
    full_damage: bool,
    /// EGL mode, shared pool: hand out buffers only when all are free, so captures
    /// (and the tile flips after them) come in batches of --pool
    rounds: bool,
    /// EGL mode: commit a frame (1 px of damage) with every capture submitted, so the
    /// compositor repaints and serves it even when nothing else on screen changes
    kick: bool,
    /// EGL mode: commit the overlay at most this often
    commit_fps: Option<f64>,
    /// EGL mode: issue each downscale this many times (a deliberately slow GPU
    /// read, to test whether the compositor waits for it)
    read_load: u32,
    /// EGL mode: after each downscale, this many draws of GPU work that does not
    /// touch the capture buffer (control for --read-load)
    busy_load: u32,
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
         --render subsurface  attach each capture buffer to a viewported subsurface (default)\n\
         --render egl     import captures as EGL images and draw them downscaled into one\n\
         \x20                surface, one commit per frame (needs --proto ext --buf dmabuf)\n\
         --pool N         EGL mode: N shared full-size capture buffers (default 4; 0 = one per window)\n\
         --filter box|linear  EGL mode: downscale filter (default box)\n\
         --reuse fence|flush  EGL mode: a buffer goes back to the pool once our read of it\n\
         \x20                finished (default) or as soon as it is flushed, relying on\n\
         \x20                implicit sync to make the compositor wait\n\
         --full-damage    EGL mode: damage the whole overlay on every frame (plain\n\
         \x20                eglSwapBuffers) instead of only the tiles that changed\n\
         --rounds         EGL mode: capture in rounds of --pool windows, a round starting\n\
         \x20                only once the previous one is drawn (fewer compositor repaints)\n\
         --commit-fps N   EGL mode: commit the overlay at most N times per second\n\
         --kick           EGL mode: commit a frame (1 px damage) with each capture submitted,\n\
         \x20                so a capped capture does not wait for an unrelated repaint\n\
         --busy-load N    EGL mode: after each downscale, N draws of GPU work in a separate\n\
         \x20                batch that does not touch the capture buffer (control for --read-load)\n\
         --read-load N    EGL mode: draw each downscale N times (a slow GPU read; with\n\
         \x20                --reuse flush it tests whether the compositor waits for it)\n\
         --one-context    EGL mode: downscale in the window surface's GL context instead of\n\
         \x20                a separate one (it then queues behind the overlay's own frames)\n\
         \x20                (--mod also applies to --proto ext: allocate only with that modifier)\n\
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
        egl: false,
        pool: 4,
        box_filter: true,
        one_context: false,
        reuse_flush: false,
        full_damage: false,
        rounds: false,
        kick: false,
        commit_fps: None,
        read_load: 1,
        busy_load: 0,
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
            "--render" => {
                o.egl = match it.next().as_deref() {
                    Some("egl") => true,
                    Some("subsurface") => false,
                    _ => usage(),
                }
            }
            "--pool" => {
                o.pool = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "--filter" => {
                o.box_filter = match it.next().as_deref() {
                    Some("box") => true,
                    Some("linear") => false,
                    _ => usage(),
                }
            }
            "--one-context" => o.one_context = true,
            "--full-damage" => o.full_damage = true,
            "--rounds" => o.rounds = true,
            "--kick" => o.kick = true,
            "--busy-load" => {
                o.busy_load = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "--read-load" => {
                o.read_load = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .filter(|n: &u32| *n >= 1)
                    .unwrap_or_else(|| usage())
            }
            "--commit-fps" => {
                o.commit_fps = Some(
                    it.next()
                        .and_then(|s| s.parse().ok())
                        .filter(|f: &f64| *f > 0.0)
                        .unwrap_or_else(|| usage()),
                )
            }
            "--reuse" => {
                o.reuse_flush = match it.next().as_deref() {
                    Some("flush") => true,
                    Some("fence") => false,
                    _ => usage(),
                }
            }
            "-v" => o.verbose = true,
            "-h" | "--help" => usage(),
            s if s.starts_with("0x") => o.addrs.push(s.to_string()),
            _ => usage(),
        }
    }
    // never leave an unkillable overlay behind
    o.timeout = o.timeout.clamp(1.0, 120.0);
    if o.egl && (o.proto != Proto::Ext || o.kind != Kind::Dmabuf || o.no_display || o.pace_callback)
    {
        eprintln!(
            "--render egl needs --proto ext --buf dmabuf (and no --no-display / --pace callback)"
        );
        std::process::exit(2)
    }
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
    /// dmabuf size in bytes (0 for shm)
    bytes: u64,
    _fd: Option<OwnedFd>,
    _bo: Option<gbm::Bo>,
}

/// Subsurface mode: the preview's own surface, its subsurface role and viewport.
struct SubSurf {
    surface: WlSurface,
    sub: WlSubsurface,
    vp: WpViewport,
}

/// EGL mode: a capture buffer shared by windows (or owned by one, --pool 0).
/// One gbm buffer object; a wl_buffer + EGLImage "view" of it per capture size,
/// all on the same memory (same stride and planes, smaller width/height).
struct Slot {
    bo: gbm::Bo,
    w: u32,
    h: u32,
    fourcc: u32,
    owner: Option<usize>,
    views: Vec<View>,
    state: SlotState,
    /// --reuse flush: our last read of it, for checking the compositor waited
    last_read: Option<OwnedFd>,
}

struct View {
    w: u32,
    h: u32,
    wl: WlBuffer,
    img: egl::Ptr,
    tex: u32,
}

enum SlotState {
    Free,
    /// the compositor is filling view .1 for target .0
    Capture(usize, usize),
    /// our GPU is still reading it: free once this sync_file signals
    Reading(OwnedFd),
}

/// EGL mode: a window's preview, triple-buffered. Downscales go into the next
/// texture; it becomes the front (the one drawn) once the GPU finished them, so a
/// frame never shows a half-written tile, and it is written only after the frame
/// that last sampled it is done (`read_by`).
const TILE_BUFS: usize = 3;
struct Tile {
    tex: Vec<u32>,
    fbo: Vec<u32>,
    w: i32,
    h: i32,
    front: usize,
    /// the target's write count when this tile was created: flips of older writes
    /// (into a replaced tile) are ignored
    base: u64,
    /// per texture: the last overlay frame that sampled it (its window-context fence)
    read_by: Vec<Option<Rc<OwnedFd>>>,
}

#[derive(Default)]
struct GlStats {
    readies: u64,
    /// `ready` arrived while the dmabuf still had an unsignalled write fence
    write_pending: u64,
    /// ready -> our downscale finished on the GPU
    fence_ms: Vec<f64>,
    /// our read was in the dmabuf's reservation object right after the flush
    read_visible: u64,
    /// --reuse flush: ready of a capture into a slot whose previous read by us
    /// had not finished yet, i.e. the compositor wrote over it without waiting
    overwrites: u64,
    reuse_checks: u64,
    /// poll() on a dmabuf or fence reported an error: the probe result is unknown
    poll_errors: u64,
    /// a downscale had to wait (on the GPU) for a frame still sampling its texture
    tile_waits: u64,
    /// CPU time spent importing + issuing the downscale per capture
    draw_us: Vec<f64>,
    /// CPU time per overlay frame (draw + eglSwapBuffers)
    frame_us: Vec<f64>,
    imports: u64,
    import_fails: u64,
    /// a capture had to wait for a free slot
    waits: u64,
    commits: u64,
    /// physical pixels reported damaged to the compositor, summed over frames
    damaged_px: u64,
    peak_bytes: u64,
}

struct Gl {
    egl: egl::Egl,
    scale: f64,
    pool: Vec<Slot>,
    waiters: VecDeque<usize>,
    /// downscales in flight: (fence, target, tile write number, ready time)
    flips: Vec<(OwnedFd, usize, u64, Instant)>,
    dirty: bool,
    /// tiles whose content changed since the last frame (physical px); None = all
    damage: Option<Vec<(i32, i32, i32, i32)>>,
    /// egl_poll is handing out slots to waiters (a new round may start)
    in_dispatch: bool,
    last_commit: Option<Instant>,
    /// --commit-fps: a held-back frame is due then
    commit_at: Option<Instant>,
    /// --busy-load target
    scratch: Option<(u32, u32)>,
    cb_pending: bool,
    taps_logged: bool,
    st: GlStats,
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
    /// subsurface mode only
    sub: Option<SubSurf>,
    /// preview size and top-left in the overlay, logical px
    dest: (i32, i32),
    pos: (i32, i32),
    /// EGL mode: the preview texture (physical px)
    tile: Option<Tile>,
    /// EGL mode: downscales issued for this window; a tile flips only on the
    /// latest one's fence
    writes: u64,
    /// EGL mode: the pool slot being captured into, and whether we queue for one
    slot: Option<usize>,
    waiting: bool,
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
    /// libwayland's wl_display, for EGL
    wl_display: egl::Ptr,
    gl: Option<Gl>,
    /// subsurface mode: dmabuf bytes allocated now / at most
    dma_bytes: u64,
    dma_peak: u64,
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
            t.pos = (cx + (aw - dw) / 2, cy + (ah - dh) / 2);
            if let Some(ss) = &t.sub {
                ss.sub.set_position(t.pos.0, t.pos.1);
                ss.vp.set_destination(t.dest.0, t.dest.1);
            }
        }
        if let Some(g) = self.gl.as_mut() {
            g.dirty = true;
            g.damage = None;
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
        let mut freed = 0;
        while i < t.bufs.len() {
            if !t.bufs[i].busy
                && Some(i) != t.attached
                && t.copy_idx != Some(i)
                && !fits(&t.bufs[i])
            {
                let b = t.bufs.remove(i);
                b.wl.destroy();
                freed += b.bytes;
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
        self.dma_bytes -= freed;
        let t = &mut self.targets[ti];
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
                    bytes: 0,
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
                    bytes: bo.bytes(),
                    _fd: None,
                    _bo: Some(bo),
                }
            }
        };
        self.dma_bytes += buf.bytes;
        self.dma_peak = self.dma_peak.max(self.dma_bytes);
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
        if self.o.egl {
            self.egl_ext_request(ti, qh);
            return;
        }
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
        } else if let Some(m) = self.o.modifier {
            vec![m]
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
        if let Some(si) = t.slot.take() {
            if let Some(g) = self.gl.as_mut() {
                g.pool[si].state = SlotState::Free;
            }
        }
    }

    fn ready(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let no_display = self.o.no_display;
        let pace_cb = self.o.pace_callback;
        let egl = self.o.egl;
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
        if egl {
            let area = (t.ext_size.0 as u64 * t.ext_size.1 as u64).max(1);
            if t.st.frames > 1 {
                t.st.damage_frac_sum += (t.st.damage_px as f64 / area as f64).min(1.0);
            }
            self.egl_ready(ti, qh);
            return;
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
        let surface = &t.sub.as_ref().expect("subsurface mode").surface;
        surface.attach(Some(&t.bufs[bi].wl), 0, 0);
        surface.set_buffer_transform(if t.y_invert {
            wl_output::Transform::Flipped180
        } else {
            wl_output::Transform::Normal
        });
        surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        if pace_cb {
            surface.frame(qh, ti);
            t.cb_pending = true;
        }
        surface.commit();
        // the buffer stays busy until the compositor releases it
        t.attached = Some(bi);
        if !pace_cb {
            self.request(ti, qh);
        }
    }
}

// ---------------------------------------------------------------- EGL render mode

/// Non-blocking poll for `flags`: Some(true) = set, Some(false) = not (yet),
/// None = poll failed or reported an error/hangup instead.
fn poll_state(fd: &OwnedFd, flags: rustix::event::PollFlags) -> Option<bool> {
    use rustix::event::PollFlags as F;
    let mut p = [rustix::event::PollFd::new(fd, flags)];
    let zero = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    rustix::event::poll(&mut p, Some(&zero)).ok()?;
    let r = p[0].revents();
    if r.intersects(F::ERR | F::HUP | F::NVAL) {
        return None;
    }
    Some(r.contains(flags))
}

/// Set when polling a fence failed: whether the GPU work finished is unknown,
/// so nothing may be reused; the main loop exits.
static FENCE_ERROR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A sync_file has signalled (POLLIN; a failed fence also reports POLLIN). A poll
/// error or hangup proves nothing: report "not done" and stop the run.
fn fence_done(fd: &OwnedFd, errors: &mut u64) -> bool {
    match poll_state(fd, rustix::event::PollFlags::IN) {
        Some(d) => d,
        None => {
            *errors += 1;
            FENCE_ERROR.store(true, std::sync::atomic::Ordering::Relaxed);
            false
        }
    }
}

impl App {
    /// Physical pixel coordinate of a logical one on the overlay.
    fn phys(&self, v: i32) -> i32 {
        let s = self.gl.as_ref().map(|g| g.scale).unwrap_or(1.0);
        (v as f64 * s).round() as i32
    }

    /// Set up EGL on the overlay surface (first configure) or resize it.
    fn egl_configure(&mut self, qh: &QueueHandle<App>) {
        let scale = self
            .gl
            .as_ref()
            .map(|g| g.scale)
            .unwrap_or_else(monitor_scale);
        let phys = (
            (self.size.0 as f64 * scale).round() as i32,
            (self.size.1 as f64 * scale).round() as i32,
        );
        // the EGL buffer is physical size; the viewport maps it onto the logical surface
        self.bg_vp.set_destination(self.size.0, self.size.1);
        match self.gl.as_mut() {
            Some(g) => g.egl.resize(phys),
            None => {
                let e = unsafe {
                    egl::Egl::new(
                        self.wl_display,
                        self.surface.id().as_ptr() as egl::Ptr,
                        phys,
                        self.o.one_context,
                    )
                };
                let e = match e {
                    Ok(e) => e,
                    Err(e) => {
                        eprintln!("egl: {e}");
                        self.exit = Some("EGL setup failed");
                        return;
                    }
                };
                eprintln!(
                    "egl: {} window surface {}x{} (scale {scale})",
                    e.vendor, phys.0, phys.1
                );
                self.gl = Some(Gl {
                    egl: e,
                    scale,
                    pool: vec![],
                    waiters: VecDeque::new(),
                    flips: vec![],
                    damage: None,
                    in_dispatch: false,
                    last_commit: None,
                    commit_at: None,
                    scratch: None,
                    dirty: true,
                    cb_pending: false,
                    taps_logged: false,
                    st: GlStats::default(),
                });
            }
        }
        let g = self.gl.as_mut().unwrap();
        g.dirty = true;
        g.damage = None;
        self.egl_render(qh);
    }

    /// Draw every tile into the overlay and commit once, paced by wl_surface.frame.
    fn egl_render(&mut self, qh: &QueueHandle<App>) {
        let phys_pos: Vec<_> = self
            .targets
            .iter()
            .map(|t| (self.phys(t.pos.0), self.phys(t.pos.1)))
            .collect();
        let Some(g) = self.gl.as_mut() else { return };
        if g.cb_pending || !g.dirty {
            return;
        }
        if let (Some(f), Some(last)) = (self.o.commit_fps, g.last_commit) {
            let next = last + Duration::from_secs_f64(1.0 / f);
            if Instant::now() < next {
                g.commit_at = Some(next); // the main loop wakes for it
                return;
            }
        }
        g.commit_at = None;
        g.last_commit = Some(Instant::now());
        g.dirty = false;
        let t0 = Instant::now();
        g.egl.begin();
        for (i, t) in self.targets.iter().enumerate() {
            if let Some(tl) = &t.tile {
                // a tile from before a relayout is drawn at its old size until replaced
                let (x, y) = phys_pos[i];
                g.egl.draw_tile(tl.tex[tl.front], x, y, tl.w, tl.h);
            }
        }
        self.surface.frame(qh, usize::MAX);
        g.cb_pending = true;
        let damage = if self.o.full_damage {
            None
        } else {
            g.damage.replace(vec![])
        };
        if damage.is_some() {
            g.st.damaged_px += damage
                .iter()
                .flatten()
                .map(|r| (r.2 * r.3) as u64)
                .sum::<u64>();
        } else {
            g.st.damaged_px += (g.egl.size.0 * g.egl.size.1) as u64;
        }
        if !g.egl.swap(damage.as_deref()) {
            self.exit = Some("eglSwapBuffers failed");
        }
        // remember which frame sampled each front texture, so a downscale never
        // overwrites one before that frame is done with it
        match g.egl.fence(true) {
            Ok(f) => {
                let f = Rc::new(f);
                for t in self.targets.iter_mut() {
                    if let Some(tl) = t.tile.as_mut() {
                        tl.read_by[tl.front] = Some(Rc::clone(&f));
                    }
                }
            }
            Err(e) => {
                eprintln!("{e}");
                self.exit = Some("frame fence failed");
            }
        }
        g.st.frame_us.push(t0.elapsed().as_secs_f64() * 1e6);
        g.st.commits += 1;
    }

    /// Modifiers to allocate a shared buffer with for `fourcc`: the compositor's
    /// offer, restricted to what EGL can import for sampling.
    fn egl_mods(&self, fourcc: u32, offered: &[u64]) -> Vec<u64> {
        if self.o.linear {
            return vec![0];
        }
        if let Some(m) = self.o.modifier {
            return vec![m];
        }
        let ours = self.gl.as_ref().unwrap().egl.modifiers(fourcc);
        offered
            .iter()
            .copied()
            .filter(|m| *m != gbm::MOD_INVALID && ours.iter().any(|(o, _)| o == m))
            .collect()
    }

    fn egl_ext_request(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let t = &self.targets[ti];
        if t.ef.is_some() || !t.ext_ready || t.session.is_none() || t.slot.is_some() {
            return;
        }
        let (w, h) = t.ext_size;
        let Some((fourcc, offered)) = t
            .ext_dma
            .iter()
            .find(|(f, _)| *f == XRGB8888)
            .or_else(|| t.ext_dma.iter().find(|(f, _)| *f == ARGB8888))
            .cloned()
        else {
            self.fail(ti, "no usable ext dmabuf format");
            return;
        };
        if !t.logged_fmt {
            let ours = self.gl.as_ref().unwrap().egl.modifiers(fourcc);
            eprintln!(
                "[{ti}] session {w}x{h}, compositor offers {} modifiers {:x?}",
                gbm::fourcc_str(fourcc),
                offered
            );
            if ti == 0 || self.o.verbose {
                eprintln!(
                    "[{ti}] EGL imports {} with (modifier, external_only) {:x?}",
                    gbm::fourcc_str(fourcc),
                    ours
                );
            }
            self.targets[ti].logged_fmt = true;
        }
        let per_window = self.o.pool == 0;
        // largest capture size known so far: shared buffers are allocated to fit all
        let (mw, mh) = if per_window {
            (w, h)
        } else {
            self.targets
                .iter()
                .filter(|t| t.ext_ready)
                .fold((w, h), |(a, b), t| {
                    (a.max(t.ext_size.0), b.max(t.ext_size.1))
                })
        };
        let mods = self.egl_mods(fourcc, &offered);
        let g = self.gl.as_mut().unwrap();
        let free =
            |s: &Slot| matches!(s.state, SlotState::Free) && (!per_window || s.owner == Some(ti));
        // a slot fits if it can hold this capture in a format and modifier this
        // session (still) accepts and EGL imports
        let fits =
            |s: &Slot| s.fourcc == fourcc && s.w >= w && s.h >= h && mods.contains(&s.bo.modifier);
        // rounds: a round in progress (any slot busy, or a waiter queued ahead of us
        // that a free slot has not been handed to yet) means: queue for the next one
        let in_round = self.o.rounds
            && !per_window
            && !g.in_dispatch
            && (g.pool.iter().any(|s| !matches!(s.state, SlotState::Free))
                || !g.waiters.is_empty());
        let si = (0..g.pool.len())
            .find(|&i| {
                free(&g.pool[i])
                    && fits(&g.pool[i])
                    && g.pool[i].views.iter().any(|v| (v.w, v.h) == (w, h))
            })
            .or_else(|| (0..g.pool.len()).find(|&i| free(&g.pool[i]) && fits(&g.pool[i])))
            .or_else(|| (0..g.pool.len()).find(|&i| free(&g.pool[i])));
        let room = if per_window {
            !g.pool.iter().any(|s| s.owner == Some(ti))
        } else {
            g.pool.len() < self.o.pool
        };
        let si = match si {
            Some(i) if !in_round => Some(i),
            None if room && !in_round => None,
            _ => {
                if !self.targets[ti].waiting {
                    self.targets[ti].waiting = true;
                    g.waiters.push_back(ti);
                    g.st.waits += 1;
                }
                return;
            }
        };
        // (re)allocate when there is no slot yet or the free one is too small
        if si.is_none_or(|i| !fits(&g.pool[i])) {
            if mods.is_empty() {
                self.fail(ti, "no modifier both the compositor and EGL support");
                return;
            }
            let bo = match self
                .gbm
                .as_ref()
                .unwrap()
                .alloc(mw, mh, fourcc, &mods, false)
            {
                Ok(b) => b,
                Err(e) => {
                    self.fail(ti, &e);
                    return;
                }
            };
            eprintln!(
                "pool: slot {} {mw}x{mh} {} modifier {:#018x} planes {} = {:.1} MB",
                si.unwrap_or(g.pool.len()),
                gbm::fourcc_str(fourcc),
                bo.modifier,
                bo.planes.len(),
                bo.bytes() as f64 / 1e6
            );
            let slot = Slot {
                bo,
                w: mw,
                h: mh,
                fourcc,
                owner: per_window.then_some(ti),
                views: vec![],
                state: SlotState::Free,
                last_read: None,
            };
            match si {
                Some(i) => {
                    // the old slot is Free, so the compositor is not writing it. With
                    // --reuse flush our last read of it may still be running: GL defers
                    // deleting a texture/EGLImage in use, and the kernel keeps the
                    // buffer object alive while a submitted batch references it
                    let old = std::mem::replace(&mut g.pool[i], slot);
                    for v in old.views {
                        v.wl.destroy();
                        g.egl.release(v.img, v.tex);
                    }
                }
                None => g.pool.push(slot),
            }
            let total: u64 = g.pool.iter().map(|s| s.bo.bytes()).sum();
            g.st.peak_bytes = g.st.peak_bytes.max(total);
        }
        let si = si.unwrap_or(g.pool.len() - 1);
        // a view of the slot's memory at exactly the capture size
        let vi = match g.pool[si].views.iter().position(|v| (v.w, v.h) == (w, h)) {
            Some(vi) => vi,
            None => {
                let slot = &g.pool[si];
                let planes: Vec<egl::PlaneDesc> = slot
                    .bo
                    .planes
                    .iter()
                    .map(|p| egl::PlaneDesc {
                        fd: p.fd.as_raw_fd(),
                        offset: p.offset,
                        stride: p.stride,
                    })
                    .collect();
                g.st.imports += 1;
                let (img, tex) = match g.egl.import(w, h, slot.fourcc, slot.bo.modifier, &planes) {
                    Ok(x) => x,
                    Err(e) => {
                        g.st.import_fails += 1;
                        self.fail(ti, &format!("EGL import: {e}"));
                        return;
                    }
                };
                let params = self.dmabuf.as_ref().unwrap().create_params(qh, ());
                for (pi, p) in slot.bo.planes.iter().enumerate() {
                    params.add(
                        p.fd.as_fd(),
                        pi as u32,
                        p.offset,
                        p.stride,
                        (slot.bo.modifier >> 32) as u32,
                        slot.bo.modifier as u32,
                    );
                }
                // ext ignores wl_buffer.release; no target owns this buffer
                let wl = params.create_immed(
                    w as i32,
                    h as i32,
                    slot.fourcc,
                    zwp_linux_buffer_params_v1::Flags::empty(),
                    qh,
                    (usize::MAX, 0u64),
                );
                params.destroy();
                g.pool[si].views.push(View { w, h, wl, img, tex });
                g.pool[si].views.len() - 1
            }
        };
        g.pool[si].state = SlotState::Capture(ti, vi);
        let t = &mut self.targets[ti];
        t.slot = Some(si);
        t.t_req = Instant::now();
        t.pts = None;
        t.st.damage_px = 0;
        let fr = t.session.as_ref().unwrap().create_frame(qh, ti);
        fr.attach_buffer(&g.pool[si].views[vi].wl);
        // the buffer last held another window (or nothing): all of it is stale
        fr.damage_buffer(0, 0, w as i32, h as i32);
        fr.capture();
        t.ef = Some(fr);
        if self.o.kick {
            // Hyprland appears to serve a pending capture only on its monitor's next
            // repaint, and not to schedule one for it: give it one. egl_poll renders
            // it (subject to --commit-fps).
            g.dirty = true;
            if let Some(d) = g.damage.as_mut() {
                d.push((0, 0, 1, 1));
            }
        }
    }

    fn egl_ready(&mut self, ti: usize, qh: &QueueHandle<App>) {
        let Some(si) = self.targets[ti].slot.take() else {
            return;
        };
        let (x0, y0) = (
            self.phys(self.targets[ti].pos.0),
            self.phys(self.targets[ti].pos.1),
        );
        let (x1, y1) = (
            self.phys(self.targets[ti].pos.0 + self.targets[ti].dest.0),
            self.phys(self.targets[ti].pos.1 + self.targets[ti].dest.1),
        );
        let (tw, th) = ((x1 - x0).max(1), (y1 - y0).max(1));
        let box_filter = self.o.box_filter;
        let verbose = self.o.verbose;
        let early_reuse = self.o.reuse_flush;
        let read_load = self.o.read_load;
        let busy_load = self.o.busy_load;
        let g = self.gl.as_mut().unwrap();
        let t = &mut self.targets[ti];
        let SlotState::Capture(owner, vi) = g.pool[si].state else {
            return;
        };
        debug_assert_eq!(owner, ti);
        let t0 = Instant::now();
        g.st.readies += 1;
        if let Some(prev) = g.pool[si].last_read.take() {
            g.st.reuse_checks += 1;
            match poll_state(&prev, rustix::event::PollFlags::IN) {
                Some(true) => {}
                Some(false) => g.st.overwrites += 1,
                None => g.st.poll_errors += 1,
            }
        }
        // does the dmabuf still carry an unsignalled write (exclusive) fence? POLLIN
        // set = none. Implicit sync would order our read after it anyway.
        match poll_state(&g.pool[si].bo.planes[0].fd, rustix::event::PollFlags::IN) {
            Some(true) => {}
            Some(false) => g.st.write_pending += 1,
            None => g.st.poll_errors += 1,
        }
        if t.tile.as_ref().is_some_and(|tl| (tl.w, tl.h) != (tw, th)) {
            let tl = t.tile.take().unwrap();
            for i in 0..TILE_BUFS {
                g.egl.delete_tile(tl.tex[i], tl.fbo[i]);
            }
        }
        if t.tile.is_none() {
            match (0..TILE_BUFS)
                .map(|_| g.egl.tile(tw, th))
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(v) => {
                    t.tile = Some(Tile {
                        tex: v.iter().map(|x| x.0).collect(),
                        fbo: v.iter().map(|x| x.1).collect(),
                        w: tw,
                        h: th,
                        front: 0,
                        base: t.writes,
                        read_by: vec![None; TILE_BUFS],
                    })
                }
                Err(e) => {
                    eprintln!("[{ti}] {e}");
                    self.exit = Some("tile setup failed");
                    return;
                }
            }
        }
        let v = &g.pool[si].views[vi];
        let foot = (v.w as f64 / tw as f64).max(v.h as f64 / th as f64);
        let taps = if box_filter {
            (foot / 2.0).ceil().clamp(1.0, 8.0) as i32
        } else {
            1
        };
        if !g.taps_logged || (verbose && g.st.readies <= 1) {
            g.taps_logged = true;
            eprintln!(
                "[{ti}] downscale {}x{} -> {tw}x{th} ({foot:.1}x), {taps}x{taps} taps",
                v.w, v.h
            );
        }
        let tl = t.tile.as_mut().unwrap();
        t.writes += 1;
        let back = (tl.front + 1) % TILE_BUFS;
        // an overlay frame may still be sampling this texture (it was the front two
        // flips ago): make the copy context's GPU queue wait for that frame first
        if let Some(f) = tl.read_by[back].take() {
            if !fence_done(&f, &mut g.st.poll_errors) {
                g.st.tile_waits += 1;
                if let Err(e) = g.egl.gpu_wait(&f) {
                    eprintln!("{e}");
                    self.exit = Some("gpu wait failed");
                    return;
                }
            }
        }
        for _ in 0..read_load {
            g.egl
                .downscale(v.tex, v.w, v.h, tl.fbo[back], tw, th, taps, t.y_invert);
        }
        let fd = match g.egl.fence(false) {
            Ok(fd) => fd,
            Err(e) => {
                eprintln!("{e}");
                self.exit = Some("fence failed");
                return;
            }
        };
        // does the dmabuf now carry an unsignalled fence (POLLOUT unset = some fence
        // pending)? No write was pending a moment ago and the compositor is not
        // capturing into this buffer, so that fence is our read: a compositor
        // honouring implicit sync must wait for it before writing again.
        match poll_state(&g.pool[si].bo.planes[0].fd, rustix::event::PollFlags::OUT) {
            Some(true) => {}
            Some(false) => g.st.read_visible += 1,
            None => g.st.poll_errors += 1,
        }
        if busy_load > 0 {
            // as much GPU time as --read-load, but in a later batch that only samples
            // our own tile: no fence of it lands on the capture buffer
            let (stex, sfbo) = match g.scratch {
                Some(x) => x,
                None => match g.egl.tile(512, 512) {
                    Ok(x) => *g.scratch.insert(x),
                    Err(e) => {
                        eprintln!("{e}");
                        self.exit = Some("scratch setup failed");
                        return;
                    }
                },
            };
            let _ = stex;
            g.egl.busy(tl.tex[tl.front], sfbo, 512, 512, busy_load);
        }
        let flip_fd = match fd.try_clone() {
            Ok(f) => f,
            Err(e) => {
                eprintln!("dup: {e}");
                self.exit = Some("fence dup failed");
                return;
            }
        };
        g.flips.push((flip_fd, ti, t.writes, t0));
        g.pool[si].state = if early_reuse {
            // reusable right away: the next capture into it must not start writing
            // before this read finished; checked at that capture's ready
            g.pool[si].last_read = Some(fd);
            SlotState::Free
        } else {
            SlotState::Reading(fd)
        };
        g.st.draw_us.push(t0.elapsed().as_secs_f64() * 1e6);
        // the tile flips (and the overlay redraws) when the fence signals
        if early_reuse {
            self.egl_poll(qh); // hand the slot to a waiting window now
        }
        self.request(ti, qh);
    }

    /// Free slots whose GPU read finished, and hand them to queued windows.
    fn egl_poll(&mut self, qh: &QueueHandle<App>) {
        let Some(g) = self.gl.as_mut() else { return };
        let targets = &mut self.targets;
        let scale = g.scale;
        let ph = |v: i32| (v as f64 * scale).round() as i32;
        let errors = &mut g.st.poll_errors;
        let fence_ms = &mut g.st.fence_ms;
        let (dirty, damage) = (&mut g.dirty, &mut g.damage);
        g.flips.retain(|(fd, ti, n, t0)| {
            if !fence_done(fd, errors) {
                return true;
            }
            fence_ms.push(t0.elapsed().as_secs_f64() * 1e3);
            let pos = targets[*ti].pos;
            let latest = targets[*ti].writes == *n;
            if let Some(tl) = targets[*ti].tile.as_mut() {
                if latest && *n > tl.base {
                    tl.front = (tl.front + 1) % TILE_BUFS;
                    *dirty = true;
                    let (x, y) = (ph(pos.0), ph(pos.1));
                    if let Some(d) = damage.as_mut() {
                        d.push((x, y, tl.w, tl.h));
                    }
                }
            }
            false
        });
        for s in g.pool.iter_mut() {
            if let SlotState::Reading(fd) = &s.state {
                if fence_done(fd, &mut g.st.poll_errors) {
                    s.state = SlotState::Free;
                }
            }
        }
        self.egl_render(qh);
        let g = self.gl.as_mut().unwrap();
        // nothing to hand out: no free slot and no room for another. With --pool 0
        // a waiter may be a window that has no slot of its own yet, so always look.
        if self.o.pool != 0
            && g.pool.len() >= self.o.pool
            && !g.pool.iter().any(|s| matches!(s.state, SlotState::Free))
        {
            return;
        }
        if self.o.rounds && g.pool.iter().any(|s| !matches!(s.state, SlotState::Free)) {
            return; // the current round is not finished
        }
        g.in_dispatch = true;
        // each waiter once, in order; one that still finds nothing queues again
        for _ in 0..g.waiters.len() {
            let Some(ti) = self.gl.as_mut().unwrap().waiters.pop_front() else {
                break;
            };
            self.targets[ti].waiting = false;
            self.egl_ext_request(ti, qh);
            if self.targets[ti].waiting {
                self.gl.as_mut().unwrap().st.waits -= 1; // not a new wait
            }
        }
        self.gl.as_mut().unwrap().in_dispatch = false;
        // a capture just handed a slot may have asked for a kick
        self.egl_render(qh);
    }
}

/// Scale of the focused monitor (the overlay opens there).
fn monitor_scale() -> f64 {
    hyprctl_json(&["monitors", "-j"])
        .as_array()
        .and_then(|a| {
            a.iter()
                .find(|m| m["focused"].as_bool() == Some(true))
                .or(a.first())
        })
        .and_then(|m| m["scale"].as_f64())
        .unwrap_or(1.0)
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
        if *ti == usize::MAX {
            // EGL mode, the overlay's own frame: draw again if a tile changed meanwhile
            if let Some(g) = s.gl.as_mut() {
                g.cb_pending = false;
            }
            s.egl_render(qh);
            return;
        }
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
                if s.o.egl {
                    s.egl_configure(qh);
                } else {
                    s.draw_bg(qh);
                }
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

    let o_egl = o.egl;
    let targets = clients
        .into_iter()
        .map(|c| {
            // EGL mode draws everything into the overlay surface itself
            let sub = (!o_egl).then(|| {
                let s = compositor.create_surface(&qh, ());
                let sub = subcomp.get_subsurface(&s, &surface, &qh, ());
                sub.set_desync();
                let vp = viewporter.get_viewport(&s, &qh, ());
                SubSurf {
                    surface: s,
                    sub,
                    vp,
                }
            });
            Target {
                c,
                sub,
                dest: (1, 1),
                pos: (0, 0),
                tile: None,
                writes: 0,
                slot: None,
                waiting: false,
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
        wl_display: conn.backend().display_ptr() as egl::Ptr,
        gl: None,
        dma_bytes: 0,
        dma_peak: 0,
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
        if FENCE_ERROR.load(std::sync::atomic::Ordering::Relaxed) {
            app.exit = Some("fence poll error");
        }
        if app.exit.is_some() || Instant::now() >= deadline {
            break;
        }
        queue.flush().ok();
        if let Some(guard) = queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = vec![rustix::event::PollFd::new(
                &fd,
                rustix::event::PollFlags::IN,
            )];
            // EGL mode: also wake when a pool buffer's GPU read finishes
            if let Some(g) = app.gl.as_ref() {
                for s in &g.pool {
                    if let SlotState::Reading(f) = &s.state {
                        fds.push(rustix::event::PollFd::new(f, rustix::event::PollFlags::IN));
                    }
                }
                for (f, ..) in &g.flips {
                    fds.push(rustix::event::PollFd::new(f, rustix::event::PollFlags::IN));
                }
            }
            // wake for the earliest throttled/retried capture, at most 50 ms later
            let wait = app
                .targets
                .iter()
                .filter_map(|t| t.retry_at)
                .chain(app.gl.as_ref().and_then(|g| g.commit_at))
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
        app.egl_poll(&qh);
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
    if app.o.kind == Kind::Dmabuf && !app.o.egl {
        println!(
            "dmabuf memory: {:.1} MB now, {:.1} MB peak ({} buffers)",
            app.dma_bytes as f64 / 1e6,
            app.dma_peak as f64 / 1e6,
            app.targets.iter().map(|t| t.bufs.len()).sum::<usize>()
        );
    }
    if let Some(g) = app.gl.as_mut() {
        let st = &mut g.st;
        let now: u64 = g.pool.iter().map(|s| s.bo.bytes()).sum();
        println!(
            "egl: pool {} slot(s), {:.1} MB now, {:.1} MB peak; views {} imports {} fails {}; \
             commits {} ({:.1}/s, {:.0}% of the surface damaged on average); waits for a slot {}",
            g.pool.len(),
            now as f64 / 1e6,
            st.peak_bytes as f64 / 1e6,
            g.pool.iter().map(|s| s.views.len()).sum::<usize>(),
            st.imports,
            st.import_fails,
            st.commits,
            st.commits as f64 / start.elapsed().as_secs_f64(),
            st.damaged_px as f64
                / (st.commits.max(1) as f64 * (g.egl.size.0 * g.egl.size.1) as f64)
                * 100.0,
            st.waits
        );
        println!(
            "egl: write fence still pending at ready {}/{}; our read in the dmabuf's fences after flush {}/{}; \
             reused before our read finished {}/{}; poll errors {}; tile waits {}\n\
             egl: ready->downscale done p50 {:.2} ms p95 {:.2} ms; \
             import+draw CPU p50 {:.0} us p95 {:.0} us; frame CPU p50 {:.0} us p95 {:.0} us",
            st.write_pending,
            st.readies,
            st.read_visible,
            st.readies,
            st.overwrites,
            st.reuse_checks,
            st.poll_errors,
            st.tile_waits,
            pct(&mut st.fence_ms, 0.5),
            pct(&mut st.fence_ms, 0.95),
            pct(&mut st.draw_us, 0.5),
            pct(&mut st.draw_us, 0.95),
            pct(&mut st.frame_us, 0.5),
            pct(&mut st.frame_us, 0.95)
        );
    }
    println!("RSS {} KiB (peak {} KiB)", rss, hwm);
}
