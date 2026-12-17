//! Decides what the laptop is sent and when the Mac's own gestures are blocked.

use crate::frame::{Frame, Touch};

/// Mousehop already carries one- and two-finger input.
const MIN_FINGERS: usize = 3;

#[derive(Default)]
pub struct Gate {
    active: bool,
    link: bool,
    /// The laptop currently holds contacts of ours.
    sending: bool,
}

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    /// The laptop is, or is no longer, being controlled. Returns the frames to send.
    pub fn set_active(&mut self, on: bool) -> Vec<Frame> {
        if on == self.active {
            return vec![];
        }
        self.active = on;
        if !self.link {
            return vec![];
        }
        let lift = std::mem::take(&mut self.sending).then(|| Frame::Touches(vec![]));
        lift.into_iter().chain([Frame::Active(on)]).collect()
    }

    /// A new receiver knows nothing, so it is told the current state.
    pub fn set_link(&mut self, up: bool) -> Vec<Frame> {
        self.link = up;
        self.sending = false;
        if up && self.active {
            return vec![Frame::Active(true)];
        }
        vec![]
    }

    pub fn touches(&mut self, touches: Vec<Touch>) -> Option<Frame> {
        if self.blocking() && touches.len() >= MIN_FINGERS {
            self.sending = true;
            return Some(Frame::Touches(touches));
        }
        std::mem::take(&mut self.sending).then(|| Frame::Touches(vec![]))
    }

    /// Whether macOS should ignore gestures. False without a link, so a failure
    /// always leaves the Mac's gestures working.
    pub fn blocking(&self) -> bool {
        self.active && self.link
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingers(n: i32) -> Vec<Touch> {
        (0..n).map(|id| Touch { id, x: 0.5, y: 0.5 }).collect()
    }

    /// Link up, laptop being controlled.
    fn controlling() -> Gate {
        let mut gate = Gate::new();
        gate.set_link(true);
        gate.set_active(true);
        gate
    }

    #[test]
    fn two_fingers_never_sent() {
        let mut gate = controlling();
        assert_eq!(gate.touches(fingers(1)), None);
        assert_eq!(gate.touches(fingers(2)), None);
    }

    #[test]
    fn third_finger_starts() {
        let mut gate = controlling();
        gate.touches(fingers(2));
        assert_eq!(gate.touches(fingers(3)), Some(Frame::Touches(fingers(3))));
    }

    #[test]
    fn dropping_to_two_sends_one_empty() {
        let mut gate = controlling();
        gate.touches(fingers(3));
        assert_eq!(gate.touches(fingers(2)), Some(Frame::Touches(vec![])));
        assert_eq!(gate.touches(fingers(2)), None);
        assert_eq!(gate.touches(fingers(4)), Some(Frame::Touches(fingers(4))));
    }

    #[test]
    fn nothing_sent_while_on_the_mac() {
        let mut gate = controlling();
        assert_eq!(gate.set_active(false), [Frame::Active(false)]);
        assert_eq!(gate.touches(fingers(3)), None);
    }

    #[test]
    fn leaving_mid_swipe_lifts() {
        let mut gate = controlling();
        gate.touches(fingers(3));
        assert_eq!(gate.set_active(false), [Frame::Touches(vec![]), Frame::Active(false)]);
    }

    #[test]
    fn unchanged_state_sends_nothing() {
        assert_eq!(controlling().set_active(true), []);
    }

    #[test]
    fn link_up_replays_state() {
        let mut gate = Gate::new();
        assert_eq!(gate.set_active(true), []);
        assert_eq!(gate.set_link(true), [Frame::Active(true)]);
        gate.touches(fingers(3));
        // The old receiver died with its contacts: no lift owed to the new one.
        assert_eq!(gate.set_link(false), []);
        assert_eq!(gate.touches(fingers(3)), None);
        assert_eq!(gate.set_link(true), [Frame::Active(true)]);
        assert_eq!(gate.touches(fingers(2)), None);
    }

    #[test]
    fn blocks_only_when_active_and_linked() {
        for (active, link) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut gate = Gate::new();
            gate.set_active(active);
            gate.set_link(link);
            assert_eq!(gate.blocking(), active && link, "active {active}, link {link}");
        }
    }
}
