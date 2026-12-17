//! Turns contacts into the events a Linux multitouch (protocol B) touchpad sends.

use crate::frame::{Touch, MAX_TOUCHES};

/// evdev type, code, value.
pub type Event = (u16, u16, i32);

// linux/input-event-codes.h, spelled out so this also builds and tests on macOS.
pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const ABS_X: u16 = 0x00;
pub const ABS_Y: u16 = 0x01;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_TOOL_FINGER: u16 = 0x145;
pub const BTN_TOOL_QUINTTAP: u16 = 0x148;
pub const BTN_TOUCH: u16 = 0x14a;
pub const BTN_TOOL_DOUBLETAP: u16 = 0x14d;
pub const BTN_TOOL_TRIPLETAP: u16 = 0x14e;
pub const BTN_TOOL_QUADTAP: u16 = 0x14f;

/// Magic Trackpad 2 axes: min, max, units per mm.
pub const X: (i32, i32, i32) = (-3678, 3934, 48);
pub const Y: (i32, i32, i32) = (-2478, 2587, 45);

/// The touchpad's current contacts.
#[derive(Default)]
pub struct Pad {
    slots: [Option<i32>; MAX_TOUCHES],
    next_tracking_id: i32,
    tool: Option<u16>,
}

impl Pad {
    pub fn new() -> Self {
        Self::default()
    }

    /// Events that move the touchpad from its current contacts to `touches`.
    pub fn touches(&mut self, touches: &[Touch]) -> Vec<Event> {
        let mut events = vec![];
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.is_some_and(|id| !touches.iter().any(|t| t.id == id)) {
                *slot = None;
                events.push((EV_ABS, ABS_MT_SLOT, index as i32));
                events.push((EV_ABS, ABS_MT_TRACKING_ID, -1));
            }
        }
        for touch in touches {
            let held = self.slots.iter().position(|slot| *slot == Some(touch.id));
            let Some(index) = held.or_else(|| self.slots.iter().position(Option::is_none)) else {
                break;
            };
            events.push((EV_ABS, ABS_MT_SLOT, index as i32));
            if held.is_none() {
                self.slots[index] = Some(touch.id);
                events.push((EV_ABS, ABS_MT_TRACKING_ID, self.next_tracking_id));
                self.next_tracking_id = (self.next_tracking_id + 1) & 0xffff;
            }
            events.push((EV_ABS, ABS_MT_POSITION_X, scale(touch.x, X)));
            events.push((EV_ABS, ABS_MT_POSITION_Y, scale(1.0 - touch.y, Y)));
        }
        self.switch_tool(&mut events);
        if let Some(first) = touches.first() {
            events.push((EV_ABS, ABS_X, scale(first.x, X)));
            events.push((EV_ABS, ABS_Y, scale(1.0 - first.y, Y)));
        }
        events
    }

    /// Lifts every finger; empty if none is down.
    pub fn lift(&mut self) -> Vec<Event> {
        self.touches(&[])
    }

    fn switch_tool(&mut self, events: &mut Vec<Event>) {
        let tool = match self.slots.iter().flatten().count() {
            0 => None,
            1 => Some(BTN_TOOL_FINGER),
            2 => Some(BTN_TOOL_DOUBLETAP),
            3 => Some(BTN_TOOL_TRIPLETAP),
            4 => Some(BTN_TOOL_QUADTAP),
            _ => Some(BTN_TOOL_QUINTTAP),
        };
        if tool == self.tool {
            return;
        }
        events.extend(self.tool.map(|old| (EV_KEY, old, 0)));
        events.extend(tool.map(|new| (EV_KEY, new, 1)));
        if tool.is_some() != self.tool.is_some() {
            events.push((EV_KEY, BTN_TOUCH, i32::from(tool.is_some())));
        }
        self.tool = tool;
    }
}

fn scale(position: f32, (min, max, _): (i32, i32, i32)) -> i32 {
    min + (position * (max - min) as f32).round() as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::Touch;

    fn down(ids: &[i32]) -> Vec<Touch> {
        ids.iter()
            .map(|&id| Touch {
                id,
                x: 0.1 * id as f32,
                y: 0.5,
            })
            .collect()
    }

    /// (slot, tracking id) for every ABS_MT_TRACKING_ID written.
    fn tracking(events: &[Event]) -> Vec<(i32, i32)> {
        let mut slot = -1;
        let mut out = vec![];
        for &(kind, code, value) in events {
            if (kind, code) == (EV_ABS, ABS_MT_SLOT) {
                slot = value;
            }
            if (kind, code) == (EV_ABS, ABS_MT_TRACKING_ID) {
                out.push((slot, value));
            }
        }
        out
    }

    fn keys(events: &[Event]) -> Vec<(u16, i32)> {
        events.iter().filter(|e| e.0 == EV_KEY).map(|e| (e.1, e.2)).collect()
    }

    #[test]
    fn three_fingers_down() {
        let events = Pad::new().touches(&down(&[1, 2, 3]));
        let mut ids: Vec<i32> = tracking(&events).iter().map(|t| t.1).collect();
        assert!(ids.iter().all(|&id| id >= 0));
        ids.dedup();
        assert_eq!(ids.len(), 3);
        assert_eq!(keys(&events), [(BTN_TOOL_TRIPLETAP, 1), (BTN_TOUCH, 1)]);
    }

    #[test]
    fn y_is_flipped() {
        for (y, want) in [(0.0, 2587), (1.0, -2478)] {
            let events = Pad::new().touches(&[Touch { id: 1, x: 0.0, y }]);
            assert!(events.contains(&(EV_ABS, ABS_MT_POSITION_Y, want)));
            assert!(events.contains(&(EV_ABS, ABS_Y, want)));
            assert!(events.contains(&(EV_ABS, ABS_MT_POSITION_X, -3678)));
        }
    }

    #[test]
    fn finger_swap_keeps_slots() {
        let mut pad = Pad::new();
        let slot_of_2 = tracking(&pad.touches(&down(&[1, 2, 3])))[1].0;
        let changes = tracking(&pad.touches(&down(&[1, 3, 4])));
        assert_eq!(changes.len(), 2, "1 and 3 keep their contacts: {changes:?}");
        assert_eq!(changes[0], (slot_of_2, -1));
        assert_eq!(changes[1].0, slot_of_2);
        assert!(changes[1].1 >= 0);
    }

    #[test]
    fn fourth_finger_changes_tool_only() {
        let mut pad = Pad::new();
        pad.touches(&down(&[1, 2, 3]));
        assert_eq!(
            keys(&pad.touches(&down(&[1, 2, 3, 4]))),
            [(BTN_TOOL_TRIPLETAP, 0), (BTN_TOOL_QUADTAP, 1)]
        );
    }

    #[test]
    fn lift_releases_everything_once() {
        let mut pad = Pad::new();
        pad.touches(&down(&[1, 2, 3]));
        let events = pad.lift();
        assert_eq!(tracking(&events), [(0, -1), (1, -1), (2, -1)]);
        assert_eq!(keys(&events), [(BTN_TOOL_TRIPLETAP, 0), (BTN_TOUCH, 0)]);
        assert_eq!(pad.lift(), []);
    }

    #[test]
    fn repeated_id_in_one_frame_is_one_contact() {
        let events = Pad::new().touches(&down(&[1, 1, 2]));
        assert_eq!(tracking(&events).len(), 2);
        assert_eq!(keys(&events), [(BTN_TOOL_DOUBLETAP, 1), (BTN_TOUCH, 1)]);
    }
}
