//! The HYPEDORA wallpaper as a terminal screensaver: its reflection shimmers in the water and its
//! stars shoot across the sky. fh-screensaver runs it as one of its effects.
//!
//! Runs in Alacritty only: the scene is 640x400, so the cells have to shrink to a few pixels, which
//! takes `alacritty msg config` for this one window (undone on the way out).

mod rng;
mod scene;
mod term;

use rustix::termios::{tcgetattr, tcsetattr, LocalModes, OptionalActions, SpecialCodeIndex, Termios};
use scene::Scene;
use std::io::{self, Read, Write};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};
use term::Screen;

const USAGE: &str = "\
Usage: fedora-hypr-screensaver [--duration SECONDS]   play in this Alacritty window (default 45)
       fedora-hypr-screensaver --dump FILE.ppm [--at SECONDS] [--seed N]   write one frame

Any key ends it. Afterwards the window is back to its configured font; that also drops other settings
made for it with `alacritty msg config`.

Exit status: 0 when it has played, 2 when it cannot run here (not Alacritty, or its cells
could not be sized).";

/// The terminal redraws every cell each frame, whatever changed: this is what the CPU cost follows.
const FPS: f32 = 24.0;
/// Seconds to dissolve in and out.
const DISSOLVE: f32 = 1.2;

fn main() -> ExitCode {
    let (mut duration, mut dump, mut at, mut seed) = (45.0f32, None, 5.0f32, None);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut number = || {
            args.next()
                .and_then(|v| v.parse::<f32>().ok())
                .filter(|v| v.is_finite() && *v >= 0.0)
        };
        let ok = match arg.as_str() {
            "--duration" => number().map(|v| duration = v).is_some(),
            "--at" => number().map(|v| at = v).is_some(),
            "--seed" => number().map(|v| seed = Some(v as u64)).is_some(),
            "--dump" => args.next().map(|v| dump = Some(v)).is_some(),
            "-h" | "--help" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => false,
        };
        if !ok {
            eprintln!("{USAGE}");
            return ExitCode::from(64);
        }
    }
    let seed = seed.unwrap_or_else(|| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        now.as_nanos() as u64 ^ (std::process::id() as u64) << 32
    });
    let result = match dump {
        Some(file) => write_frame(&file, at, seed),
        None => play(duration, seed),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fedora-hypr-screensaver: {e}");
            ExitCode::from(2)
        }
    }
}

fn write_frame(file: &str, at: f32, seed: u64) -> io::Result<()> {
    let mut scene = Scene::new(seed);
    for f in 0..(at * FPS) as u32 {
        scene.render(f as f32 / FPS);
    }
    let mut out = format!("P6\n{} {}\n255\n", scene::W, scene::H).into_bytes();
    out.extend(scene.render(at).iter().flatten());
    std::fs::write(file, out)
}

/// Columns, rows, and the size of a cell in pixels.
type Size = (usize, usize, usize, usize);

fn size() -> io::Result<Size> {
    let s = rustix::termios::tcgetwinsize(io::stdout())?;
    let (cols, rows) = (s.ws_col as usize, s.ws_row as usize);
    if cols == 0 || rows == 0 || s.ws_xpixel == 0 || s.ws_ypixel == 0 {
        return Err(io::Error::other("the terminal does not report its size in pixels"));
    }
    Ok((cols, rows, s.ws_xpixel as usize / cols, s.ws_ypixel as usize / rows))
}

/// `alacritty msg config` for this window; the other monitors' are other windows.
fn alacritty(args: &[&str]) -> io::Result<()> {
    let window = std::env::var("ALACRITTY_WINDOW_ID").map_err(|_| io::Error::other("not in Alacritty"))?;
    let status = Command::new("alacritty")
        .args(["msg", "config", "-w", &window])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    status
        .success()
        .then_some(())
        .ok_or_else(|| io::Error::other("alacritty msg config failed"))
}

/// The size once it has stopped changing. If it is to change (`from`), wait for that to begin first.
fn settle(from: Option<Size>) -> io::Result<Size> {
    const STEP: Duration = Duration::from_millis(10);
    let mut now = size()?;
    for _ in 0..40 {
        if from != Some(now) {
            break;
        }
        std::thread::sleep(STEP);
        now = size()?;
    }
    let (mut quiet, mut waited) = (0, 0);
    while quiet < 12 && waited < 200 {
        std::thread::sleep(STEP);
        let new = size()?;
        quiet = if new == now { quiet + 1 } else { 0 };
        waited += 1;
        now = new;
    }
    Ok(now)
}

