//! fedora-hypr-overview: every window on every workspace, live, Mission-Control
//! style. One overlay per monitor shows that monitor's workspaces as labelled
//! panels holding live previews of their windows; picking one focuses it
//! (switching to its workspace).
//!
//! `--workspace` shows only the focused monitor's current workspace (and a
//! special workspace open over it), on that monitor alone.
//!
//! Running it again while it is open closes it (the gesture and the key toggle
//! it). Always closable: Esc, a click outside the tiles, the toggle, the layer
//! surface's `closed`, an idle timeout and a watchdog that ends a stuck main
//! loop: it takes the keyboard exclusively.
//!
//! Background and measurements: docs/overview-capture-prototype.md.

mod anim;
mod app;
mod capture;
mod egl;
mod gbm;
mod hypr;
mod layout;
mod render;
mod scene;
mod text;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_compositor::WlCompositor, wl_output::WlOutput, wl_seat::WlSeat};
use wayland_client::{Connection, Proxy};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};

use app::{App, Out, Phase, Win};

const USAGE: &str = "usage: fedora-hypr-overview [--workspace] [--close] [--timeout SECS] [--idle SECS] [-v]
       fedora-hypr-overview [--workspace] --dump-layout DIR

Shows every window on every workspace with live previews; picking one focuses
it. If it is already open, it closes instead (--close: only ever close).
--workspace: only the windows on the current workspace (the focused monitor's,
with a special workspace open over it); with none there it exits at once.

  click, Enter, Space     focus the window
  arrows, h/j/k/l, Tab    move the selection
  middle click, q, Del    close the window
  Esc, click outside      close the overview

--timeout SECS  exit after SECS whatever happens (for testing)
--idle SECS     close after SECS without input (default 120)
--pick ADDR     pick that window once open, as a click would (for testing)
--dump-layout   print the layout for DIR/{monitors,workspaces,clients}.json
                (hyprctl -j output) as JSON and exit";

struct Opts {
    close_only: bool,
    /// --workspace: only the focused monitor's current workspace
    workspace_only: bool,
    timeout: Option<f64>,
    idle: f64,
    verbose: bool,
    /// --pick: pick this window once open, as a click would (for testing)
    pick: Option<u64>,
}

fn die(msg: &str) -> ! {
    eprintln!("fedora-hypr-overview: {msg}");
    std::process::exit(2)
}

fn parse_args() -> Opts {
    let mut o = Opts {
        close_only: false,
        workspace_only: false,
        timeout: None,
        idle: 120.0,
        verbose: false,
        pick: None,
    };
    let mut args = std::env::args().skip(1);
    let mut dump: Option<String> = None;
    let num = |v: Option<String>, what: &str| -> f64 {
        v.and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n > 0.0)
            .unwrap_or_else(|| die(&format!("{what} needs a positive number")))
    };
    while let Some(a) = args.next() {
        match a.as_str() {
            "--close" => o.close_only = true,
            "--workspace" => o.workspace_only = true,
            "--timeout" => o.timeout = Some(num(args.next(), "--timeout")),
            "--idle" => o.idle = num(args.next(), "--idle"),
            "-v" | "--verbose" => o.verbose = true,
            "--pick" => {
                o.pick = Some(
                    args.next()
                        .and_then(|a| hypr::parse_addr(&a))
                        .unwrap_or_else(|| die("--pick needs a window address")),
                )
            }
            "--dump-layout" => dump = Some(args.next().unwrap_or_else(|| die("--dump-layout needs a directory"))),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0)
            }
            _ => die(&format!("unknown argument {a}\n{USAGE}")),
        }
    }
    if let Some(dir) = dump {
        dump_layout(dir, o.workspace_only)
    }
    o
}

fn dump_layout(dir: String, workspace_only: bool) -> ! {
    let dir = PathBuf::from(dir);
    let read = |f: &str| -> serde_json::Value {
        let p = dir.join(f);
        let s = std::fs::read_to_string(&p).unwrap_or_else(|e| die(&format!("{}: {e}", p.display())));
        serde_json::from_str(&s).unwrap_or_else(|e| die(&format!("{}: {e}", p.display())))
    };
    let mut st = hypr::State::parse(&read("monitors.json"), &read("workspaces.json"), &read("clients.json"));
    if workspace_only {
        st.retain_current_workspace();
    }
    let font = text::Font::load();
    let measure = |s: &str| match &font {
        Some(f) => f.measure(s, app::LABEL_PX) as f64,
        None => s.chars().count() as f64 * 9.0,
    };
    let sc = scene::build(&st, &|_| None, &measure, &Default::default());
    println!("{}", serde_json::to_string_pretty(&scene::to_json(&st, &sc)).unwrap());
    std::process::exit(0)
}

fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    // one overview per Hyprland instance
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    let sig: String = sig
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(64)
        .collect();
    dir.join(format!("fedora-hypr-overview-{sig}.sock"))
}

/// Tell a running overview to close. True if one was running.
fn signal_running(path: &PathBuf) -> bool {
    match UnixStream::connect(path) {
        Ok(mut s) => {
            let _ = s.write_all(b"close\n");
            true
        }
        Err(_) => false,
    }
}

/// Become the running overview, or close the one that is running and exit.
///
/// An flock on `<socket>.lock`, held for the process's lifetime, decides who
/// owns the socket: only the holder ever unlinks or binds it, so two
/// invocations racing each other can't both end up with an overlay. One that
/// doesn't get the lock tells the holder to close (waiting briefly for a holder
/// that is still starting up to bind).
fn single_instance(o: &Opts) -> (UnixListener, PathBuf, std::fs::File) {
    use rustix::fs::{flock, FlockOperation};
    let path = socket_path();
    let lock_path = path.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .unwrap_or_else(|e| die(&format!("{}: {e}", lock_path.display())));
    if flock(&lock, FlockOperation::NonBlockingLockExclusive).is_err() {
        for _ in 0..20 {
            if signal_running(&path) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        std::process::exit(0);
    }
    if o.close_only {
        std::process::exit(0); // nothing is running
    }
    // left over from a crash: nobody holds the lock, so nobody listens
    let _ = std::fs::remove_file(&path);
    match UnixListener::bind(&path) {
        Ok(l) => {
            l.set_nonblocking(true).ok();
            (l, path, lock)
        }
        Err(e) => die(&format!("{}: {e}", path.display())),
    }
}

static HEARTBEAT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    t.tv_sec as u64 * 1000 + t.tv_nsec as u64 / 1_000_000
}

/// Ends the process if the main loop stops turning (a hung Wayland or driver
/// call): the overlay holds the keyboard, so it must never outlive a hang.
fn watchdog(path: PathBuf) {
    HEARTBEAT.store(now_ms(), Ordering::Relaxed);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(500));
        let last = HEARTBEAT.load(Ordering::Relaxed);
        if now_ms().saturating_sub(last) > 4000 {
            eprintln!("fedora-hypr-overview: main loop stuck for 4 s, exiting");
            let _ = std::fs::remove_file(&path);
            std::process::exit(3);
        }
    });
}

