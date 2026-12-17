//! Keeps the receiver running on the laptop and feeds it frames.

use crate::frame::Frame;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

const QUEUE: usize = 64;
const PING: Duration = Duration::from_secs(1);

#[derive(Default)]
struct State {
    up: bool,
    /// Counts connections, so a writer stuck on a dead one can't take the next one's frames.
    session: u64,
    queue: VecDeque<Frame>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

pub struct Link(Arc<Shared>);

/// Connects with `key` only. A connection shared through the user's own ssh config would skip
/// the laptop's forced command, which is tied to that key.
pub fn ssh(host: &str, key: &str) -> Command {
    let mut command = Command::new("ssh");
    command.args(["-T", "-i", key]);
    for option in [
        "IdentitiesOnly=yes",
        "ControlMaster=no",
        "ControlPath=none",
        "ClearAllForwardings=yes",
        "BatchMode=yes",
        "ConnectTimeout=5",
        "ServerAliveInterval=2",
        "ServerAliveCountMax=2",
    ] {
        command.args(["-o", option]);
    }
    command.arg(host);
    command
}

impl Link {
    /// Runs `command` again whenever it exits. `on_state(true)` follows its "ready" line.
    pub fn start(
        mut command: Box<dyn FnMut() -> Command + Send>,
        mut on_state: impl FnMut(bool) + Send + 'static,
    ) -> Link {
        let shared = Arc::new(Shared::default());
        let link = Link(shared.clone());
        thread::spawn(move || {
            let mut failures = 0;
            loop {
                if connection(command(), &shared, &mut on_state) {
                    failures = 0;
                }
                thread::sleep(backoff(failures));
                failures += 1;
            }
        });
        link
    }

