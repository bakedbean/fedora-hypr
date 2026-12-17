//! Hides trackpad gestures from macOS while the laptop is being controlled.

use super::cf::{self, Ref};
use std::ffi::c_void;
use std::process::exit;
use std::sync::Mutex;

/// Gesture, Dock swipe and fluid touch. Undocumented types, hence raw numbers.
/// Scrolling is a separate type and stays with Mousehop.
const GESTURES: [u32; 3] = [29, 30, 31];
const DISABLED_BY_TIMEOUT: u32 = 0xffff_fffe;
const DISABLED_BY_USER_INPUT: u32 = 0xffff_ffff;

const HID_TAP: u32 = 0;
const HEAD_INSERT: u32 = 0;
const ACTIVE_TAP: u32 = 0;

type Callback = extern "C" fn(Ref, u32, Ref, *mut c_void) -> Ref;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGEventTapCreate(tap: u32, place: u32, options: u32, mask: u64, callback: Callback, info: *mut c_void) -> Ref;
    fn CGEventTapEnable(port: Ref, enable: bool);
    fn CFMachPortInvalidate(port: Ref);
    fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: isize) -> Ref;
}

struct Tap {
    port: Ref,
    source: Ref,
}
// Both are thread-safe Core Foundation objects, used under the mutex
unsafe impl Send for Tap {}

static TAP: Mutex<Option<Tap>> = Mutex::new(None);

/// The filter exists only while it blocks: a tap whose process lost its permission can freeze all
/// input, so there must be none while the Mac itself is in use. Needs `run_loop` on the main thread.
pub fn set_blocking(on: bool) {
    let mut tap = TAP.lock().unwrap();
    if on == tap.is_some() {
        return;
    }
    if let Some(old) = tap.take() {
        remove(old);
    } else {
        *tap = create();
        if tap.is_none() {
            eprintln!("restarting: macOS refused the gesture filter");
            exit(1);
        }
    }
}

pub fn blocking() -> bool {
    TAP.lock().unwrap().is_some()
}

extern "C" fn filter(_proxy: Ref, kind: u32, event: Ref, _info: *mut c_void) -> Ref {
    if kind == DISABLED_BY_TIMEOUT || kind == DISABLED_BY_USER_INPUT {
        // Never re-enable: the permission may be gone. Exiting always removes the tap.
        eprintln!("restarting: macOS disabled the gesture filter");
        exit(0);
    }
    if GESTURES.contains(&kind) {
        return std::ptr::null();
    }
    event
}

fn create() -> Option<Tap> {
    let mask = GESTURES.iter().fold(0, |mask, kind| mask | 1u64 << kind);
    unsafe {
        let port = CGEventTapCreate(HID_TAP, HEAD_INSERT, ACTIVE_TAP, mask, filter, std::ptr::null_mut());
        if port.is_null() {
            return None;
        }
        let source = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
        let main = cf::CFRunLoopGetMain();
        cf::CFRunLoopAddSource(main, source, cf::kCFRunLoopCommonModes);
        cf::CFRunLoopWakeUp(main);
        Some(Tap { port, source })
    }
}

fn remove(tap: Tap) {
    unsafe {
        CGEventTapEnable(tap.port, false);
        CFMachPortInvalidate(tap.port);
        cf::CFRunLoopRemoveSource(cf::CFRunLoopGetMain(), tap.source, cf::kCFRunLoopCommonModes);
        cf::CFRelease(tap.source);
        cf::CFRelease(tap.port);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct TapInfo {
        id: u32,
        point: u32,
        options: u32,
        events: u64,
        owner: i32,
        tapped: i32,
        enabled: u8,
        latency: [f32; 3],
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn CGGetEventTapList(max: u32, list: *mut TapInfo, count: *mut u32) -> i32;
    }

    /// What WindowServer says this process has in the input path.
    fn own_taps() -> usize {
        let (mut list, mut count) = ([TapInfo::default(); 64], 0);
        assert_eq!(unsafe { CGGetEventTapList(64, list.as_mut_ptr(), &mut count) }, 0);
        let own = std::process::id() as i32;
        list[..count as usize].iter().filter(|tap| tap.owner == own).count()
    }

    #[test]
    #[ignore = "needs Accessibility permission for the terminal"]
    fn filter_exists_only_while_blocking() {
        assert_eq!(own_taps(), 0);
        for _ in 0..3 {
            set_blocking(true);
            assert_eq!(own_taps(), 1);
            set_blocking(false);
            assert_eq!(own_taps(), 0);
        }
    }
}
