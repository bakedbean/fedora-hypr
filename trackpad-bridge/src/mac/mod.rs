//! macOS side. Everything here is hand-declared FFI: no crate covers
//! MultitouchSupport, and the gesture event types aren't in any public enum.
mod cf;
pub mod link;
pub mod power;
pub mod tap;
pub mod touch;
pub mod trust;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRunLoopTimerCreate(
        allocator: cf::Ref,
        first: f64,
        interval: f64,
        flags: u64,
        order: isize,
        callback: extern "C" fn(cf::Ref, *mut std::ffi::c_void),
        context: cf::Ref,
    ) -> cf::Ref;
    fn CFRunLoopAddTimer(run_loop: cf::Ref, timer: cf::Ref, mode: cf::Ref);
}

extern "C" fn nothing(_timer: cf::Ref, _info: *mut std::ffi::c_void) {}

/// Serves the gesture filter, which comes and goes; must be called on the main thread and
/// never returns. The idle timer is there because a run loop with nothing in it ends.
pub fn run_loop() -> ! {
    unsafe {
        let null = std::ptr::null();
        let timer = CFRunLoopTimerCreate(null, 0.0, 3600.0, 0, 0, nothing, null);
        CFRunLoopAddTimer(cf::CFRunLoopGetMain(), timer, cf::kCFRunLoopCommonModes);
        cf::CFRunLoopRun();
    }
    std::process::exit(1)
}
