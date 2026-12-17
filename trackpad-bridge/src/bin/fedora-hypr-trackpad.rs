//! Run over SSH by the Mac's trackpad-bridge: frames on stdin, touchpad out.
//! `--dry-run` prints the events instead of creating a device.

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("Linux only");
    std::process::exit(1);
}

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    linux::main()
}

#[cfg(target_os = "linux")]
mod linux {
    use evdev::uinput::VirtualDevice;
    use evdev::{
        AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, InputEvent, InputId, KeyCode, PropType, UinputAbsSetup,
    };
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::mpsc::channel;
    use std::{env, fs, io, process, thread};
    use trackpad_bridge::frame::MAX_TOUCHES;
    use trackpad_bridge::pad::{self, Event};
    use trackpad_bridge::receiver::{run, Control, Sink, SILENCE};

    pub fn main() -> io::Result<()> {
        let mut sink: Box<dyn Sink> = match env::args().nth(1).as_deref() {
            None => Box::new(Touchpad::new()?),
            Some("--dry-run") => Box::new(Printer),
            Some(_) => {
                eprintln!("usage: fedora-hypr-trackpad [--dry-run]");
                process::exit(2);
            }
        };
        println!("ready");
        let (tx, rx) = channel();
        thread::spawn(move || {
            for line in io::stdin().lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            return;
                        }
                    }
                    // Not UTF-8: skip it like any other bad frame
                    Err(e) if e.kind() == io::ErrorKind::InvalidData => {}
                    Err(_) => return,
                }
            }
        });
        run(rx, SILENCE, sink.as_mut(), &mut StateFile::new())
    }

    struct Printer;
    impl Sink for Printer {
        fn emit(&mut self, events: &[Event]) -> io::Result<()> {
            for (kind, code, value) in events {
                println!("{kind} {code} {value}");
            }
            Ok(())
        }
    }

    struct Touchpad(VirtualDevice);
    impl Touchpad {
        fn new() -> io::Result<Self> {
            let axis = |code: u16, (min, max, resolution): (i32, i32, i32)| {
                UinputAbsSetup::new(AbsoluteAxisCode(code), AbsInfo::new(0, min, max, 0, 0, resolution))
            };
            let keys: AttributeSet<KeyCode> = [
                pad::BTN_LEFT,
                pad::BTN_TOUCH,
                pad::BTN_TOOL_FINGER,
                pad::BTN_TOOL_DOUBLETAP,
                pad::BTN_TOOL_TRIPLETAP,
                pad::BTN_TOOL_QUADTAP,
                pad::BTN_TOOL_QUINTTAP,
            ]
            .into_iter()
            .map(KeyCode)
            .collect();
            let properties: AttributeSet<PropType> = [PropType::POINTER, PropType::BUTTONPAD].into_iter().collect();
            let device = VirtualDevice::builder()?
                .name("mac-trackpad-bridge touchpad")
                // USB: libinput takes other buses for a built-in touchpad and mutes it with the lid closed
                .input_id(InputId::new(BusType::BUS_USB, 0x1d6b, 0x0265, 1))
                .with_keys(&keys)?
                .with_properties(&properties)?
                .with_absolute_axis(&axis(pad::ABS_X, pad::X))?
                .with_absolute_axis(&axis(pad::ABS_Y, pad::Y))?
                .with_absolute_axis(&axis(pad::ABS_MT_SLOT, (0, MAX_TOUCHES as i32 - 1, 0)))?
                .with_absolute_axis(&axis(pad::ABS_MT_TRACKING_ID, (0, 0xffff, 0)))?
                .with_absolute_axis(&axis(pad::ABS_MT_POSITION_X, pad::X))?
                .with_absolute_axis(&axis(pad::ABS_MT_POSITION_Y, pad::Y))?
                .build()?;
            Ok(Self(device))
        }
    }
    impl Sink for Touchpad {
        fn emit(&mut self, events: &[Event]) -> io::Result<()> {
            let events: Vec<_> = events
                .iter()
                .map(|&(kind, code, value)| InputEvent::new(kind, code, value))
                .collect();
            self.0.emit(&events) // appends SYN_REPORT
        }
    }

    /// Present while the laptop is being controlled. Holds our PID, so
    /// fh-mousehop-status can tell a file left by a killed receiver.
    struct StateFile {
        path: Option<PathBuf>,
        pid: String,
    }
    impl StateFile {
        fn new() -> Self {
            let path = env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("fedora-hypr-trackpad.active"));
            Self {
                path,
                pid: process::id().to_string(),
            }
        }
    }
    impl Control for StateFile {
        fn set(&mut self, active: bool) {
            let Some(path) = &self.path else { return };
            let result = if active {
                fs::write(path, &self.pid)
            } else if fs::read_to_string(path).is_ok_and(|pid| pid == self.pid) {
                fs::remove_file(path)
            } else {
                Ok(()) // a newer receiver owns it now
            };
            if let Err(e) = result {
                eprintln!("{}: {e}", path.display());
            }
            let _ = Command::new("pkill")
                .args(["-RTMIN+11", "-x", "waybar"])
                .stdout(Stdio::null())
                .status();
        }
    }
}
