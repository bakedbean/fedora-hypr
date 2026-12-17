//! Whether Mousehop is sending this Mac's input to another computer.

use super::cf::{self, Ref, Text};

/// Mousehop holds an assertion by this name exactly while it controls a peer
/// (mousehop/src/macos_power.rs). Upstream's wording: re-check on every bump.
const ASSERTION: &str = "Mousehop: controlling a peer";

#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOPMCopyAssertionsByProcess(by_process: *mut Ref) -> i32;
}

pub fn controlling_peer() -> bool {
    let (wanted, name_key) = (Text::new(ASSERTION), Text::new("AssertName"));
    let mut by_process: Ref = std::ptr::null();
    unsafe {
        if IOPMCopyAssertionsByProcess(&mut by_process) != 0 || by_process.is_null() {
            return false;
        }
        let count = cf::CFDictionaryGetCount(by_process) as usize;
        let mut lists = vec![std::ptr::null(); count];
        cf::CFDictionaryGetKeysAndValues(by_process, std::ptr::null_mut(), lists.as_mut_ptr());
        let found = lists.iter().any(|&list| {
            (0..cf::CFArrayGetCount(list)).any(|i| {
                let name = cf::CFDictionaryGetValue(cf::CFArrayGetValueAtIndex(list, i), name_key.0);
                !name.is_null() && cf::CFEqual(name, wanted.0) != 0
            })
        });
        cf::CFRelease(by_process);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac::cf::Text;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOPMAssertionDeclareUserActivity(name: Ref, kind: i32, id: *mut u32) -> i32;
        fn IOPMAssertionRelease(id: u32) -> i32;
    }

    /// Takes the same assertion Mousehop does. One test, since the state is system-wide.
    #[test]
    fn follows_the_assertion() {
        if controlling_peer() {
            eprintln!("skipped: Mousehop is controlling a peer right now");
            return;
        }
        let mut id = 0;
        let name = Text::new(ASSERTION);
        assert_eq!(unsafe { IOPMAssertionDeclareUserActivity(name.0, 0, &mut id) }, 0);
        let held = controlling_peer();
        assert_eq!(unsafe { IOPMAssertionRelease(id) }, 0);
        assert!(held);
        assert!(!controlling_peer());
    }
}