/// Make the cells exactly as wide as a scene pixel and as high as two. A cell is the font's size plus
/// `font.offset`, so take the smallest font and correct the offset by what is missing.
fn fit() -> io::Result<Size> {
    // the window may still be on its way to fullscreen
    let mut now = settle(None)?;
    for _ in 0..3 {
        let (mut x, mut y) = (0, 0);
        for _ in 0..4 {
            alacritty(&["font.size=1.0", &format!("font.offset={{x={x},y={y}}}")])?;
            now = settle(Some(now))?;
            let (cols, rows, w, h) = now;
            let want = term::scale(cols * w, rows * h);
            if (w, h) == (want, want * 2) {
                return Ok(now);
            }
            x += want as isize - w as isize;
            y += (want * 2) as isize - h as isize;
        }
        // a resize in between led the correction astray (a cell is never below 1x1): start over
    }
    Err(io::Error::other("could not size the cells"))
}

/// The keyboard, when there is one: run by hand, any key ends the scene. That includes Ctrl-C, which
/// would otherwise kill it with the window still at its tiny font. Under fh-screensaver, which reads
/// the keys itself, stdin is /dev/null.
struct Keys(Option<Termios>);

impl Keys {
    fn listen() -> Self {
        let before = tcgetattr(io::stdin()).ok();
        if let Some(before) = &before {
            let mut raw = before.clone();
            raw.local_modes -= LocalModes::ICANON | LocalModes::ECHO | LocalModes::ISIG;
            // reads return at once, with or without a key
            raw.special_codes[SpecialCodeIndex::VMIN] = 0;
            raw.special_codes[SpecialCodeIndex::VTIME] = 0;
            let _ = tcsetattr(io::stdin(), OptionalActions::Flush, &raw);
        }
        Keys(before)
    }

    fn pressed(&self) -> bool {
        self.0.is_some() && io::stdin().read(&mut [0; 64]).is_ok_and(|n| n > 0)
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        if let Some(before) = &self.0 {
            let _ = tcsetattr(io::stdin(), OptionalActions::Flush, before);
        }
    }
}

fn play(duration: f32, seed: u64) -> io::Result<()> {
    let before = size()?;
    let keys = Keys::listen();
    let mut tty = io::stdout().lock();
    tty.write_all(b"\x1b[?25l\x1b[0m\x1b[2J")?;
    tty.flush()?;
    let result = animate(&mut tty, &keys, duration, seed);
    // give the next effect the window as it was: default font, clean screen, a cursor
    let _ = tty.write_all(b"\x1b[0m\x1b[2J\x1b[H\x1b[?25h");
    let _ = tty.flush();
    let last = size()?;
    if alacritty(&["--reset"]).is_ok() && (last.2, last.3) != (before.2, before.3) {
        settle(Some(last))?;
    }
    result
}

fn animate(tty: &mut impl Write, keys: &Keys, duration: f32, seed: u64) -> io::Result<()> {
    let mut fitted = fit()?;
    let mut screen = Screen::new(fitted.0, fitted.1);
    let mut scene = Scene::new(seed);
    let mut out = String::new();
    let start = Instant::now();
    let mut next = start;
    loop {
        let t = start.elapsed().as_secs_f32();
        if t >= duration || keys.pressed() {
            return Ok(());
        }
        if size()? != fitted {
            // still going fullscreen, or the monitor changed
            fitted = fit()?;
            screen = Screen::new(fitted.0, fitted.1);
            tty.write_all(b"\x1b[0m\x1b[2J")?;
        }
        out.clear();
        let reveal = (t / DISSOLVE).min((duration - t) / DISSOLVE).clamp(0.0, 1.0);
        screen.draw(scene.render(t), reveal, &mut out);
        tty.write_all(out.as_bytes())?;
        tty.flush()?;
        // a slow terminal holds up the write: skip frames then, don't queue them
        next = (next + Duration::from_secs_f32(1.0 / FPS)).max(Instant::now());
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
}