    /// Never waits on the network. When the queue is full, contacts are dropped but
    /// lifts and state changes are kept. False if dropped.
    pub fn send(&self, frame: Frame) -> bool {
        let mut state = self.0.state.lock().unwrap();
        let droppable = matches!(&frame, Frame::Touches(touches) if !touches.is_empty());
        if !state.up || (droppable && state.queue.len() >= QUEUE) {
            return false;
        }
        state.queue.push_back(frame);
        self.0.wake.notify_all();
        true
    }
}

fn backoff(failures: u32) -> Duration {
    Duration::from_secs((1 << failures.min(5)).min(30))
}

/// One run of the command. Returns whether it ever became ready.
fn connection(mut command: Command, shared: &Arc<Shared>, on_state: &mut impl FnMut(bool)) -> bool {
    let mut child = match command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() {
        Ok(child) => child,
        Err(e) => {
            eprintln!("cannot start the link: {e}");
            return false;
        }
    };
    let mut stdin = child.stdin.take();
    let stdout = BufReader::new(child.stdout.take().expect("piped"));
    let mut ready = false;
    for line in stdout.lines().map_while(Result::ok) {
        if line != "ready" || ready {
            continue;
        }
        ready = true;
        let session = {
            let mut state = shared.state.lock().unwrap();
            state.up = true;
            state.session += 1;
            state.queue.clear();
            state.session
        };
        let (stdin, shared) = (stdin.take().expect("taken once"), shared.clone());
        thread::spawn(move || write_frames(stdin, &shared, session));
        on_state(true);
    }
    if ready {
        shared.state.lock().unwrap().up = false;
        shared.wake.notify_all();
        on_state(false);
    }
    let _ = child.kill();
    let _ = child.wait();
    ready
}

fn write_frames(mut stdin: ChildStdin, shared: &Shared, session: u64) {
    loop {
        let frame = {
            let state = shared.state.lock().unwrap();
            let idle = |s: &mut State| s.up && s.session == session && s.queue.is_empty();
            let (mut state, _) = shared.wake.wait_timeout_while(state, PING, idle).unwrap();
            if !state.up || state.session != session {
                return;
            }
            state.queue.pop_front().unwrap_or(Frame::Ping)
        };
        if stdin.write_all(frame.encode().as_bytes()).is_err() {
            return; // the reader sees the exit and reports it
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Touch;
    use std::sync::mpsc::{channel, Receiver};
    use std::time::Instant;

    fn sh(script: &str) -> Box<dyn FnMut() -> Command + Send> {
        let script = script.to_string();
        Box::new(move || {
            let mut command = Command::new("sh");
            command.args(["-c", &script]);
            command
        })
    }

    /// Starts a link whose state changes and child stderr-free output we can watch.
    fn link(script: &str) -> (Link, Receiver<bool>) {
        let (tx, rx) = channel();
        let link = Link::start(sh(script), move |up| {
            let _ = tx.send(up);
        });
        (link, rx)
    }

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn up_on_ready_down_on_exit_then_retries() {
        let (_link, states) = link("echo ready; sleep 0.1");
        for want in [true, false, true, false] {
            assert_eq!(states.recv_timeout(WAIT), Ok(want));
        }
    }

    #[test]
    fn never_up_without_ready() {
        let (_link, states) = link("echo nope; sleep 1");
        assert!(states.recv_timeout(Duration::from_millis(700)).is_err());
    }

    #[test]
    fn stalled_child_never_blocks_and_keeps_state() {
        let out = std::env::temp_dir().join(format!("trackpad-bridge-{}", std::process::id()));
        // Ready, then reads nothing for a while: the pipe and the queue both fill up.
        let (link, states) = link(&format!("echo ready; sleep 2; cat > {}", out.display()));
        assert_eq!(states.recv_timeout(WAIT), Ok(true));
        let touches = Frame::Touches((0..10).map(|id| Touch { id, x: 0.5, y: 0.5 }).collect());
        let start = Instant::now();
        link.send(Frame::Active(true));
        let accepted = (0..10_000).filter(|_| link.send(touches.clone())).count();
        link.send(Frame::Touches(vec![]));
        link.send(Frame::Active(false));
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "blocked for {:?}",
            start.elapsed()
        );
        assert!(accepted < 10_000, "the queue must be bounded");
        std::thread::sleep(Duration::from_secs(3));
        let sent = std::fs::read_to_string(&out).unwrap();
        std::fs::remove_file(&out).unwrap();
        let lines: Vec<_> = sent.lines().filter(|l| *l != "p").collect();
        assert_eq!(lines[0], "a 1");
        assert_eq!(
            lines[lines.len() - 2..],
            ["t", "a 0"],
            "state changes must survive a full queue"
        );
    }

    #[test]
    fn pings_when_idle() {
        let out = std::env::temp_dir().join(format!("trackpad-bridge-ping-{}", std::process::id()));
        let (_link, states) = link(&format!("echo ready; cat > {}", out.display()));
        assert_eq!(states.recv_timeout(WAIT), Ok(true));
        std::thread::sleep(Duration::from_millis(2500));
        let pings = std::fs::read_to_string(&out)
            .unwrap()
            .lines()
            .filter(|l| *l == "p")
            .count();
        std::fs::remove_file(&out).unwrap();
        assert!((2..=3).contains(&pings), "{pings} pings in 2.5 s");
    }

    #[test]
    fn ssh_ignores_the_users_connection_sharing() {
        let command = ssh("me@laptop", "/key");
        let args: Vec<_> = command.get_args().map(|a| a.to_str().unwrap()).collect();
        // A shared connection would log in with the user's key and skip the forced command
        for option in [
            "ControlMaster=no",
            "ControlPath=none",
            "ClearAllForwardings=yes",
            "IdentitiesOnly=yes",
        ] {
            assert!(args.windows(2).any(|pair| pair == ["-o", option]), "{option} missing");
        }
        assert_eq!(args.last(), Some(&"me@laptop"));
    }

    #[test]
    fn backoff_doubles_to_thirty_seconds() {
        let waits: Vec<_> = (0..7).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30]);
    }
}
