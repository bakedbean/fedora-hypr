//! Mac trackpad gestures over a line protocol to a Linux uinput touchpad.
pub mod frame;
pub mod gate;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod pad;
pub mod receiver;
pub mod sleep;
