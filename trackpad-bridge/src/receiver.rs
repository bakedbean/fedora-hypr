//! The laptop side: applies frames to a touchpad until the Mac goes away.

use crate::frame::Frame;
use crate::pad::{Event, Pad};
use std::io;
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The Mac pings every second, so this much silence means the link is gone even
/// though SSH may not have noticed yet.
pub const SILENCE: Duration = Duration::from_secs(3);

pub trait Sink {
    /// Writes `events` followed by a SYN_REPORT.
    fn emit(&mut self, events: &[Event]) -> io::Result<()>;
}

pub trait Control {
    /// Records whether the laptop is being controlled; called only on changes.
    fn set(&mut self, active: bool);
}

/// Returns at end of input or after `silence`, with every finger lifted.
pub fn run(
    lines: Receiver<String>,
    silence: Duration,
    sink: &mut dyn Sink,
    control: &mut dyn Control,
) -> io::Result<()> {
    let mut pad = Pad::new();
    let mut active = false;
    let result = apply(&lines, silence, &mut pad, &mut active, sink, control);
    if active {
        control.set(false);
    }
    result.and(emit(sink, &pad.lift()))
}

fn apply(
    lines: &Receiver<String>,
    silence: Duration,
    pad: &mut Pad,
    active: &mut bool,
    sink: &mut dyn Sink,
    control: &mut dyn Control,
) -> io::Result<()> {
    while let Ok(line) = lines.recv_timeout(silence) {
        match Frame::parse(&line) {
            Some(Frame::Active(on)) if on != *active => {
                *active = on;
                control.set(on);
                if !on {
                    emit(sink, &pad.lift())?;
                }
            }
            Some(Frame::Touches(touches)) if *active => emit(sink, &pad.touches(&touches))?,
            _ => {}
        }
    }
    Ok(())
}

fn emit(sink: &mut dyn Sink, events: &[Event]) -> io::Result<()> {
    if events.is_empty() {
        return Ok(());
    }
    sink.emit(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pad::{ABS_MT_TRACKING_ID, BTN_TOUCH, EV_ABS, EV_KEY};
    use std::sync::mpsc::channel;
    use std::thread;

    #[derive(Default)]
    struct Recorder(Vec<Event>);
    impl Sink for Recorder {
        fn emit(&mut self, events: &[Event]) -> io::Result<()> {
            self.0.extend(events);
            Ok(())
        }
    }
    impl Recorder {
        fn touch_changes(&self) -> Vec<i32> {
            self.0
                .iter()
                .filter(|e| (e.0, e.1) == (EV_KEY, BTN_TOUCH))
                .map(|e| e.2)
                .collect()
        }
        fn contacts_started(&self) -> usize {
            self.0
                .iter()
                .filter(|e| (e.0, e.1) == (EV_ABS, ABS_MT_TRACKING_ID) && e.2 >= 0)
                .count()
        }
    }

    #[derive(Default)]
    struct States(Vec<bool>);
    impl Control for States {
        fn set(&mut self, active: bool) {
            self.0.push(active);
        }
    }

    const SWIPE: &str = "t 1,0.3,0.5 2,0.4,0.5 3,0.5,0.5";
    const SHORT: Duration = Duration::from_millis(50);

    /// Runs the receiver over `lines`, then end of input.
    fn replay(lines: &[&str]) -> (Recorder, States) {
        let (tx, rx) = channel();
        for line in lines {
            tx.send(line.to_string()).unwrap();
        }
        drop(tx);
        let (mut sink, mut control) = (Recorder::default(), States::default());
        run(rx, SILENCE, &mut sink, &mut control).unwrap();
        (sink, control)
    }

    #[test]
    fn eof_lifts_and_clears() {
        let (sink, control) = replay(&["a 1", SWIPE]);
        assert_eq!(sink.touch_changes(), [1, 0]);
        assert_eq!(control.0, [true, false]);
    }

    #[test]
    fn silence_lifts_and_clears() {
        let (tx, rx) = channel();
        tx.send("a 1".to_string()).unwrap();
        tx.send(SWIPE.to_string()).unwrap();
        let (mut sink, mut control) = (Recorder::default(), States::default());
        run(rx, SHORT, &mut sink, &mut control).unwrap();
        assert_eq!(sink.touch_changes(), [1, 0]);
        assert_eq!(control.0, [true, false]);
        drop(tx); // held open until here: only silence could have ended the run
    }

    #[test]
    fn ping_keeps_alive() {
        let (tx, rx) = channel();
        let sender = thread::spawn(move || {
            for _ in 0..10 {
                tx.send("p".to_string()).expect("receiver gave up despite pings");
                thread::sleep(SHORT / 3);
            }
            tx.send("a 1".to_string()).expect("receiver gave up despite pings");
        });
        let mut control = States::default();
        run(rx, SHORT, &mut Recorder::default(), &mut control).unwrap();
        sender.join().unwrap();
        assert_eq!(control.0, [true, false]);
    }

    #[test]
    fn inactive_lifts_and_ignores_touches() {
        let (sink, control) = replay(&["a 1", SWIPE, "a 0", SWIPE]);
        assert_eq!(sink.touch_changes(), [1, 0]);
        assert_eq!(control.0, [true, false]);
    }

    #[test]
    fn bad_lines_ignored() {
        let (sink, _) = replay(&["a 1", SWIPE, "t 1,nan,2", "\u{0}junk", "", SWIPE]);
        assert_eq!(sink.contacts_started(), 3);
        assert_eq!(sink.touch_changes(), [1, 0]);
    }

    #[test]
    fn control_only_on_change() {
        assert_eq!(replay(&["a 1", "a 1", "a 0", "a 0"]).1 .0, [true, false]);
    }
}
