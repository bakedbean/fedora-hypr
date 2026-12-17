//! The Accessibility permission, which the gesture tap needs.

use super::cf::{self, Ref, Text};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: Ref) -> u8;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: Ref;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    fn CFDictionaryCreate(
        allocator: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: *const u8,
        value_callbacks: *const u8,
    ) -> Ref;
}

pub fn granted() -> bool {
    unsafe { AXIsProcessTrusted() != 0 }
}

/// The answer a new process gets: this one's can be out of date, in either direction.
pub fn still_granted() -> bool {
    let check = || Command::new(std::env::current_exe()?).arg(CHECK).status();
    check().is_ok_and(|status| status.success())
}

/// Argument that makes the program only report the permission, as its exit status.
pub const CHECK: &str = "--check-permission";

/// Set once the user has been asked, so a restarted wait doesn't ask again.
const ASKED: &str = "TRACKPAD_BRIDGE_ASKED";

/// Asks once, then waits for as long as it takes. A process that was refused can keep seeing
/// that answer after the user grants it, so each check is made by a fresh image of this program.
pub fn wait_until_granted() {
    if std::env::var_os(ASKED).is_some() {
        if !granted() {
            check_again();
        }
        return;
    }
    let prompt = Text::new("AXTrustedCheckOptionPrompt");
    let trusted = unsafe {
        let options = CFDictionaryCreate(
            std::ptr::null(),
            &prompt.0,
            &raw const kCFBooleanTrue,
            1,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        );
        let trusted = AXIsProcessTrustedWithOptions(options) != 0;
        cf::CFRelease(options);
        trusted
    };
    if trusted {
        return;
    }
    eprintln!("waiting for Accessibility permission (System Settings, Privacy & Security)");
    check_again();
}

fn check_again() -> ! {
    std::thread::sleep(Duration::from_secs(2));
    let program = std::env::current_exe().expect("own path");
    let error = Command::new(program)
        .args(std::env::args_os().skip(1))
        .env(ASKED, "1")
        .exec();
    eprintln!("cannot restart: {error}");
    std::process::exit(1);
}
