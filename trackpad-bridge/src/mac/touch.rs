//! Raw trackpad contacts from Apple's private MultitouchSupport framework.

use super::cf::{self, Ref};
use crate::frame::Touch;
use std::collections::BTreeSet;
use std::sync::OnceLock;

/// The framework's contact record, worked out by others and checked here only by size.
#[repr(C)]
struct Contact {
    frame: i32,
    timestamp: f64,
    id: i32,
    state: i32,
    finger: i32,
    hand: i32,
    position: [f32; 2],
    velocity: [f32; 2],
    size: f32,
    _unknown1: i32,
    angle: f32,
    axes: [f32; 2],
    position_mm: [f32; 2],
    velocity_mm: [f32; 2],
    _unknown2: [i32; 2],
    density: f32,
}
const _: () = assert!(std::mem::size_of::<Contact>() == 96);

/// Making, touching and breaking contact; other states only hover.
const ON_SURFACE: std::ops::RangeInclusive<i32> = 3..=5;

type Callback = extern "C" fn(Ref, *const Contact, i32, f64, i32) -> i32;

#[link(name = "MultitouchSupport", kind = "framework")]
extern "C" {
    fn MTDeviceCreateList() -> Ref;
    fn MTDeviceGetDeviceID(device: Ref, id: *mut u64) -> i32;
    fn MTRegisterContactFrameCallback(device: Ref, callback: Callback);
    fn MTDeviceStart(device: Ref, mode: i32);
}

type Handler = Box<dyn Fn(Vec<Touch>) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

extern "C" fn on_frame(_device: Ref, contacts: *const Contact, count: i32, _time: f64, _frame: i32) -> i32 {
    let contacts = match usize::try_from(count) {
        Ok(count) if count > 0 && !contacts.is_null() => unsafe { std::slice::from_raw_parts(contacts, count) },
        _ => &[],
    };
    let touches = contacts
        .iter()
        .filter(|c| ON_SURFACE.contains(&c.state))
        .map(|c| Touch {
            id: c.id,
            x: c.position[0],
            y: c.position[1],
        })
        .collect();
    if let Some(handler) = HANDLER.get() {
        handler(touches);
    }
    0
}

/// Calls `handler` with every contact on each frame. Returns the trackpads' IDs.
/// Devices stay open for the life of the process; call once.
pub fn start(handler: Handler) -> BTreeSet<u64> {
    let _ = HANDLER.set(handler);
    each_device(|device| unsafe {
        MTRegisterContactFrameCallback(device, on_frame);
        MTDeviceStart(device, 0);
    })
}

/// The trackpads connected now.
pub fn devices() -> BTreeSet<u64> {
    let mut ids = BTreeSet::new();
    unsafe {
        let list = MTDeviceCreateList();
        if !list.is_null() {
            ids = visit(list, |_| {});
            cf::CFRelease(list);
        }
    }
    ids
}

/// Keeps the list alive, because the devices in it must outlive their callbacks.
fn each_device(action: impl Fn(Ref)) -> BTreeSet<u64> {
    let list = unsafe { MTDeviceCreateList() };
    if list.is_null() {
        return BTreeSet::new();
    }
    visit(list, action)
}

fn visit(list: Ref, action: impl Fn(Ref)) -> BTreeSet<u64> {
    let count = unsafe { cf::CFArrayGetCount(list) };
    (0..count)
        .map(|i| unsafe {
            let device = cf::CFArrayGetValueAtIndex(list, i);
            action(device);
            let mut id = 0;
            MTDeviceGetDeviceID(device, &mut id);
            id
        })
        .collect()
}