fn main() {
    let o = parse_args();
    // _lock: held until exit, see single_instance
    let (listener, sock_path, _lock) = single_instance(&o);
    watchdog(sock_path.clone());
    let started = Instant::now();
    let hard_deadline = o.timeout.map(|t| started + Duration::from_secs_f64(t));

    // the slow parts of startup run while Wayland and EGL come up
    let state_thread = std::thread::spawn(hypr::State::query);
    let font_thread = std::thread::spawn(text::Font::load);

    let conn = Connection::connect_to_env().unwrap_or_else(|e| die(&format!("wayland: {e}")));
    let (globals, mut queue) = registry_queue_init::<App>(&conn).unwrap_or_else(|e| die(&format!("registry: {e}")));
    let qh = queue.handle();
    let compositor: WlCompositor = globals.bind(&qh, 4..=6, ()).unwrap_or_else(|_| die("no wl_compositor"));
    let layer_shell = globals.bind(&qh, 1..=4, ()).unwrap_or_else(|_| die("no layer shell"));
    let viewporter = globals.bind(&qh, 1..=1, ()).unwrap_or_else(|_| die("no viewporter"));
    let seat: Option<WlSeat> = globals.bind(&qh, 1..=7, ()).ok();
    let ext_list: Option<wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1> =
        globals.bind(&qh, 1..=1, ()).ok();
    let outputs: Vec<(u32, u32)> = globals.contents().with_list(|l| {
        l.iter()
            .filter(|g| g.interface == WlOutput::interface().name)
            .map(|g| (g.name, g.version))
            .collect()
    });
    let mut app = App {
        qh: qh.clone(),
        compositor,
        layer_shell,
        viewporter,
        frac_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        cursor_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        dmabuf: globals.bind(&qh, 3..=4, ()).ok(),
        ext_src: globals.bind(&qh, 1..=1, ()).ok(),
        ext_copy: globals.bind(&qh, 1..=1, ()).ok(),
        cursor_dev: None,
        outs: vec![],
        tops: vec![],
        wins: vec![],
        st: hypr::State::default(),
        gbm: None,
        egl: None,
        font: None,
        theme: text::Theme::load(),
        text_cache: HashMap::new(),
        flips: vec![],
        sel: None,
        pointer: None,
        shift: false,
        open: anim::Tween::new(0.0),
        phase: Phase::Open,
        picked: None,
        exit: None,
        last_input: Instant::now(),
        threads: vec![],
        verbose: o.verbose,
        layout_params: Default::default(),
    };
    let registry = globals.registry();
    for (name, version) in outputs {
        if version < 4 {
            continue; // no output names before v4
        }
        let oi = app.outs.len();
        let wl: WlOutput = registry.bind(name, 4, &qh, oi);
        app.outs.push(Out {
            wl,
            name: String::new(),
            mon: None,
            surface: None,
            layer: None,
            vp: None,
            frac: None,
            size: (0, 0),
            scale: 1.0,
            configured: false,
            surf: None,
            sections: vec![],
            cb_pending: false,
            dirty: true,
            full: true,
            damage: vec![],
            kick: false,
            last_commit: None,
        });
    }
    // both only deliver events (seat capabilities, toplevels): nothing to call
    let _ = (&seat, &ext_list);
    // output names and the ext toplevels' identifiers
    queue
        .roundtrip(&mut app)
        .unwrap_or_else(|e| die(&format!("roundtrip: {e}")));
    queue
        .roundtrip(&mut app)
        .unwrap_or_else(|e| die(&format!("roundtrip: {e}")));

    app.st = match state_thread.join() {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => die(&e),
        Err(_) => die("hyprctl query panicked"),
    };
    if o.workspace_only {
        app.st.retain_current_workspace();
        // an empty workspace: nothing to pick from, so no overlay at all
        if app.st.windows.is_empty() {
            app.log("no windows on the current workspace");
            let _ = std::fs::remove_file(&sock_path);
            std::process::exit(0);
        }
    }
    app.font = font_thread.join().ok().flatten();
    if app.font.is_none() {
        eprintln!("fedora-hypr-overview: no font found (fc-match); labels are left out");
    }
    let egl = unsafe { egl::Egl::new(conn.backend().display_ptr() as egl::Ptr) };
    let egl = egl.unwrap_or_else(|e| die(&format!("EGL: {e}")));
    // capture buffers come from the GPU EGL (and so the compositor) renders with
    let (node, from) = match egl.render_node() {
        Some(n) => (n, "EGL"),
        None => ("/dev/dri/renderD128".into(), "default"),
    };
    app.log(format!("render node {node} ({from})"));
    app.gbm = gbm::Gbm::open(&node)
        .map_err(|e| eprintln!("fedora-hypr-overview: gbm on {node}: {e}; previews stay empty"))
        .ok();
    app.egl = Some(egl);

    app.sel = app
        .st
        .windows
        .iter()
        .enumerate()
        .min_by_key(|(_, w)| w.focus_history)
        .map(|(i, _)| i);
    app.wins = app.st.windows.iter().cloned().map(Win::new).collect();
    if let Some(s) = app.sel {
        app.wins[s].hover = anim::Tween::new(1.0);
    }
    let visible: Vec<(String, String, Option<String>)> = app
        .st
        .monitors
        .iter()
        .map(|m| (m.name.clone(), m.active_ws.clone(), m.special_ws.clone()))
        .collect();
    app.set_real_rects(&visible);

    // one overlay per monitor Hyprland knows
    for oi in 0..app.outs.len() {
        let Some(mi) = app.st.monitors.iter().position(|m| m.name == app.outs[oi].name) else {
            continue;
        };
        let m = &app.st.monitors[mi];
        let surface = app.compositor.create_surface(&qh, ());
        let vp = app.viewporter.get_viewport(&surface, &qh, ());
        let frac = app.frac_mgr.as_ref().map(|f| f.get_fractional_scale(&surface, &qh, oi));
        let layer = app.layer_shell.get_layer_surface(
            &surface,
            Some(&app.outs[oi].wl),
            zwlr_layer_shell_v1::Layer::Overlay,
            app::NAMESPACE.into(),
            &qh,
            oi,
        );
        use zwlr_layer_surface_v1::{Anchor, KeyboardInteractivity};
        layer.set_anchor(Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right);
        layer.set_size(0, 0);
        layer.set_exclusive_zone(-1);
        // keys go to the focused monitor's overlay; the others take focus on click
        layer.set_keyboard_interactivity(if m.focused {
            KeyboardInteractivity::Exclusive
        } else {
            KeyboardInteractivity::OnDemand
        });
        surface.commit();
        let out = &mut app.outs[oi];
        out.mon = Some(mi);
        out.scale = m.scale;
        out.size = (m.w, m.h);
        out.surface = Some(surface);
        out.vp = Some(vp);
        out.frac = frac;
        out.layer = Some(layer);
    }
    if !app.outs.iter().any(|o| o.mon.is_some()) {
        die("no output matches a Hyprland monitor");
    }
    app.relayout(false);
    app.setup_sessions();
    app.open.set(1.0, app::OPEN_SECS, Instant::now());
    app.log(format!(
        "{} windows on {} monitors, ready in {} ms",
        app.wins.len(),
        app.outs.iter().filter(|o| o.mon.is_some()).count(),
        started.elapsed().as_millis()
    ));

    let mut close_at: Option<Instant> = None;
    loop {
        HEARTBEAT.store(now_ms(), Ordering::Relaxed);
        if let Err(e) = queue.dispatch_pending(&mut app) {
            eprintln!("fedora-hypr-overview: wayland: {e}");
            break;
        }
        let now = Instant::now();
        if app.exit.is_some() || hard_deadline.is_some_and(|d| now >= d) {
            break;
        }
        // control socket: another invocation asks us to close
        while let Ok((mut s, _)) = listener.accept() {
            let mut buf = [0u8; 16];
            s.set_read_timeout(Some(Duration::from_millis(100))).ok();
            let _ = s.read(&mut buf);
            app.start_close(None);
        }
        if app.phase == Phase::Open && now.duration_since(app.last_input).as_secs_f64() > o.idle {
            app.log("idle timeout");
            app.start_close(None);
        }
        if app.phase == Phase::Closing {
            let end = *close_at.get_or_insert(now + Duration::from_secs_f64(app::CLOSE_SECS));
            if now >= end {
                break;
            }
        }
        if let Some(a) = o.pick {
            if app.phase == Phase::Open && app.open.done(now) {
                match app.wins.iter().position(|w| w.info.addr == a) {
                    Some(wi) => app.pick(wi),
                    None => die("--pick: no such window"),
                }
            }
        }
        app.poll_fences();
        app.request_due();
        app.render_all();
        if let Err(e) = queue.flush() {
            eprintln!("fedora-hypr-overview: wayland: {e}");
            break;
        }
        let Some(guard) = queue.prepare_read() else { continue };
        let now = Instant::now();
        let animating = app.animating(now) || app.phase == Phase::Closing;
        let wake = [app.next_capture_at(), app.next_commit_at(), close_at, hard_deadline]
            .into_iter()
            .flatten()
            .min()
            .map(|t| t.saturating_duration_since(now))
            .unwrap_or(Duration::from_millis(250));
        // while animating, frame callbacks (on the wayland fd) pace us
        let wait = if animating {
            wake.min(Duration::from_millis(8))
        } else {
            wake
        }
        .min(Duration::from_millis(250));
        let fd = guard.connection_fd();
        let fences = app.fence_fds();
        let mut fds = vec![
            rustix::event::PollFd::new(&fd, rustix::event::PollFlags::IN),
            rustix::event::PollFd::new(&listener, rustix::event::PollFlags::IN),
        ];
        for f in &fences {
            fds.push(rustix::event::PollFd::new(*f, rustix::event::PollFlags::IN));
        }
        let ts = rustix::event::Timespec {
            tv_sec: wait.as_secs() as i64,
            tv_nsec: wait.subsec_nanos() as i64,
        };
        let wl_ready = match rustix::event::poll(&mut fds, Some(&ts)) {
            Ok(n) if n > 0 => !fds[0].revents().is_empty(),
            _ => false,
        };
        drop(fds);
        drop(fences);
        if wl_ready {
            if let Err(e) = guard.read() {
                eprintln!("fedora-hypr-overview: wayland: {e}");
                break;
            }
        } else {
            drop(guard);
        }
    }
    if app.verbose {
        let secs = started.elapsed().as_secs_f64();
        for w in app.wins.iter() {
            eprintln!(
                "overview: {:#x} {:>14}: {} captures, {:.1}/s{}",
                w.info.addr,
                w.info.class,
                w.captures,
                w.captures as f64 / secs,
                if w.cap_dead { " (gave up)" } else { "" }
            );
        }
    }
    if let Some(why) = &app.exit {
        eprintln!("fedora-hypr-overview: {why}");
    }
    // hide at once; the focus/close dispatches may still be running
    for o in &app.outs {
        if let Some(l) = &o.layer {
            l.destroy();
        }
        if let Some(s) = &o.surface {
            s.destroy();
        }
    }
    let _ = queue.roundtrip(&mut app);
    for t in app.threads.drain(..) {
        let _ = t.join();
    }
    // Focus the picked window again now that the overlay is gone: while it held
    // the keyboard, Hyprland gives focus back on unmap to the window that had it
    // before the overlay, undoing the first focus (that one still switched the
    // workspace behind the closing animation).
    if let Some(p) = app.picked {
        if !app.wins[p].gone {
            hypr::focus_window(app.wins[p].info.addr);
        }
    }
    let _ = std::fs::remove_file(&sock_path);
    std::process::exit(if app.exit.is_some() { 1 } else { 0 })
}
