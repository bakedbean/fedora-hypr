//! The few CoreFoundation calls the other modules share.

use std::ffi::{c_char, c_void, CString};

pub type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    pub fn CFRelease(cf: Ref);
    pub fn CFEqual(a: Ref, b: Ref) -> u8;
    pub fn CFArrayGetCount(array: Ref) -> isize;
    pub fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
    pub fn CFDictionaryGetCount(dict: Ref) -> isize;
    pub fn CFDictionaryGetKeysAndValues(dict: Ref, keys: *mut Ref, values: *mut Ref);
    pub fn CFDictionaryGetValue(dict: Ref, key: Ref) -> Ref;
    pub fn CFRunLoopGetMain() -> Ref;
    pub fn CFRunLoopWakeUp(run_loop: Ref);
    pub fn CFRunLoopAddSource(run_loop: Ref, source: Ref, mode: Ref);
    pub fn CFRunLoopRemoveSource(run_loop: Ref, source: Ref, mode: Ref);
    pub fn CFRunLoopRun();
    pub static kCFRunLoopCommonModes: Ref;
    fn CFStringCreateWithCString(allocator: Ref, text: *const c_char, encoding: u32) -> Ref;
}

const UTF8: u32 = 0x0800_0100;

/// An owned CFString.
pub struct Text(pub Ref);

impl Text {
    pub fn new(text: &str) -> Self {
        let text = CString::new(text).expect("no NUL");
        Self(unsafe { CFStringCreateWithCString(std::ptr::null(), text.as_ptr(), UTF8) })
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
