//! Runs at login on the Mac: sends the laptop trackpad gestures of three or more
//! fingers while Mousehop controls it, and hides those gestures from macOS.

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("macOS only");
    std::process::exit(1);
}

#[cfg(target_os = "macos")]
fn main() {
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::process::exit;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use trackpad_bridge::frame::Frame;
    use trackpad_bridge::gate::Gate;
    use trackpad_bridge::mac::link::{ssh, Link};
    use trackpad_bridge::mac::{power, run_loop, tap, touch, trust};
    use trackpad_bridge::sleep::SleepWatch;

    const POLL: Duration = Duration::from_millis(100);
    const HEALTH_EVERY: u32 = 20; // polls
    const PERMISSION_EVERY: u32 = 10;

    fn usage() -> ! {
        eprintln!("usage: trackpad-bridge --host USER@HOST --key PATH");
        exit(2);
    }

    fn arguments() -> (String, String) {
        let (mut host, mut key) = (None, None);
        let mut args = std::env::args().skip(1);
        while let Some(flag) = args.next() {
            let value = args.next().unwrap_or_else(|| usage());
            match flag.as_str() {
                "--host" => host = Some(value),
                "--key" => key = Some(value),
                _ => usage(),
            }
        }
        match (host, key) {
            // A leading dash would reach ssh as an option
            (Some(host), Some(key)) if !host.starts_with('-') => (host, key),
            _ => usage(),
        }
    }

    /// The gate and the link, changed together so frames leave in order.
    #[derive(Default)]
    struct Bridge {
        gate: Mutex<Gate>,
        link: OnceLock<Link>,
    }

    impl Bridge {
        fn update(&self, change: impl FnOnce(&mut Gate) -> Vec<Frame>) {
            let mut gate = self.gate.lock().unwrap();
            for frame in change(&mut gate) {
                if let Some(link) = self.link.get() {
                    link.send(frame);
                }
            }
            tap::set_blocking(gate.blocking());
        }
    }

    pub fn main() {
        if std::env::args().nth(1).as_deref() == Some(trust::CHECK) {
            exit(if trust::granted() { 0 } else { 1 });
        }
        let (host, key) = arguments();
        trust::wait_until_granted();

        let bridge = Arc::new(Bridge::default());
        {
            // Held until the link is stored, so its first report can't come too early
            let _gate = bridge.gate.lock().unwrap();
            let state = bridge.clone();
            let link = Link::start(Box::new(move || ssh(&host, &key)), move |up| {
                eprintln!("link {}", if up { "up" } else { "down" });
                state.update(|gate| gate.set_link(up));
            });
            let _ = bridge.link.set(link);
        }

        let touches = bridge.clone();
        let trackpads = touch::start(Box::new(move |t| {
            touches.update(|gate| gate.touches(t).into_iter().collect())
        }));
        eprintln!("{} trackpad(s)", trackpads.len());

        thread::spawn(move || {
            let wall = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
            let start = Instant::now();
            let mut watch = SleepWatch::new(wall(), start.elapsed());
            let mut active = false;
            for poll in 1u32.. {
                thread::sleep(POLL);
                let now = power::controlling_peer();
                if now != active {
                    active = now;
                    eprintln!("controlling the {}", if active { "laptop" } else { "Mac" });
                    bridge.update(|gate| gate.set_active(active));
                }
                // Without it the filter can freeze all input
                if poll % PERMISSION_EVERY == 0 && tap::blocking() && !trust::still_granted() {
                    eprintln!("restarting: Accessibility permission was removed");
                    exit(0);
                }
                if poll % HEALTH_EVERY == 0 {
                    // Trackpad handles go stale in both cases; launchd starts us afresh.
                    let reason = if watch.slept(wall(), start.elapsed()) {
                        "the Mac slept"
                    } else if touch::devices() != trackpads {
                        "trackpads changed"
                    } else {
                        continue;
                    };
                    eprintln!("restarting: {reason}");
                    exit(0);
                }
            }
        });

        run_loop();
    }
}
