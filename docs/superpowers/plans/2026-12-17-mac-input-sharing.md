# Mac Input Sharing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Use a Mac's keyboard and Magic Trackpad on a fedora-hypr laptop, gestures included, starting at login on both machines.

**Architecture:** A patched, pinned Mousehop carries pointer, keys and scrolling. A Mac companion sends contacts of three or more fingers over SSH to a laptop receiver, which replays them through a uinput touchpad. The receiver also records whether the laptop is being controlled, for a Waybar indicator.

**Tech Stack:** Rust (edition 2021), `evdev` crate, MultitouchSupport/CoreGraphics/IOKit through hand-written FFI, bash, systemd user units, launchd.

**Spec:** `docs/superpowers/specs/2026-12-17-mac-input-sharing-design.md`

## Global Constraints

- Mousehop is pinned to `6b9a2733d6b8ca17f61f9d891a660ac295d95e28` (v0.17.1) on both machines.
- `mousehop.service` is off by default and never runs for system users (`ConditionUser=!@system`).
- The receiver needs no root and opens no network port. sshd stays disabled by default in the image.
- Mac gesture events are blocked only while the laptop is active and the link is up.
- No addresses, hostnames or fingerprints in the repo, which is public.
- No `omarchy` strings under `system/`. Scripts pass `shellcheck -S error`. Every addition gets a check in `tests/check.sh`. `make check` must be all PASS with 0 lint warnings before an image commit.
- Conventional commits, no AI attribution. Commit locally; push or open PRs only when asked.
- AI-written code comments: 2 to 4 lines at most.

## Review Focus

1. Wi-Fi drops mid-swipe: the laptop lifts all fingers and the indicator loses its colour within 3 s (Task 3).
2. The receiver is killed outright: its leftover state file must not keep the indicator coloured (Task 4).
3. A finger lifts during a swipe, or the pointer crosses with fingers down: no stuck contact, no pointer jump (Tasks 2 and 5).
4. SSH stalls without closing: the Mac's event tap and touch callback must never wait on it (Task 5).
5. A garbled, oversized or out-of-range frame: ignored or clamped, never a crash (Task 2).

## Branches

Stacked, one PR open at a time: `bakedbean/mac-input-sharing` (docs, Task 1), `bakedbean/mac-input-receiver` (Tasks 2 to 4), `bakedbean/mac-input-companion` (Tasks 5 to 7). Task 8 is setup on the two machines.

## Files

| Path | Responsibility |
|---|---|
| `mousehop/REF`, `mousehop/*.patch`, `mousehop/fetch.sh` | The one pinned, patched source both machines build |
| `system/usr/lib/systemd/user/mousehop.service` | Opt-in laptop service |
| `system/usr/lib/firewalld/services/mousehop.xml` | 4252/udp |
| `trackpad-bridge/src/frame.rs` | Wire format |
| `trackpad-bridge/src/pad.rs` | Contacts to touchpad events (pure) |
| `trackpad-bridge/src/receiver.rs`, `src/bin/fedora-hypr-trackpad.rs` | Receiver loop; Linux binary |
| `trackpad-bridge/src/gate.rs` | What to send and when to block (pure) |
| `trackpad-bridge/src/mac/{touch,tap,power,link}.rs`, `src/bin/trackpad-bridge.rs` | Mac binary |
| `system/usr/bin/fh-mousehop-status` | Waybar module output |
| `mac/install.sh`, `mac/uninstall.sh` | Mac build, LaunchAgents, pairing |

---

### Task 1: Patched Mousehop in the image

**Files:** Create `mousehop/{REF,fetch.sh,0001-inset-min-edge-entry.patch,0002-verify-peer.patch}`, `system/usr/lib/systemd/user/mousehop.service`, `system/usr/lib/firewalld/services/mousehop.xml`. Modify `Containerfile` (`rust-build` stage and the COPY list), `build/20-services.sh`, `system/usr/lib/systemd/user-preset/05-fedora-hypr.preset`, `tests/check.sh`.

**Interfaces:** Produces `mousehop/fetch.sh DEST`: clones upstream into DEST, checks out `REF`, applies every `*.patch` in order, and exits non-zero if any step fails. Produces `/usr/bin/mousehop`.

- [ ] **Step 1: Add failing checks** to `tests/check.sh`:

```bash
# Mousehop (Mac input sharing): opt-in, so installed and allowed but never enabled by the image
check bash -c 'mousehop --version | grep -q "0\.17\.1"'
check bash -c '! ldd /usr/bin/mousehop | grep -q "not found"'
check systemd-analyze verify --user /usr/lib/systemd/user/mousehop.service
check bash -c 'systemctl --global preset mousehop.service; test "$(systemctl --global is-enabled mousehop.service)" = disabled'
check grep -qx 'ConditionUser=!@system' /usr/lib/systemd/user/mousehop.service
check firewall-offline-cmd --zone=public --query-service=mousehop
```

- [ ] **Step 2:** Run the overlay loop from AGENTS.md "Daily workflow". Expected: the six new checks FAIL.
- [ ] **Step 3: Patches.** `0002` is the diff of upstream PR #93 (it applies cleanly to REF). `0001` edits `edge_warp_projection` in `input-emulation/src/lib.rs` so Left entries land at `x + 1` and Top entries at `y + 1`, and updates the test expectations: `(-1728, 500)`/`(0, 500)` become `(-1727, 500)`/`(1, 500)`; `(0, 1500)`/`(1728, 1500)` become `(1, 1500)`/`(1729, 1500)`. Each patch starts with its upstream link and the condition for dropping it.
- [ ] **Step 4: Containerfile.** New layer in `rust-build` after the screensaver: install `libadwaita-devel libXtst-devel libX11-devel`, `COPY mousehop/`, run `fetch.sh`, then `cargo test --release --locked -p input-emulation -p mousehop`, `cargo build --release --locked`, and install to `/out/bin/mousehop`. Use the cache mounts as the neighbouring layers do. COPY it into the final stage.
- [ ] **Step 5: Unit, firewall and preset.** The unit is upstream's `service/mousehop.service` plus `ConditionUser=!@system`, and `ExecStartPost=`/`ExecStopPost=-/usr/bin/pkill -RTMIN+11 -x waybar` so the indicator reacts at once. `20-services.sh` gains `firewall-offline-cmd --zone=public --add-service=mousehop`. The preset gains `disable mousehop.service`.
- [ ] **Step 6:** `make check`. Expected: all PASS, lint 0 warnings.
- [ ] **Step 7:** Commit `feat: ship mousehop for sharing a Mac's keyboard and pointer`.

### Task 2: Frame format and touchpad state

**Files:** Create `trackpad-bridge/{Cargo.toml,Cargo.lock,rustfmt.toml}`, `src/lib.rs`, `src/frame.rs`, `src/pad.rs`. Tests live in each module.

**Interfaces:** Produces:

```rust
// frame.rs: one frame per line. "a 1" | "a 0" | "p" | "t" | "t ID,X,Y ID,X,Y ..."
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch { pub id: i32, pub x: f32, pub y: f32 } // 0..=1, origin bottom left
#[derive(Clone, Debug, PartialEq)]
pub enum Frame { Active(bool), Touches(Vec<Touch>), Ping }
impl Frame { pub fn encode(&self) -> String; pub fn parse(line: &str) -> Option<Frame>; }
// pad.rs
pub type Event = (u16, u16, i32); // evdev type, code, value
pub const X: (i32, i32, i32) = (-3678, 3934, 48); // min, max, units/mm
pub const Y: (i32, i32, i32) = (-2478, 2587, 45);
pub struct Pad;
impl Pad { pub fn new() -> Self; pub fn touches(&mut self, t: &[Touch]) -> Vec<Event>; pub fn lift(&mut self) -> Vec<Event>; }
```

- [ ] **Step 1: Write failing tests.**
  - `frame`: `roundtrip` for every variant, including `Touches(vec![])` encoding as `"t\n"`. `rejects_garbage`: `parse` returns `None` for `""`, `"x"`, `"a 2"`, `"t 1,2"`, `"t 1,nan,0.5"`, `"t 1,inf,0.5"`. `clamps`: `"t 1,-0.5,1.5"` gives x 0.0, y 1.0. `caps_contacts`: 12 contacts parse to the first 10.
  - `pad`: `three_fingers_down`: three `ABS_MT_TRACKING_ID` values that are distinct and >= 0, `BTN_TOOL_TRIPLETAP` 1, `BTN_TOUCH` 1. `y_is_flipped`: y 0.0 maps to 2587, y 1.0 to -2478. `finger_swap_keeps_slots`: ids {1,2,3} then {1,3,4}: 2's slot gets tracking id -1, 4 reuses it, and 1 and 3 get no new tracking id. `fourth_finger`: TRIPLETAP 0 then QUADTAP 1, with no `BTN_TOUCH` change. `lift`: -1 for every slot, tool 0, `BTN_TOUCH` 0; a second `lift()` returns an empty vec.
- [ ] **Step 2:** `cargo test` in `trackpad-bridge/`. Expected: compile failure on missing items.
- [ ] **Step 3:** Implement both modules. Event constants are local `pub const`s, because `pad.rs` must also compile on macOS. No `SYN_REPORT` here; the sink adds it.
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets -- -D warnings`. Expected: pass.
- [ ] **Step 5:** Commit `feat: trackpad-bridge frame format and touchpad state`.

### Task 3: Laptop receiver

**Files:** Create `trackpad-bridge/src/receiver.rs`, `src/bin/fedora-hypr-trackpad.rs`. Modify `src/lib.rs`, `Cargo.toml` (`evdev` as a Linux-only dependency), `Containerfile`, `tests/check.sh`.

**Interfaces:** Consumes `Frame`, `Touch`, `Pad`, `Event`. Produces:

```rust
pub trait Sink { fn emit(&mut self, events: &[Event]) -> std::io::Result<()>; } // appends SYN_REPORT
pub trait Control { fn set(&mut self, active: bool); }
pub const SILENCE: std::time::Duration = std::time::Duration::from_secs(3);
pub fn run(lines: std::sync::mpsc::Receiver<String>, silence: std::time::Duration,
           sink: &mut dyn Sink, control: &mut dyn Control) -> std::io::Result<()>;
```

The binary prints `ready` on stdout once the uinput device exists. `--dry-run` prints events as `type code value` lines and never opens uinput. State file: `$XDG_RUNTIME_DIR/fedora-hypr-trackpad.active`, holding the receiver's PID, present only while controlled.

- [ ] **Step 1: Write failing tests** for `run` with a recording sink and control: `eof_lifts_and_clears`; `silence_lifts_and_clears` (50 ms silence with the channel held open: `run` returns, fingers lifted, control ends `false`); `ping_keeps_alive` (pings every 20 ms for 200 ms with 50 ms silence: still running); `inactive_lifts` (`a 0` mid-swipe lifts); `bad_lines_ignored` (garbage between valid frames changes nothing); `control_only_on_change` (two `a 1` frames call `set(true)` once).
- [ ] **Step 2:** `cargo test receiver`. Expected: FAIL.
- [ ] **Step 3:** Implement `run`, then the binary: a stdin reader thread feeding the channel, and a uinput sink named `mac-trackpad-bridge touchpad` with `INPUT_PROP_POINTER` and `INPUT_PROP_BUTTONPAD`, 10 slots, axes from `pad::{X, Y}`, and keys `BTN_LEFT`, `BTN_TOUCH` and `BTN_TOOL_{FINGER,DOUBLETAP,TRIPLETAP,QUADTAP,QUINTTAP}`. The file control writes or removes the state file, then runs `pkill -RTMIN+11 -x waybar`. On other systems the binary prints `Linux only` and exits 1.
- [ ] **Step 4:** Build and test it in the Containerfile's `rust-build` stage like `overview/`, and COPY it in. Add checks:

```bash
check bash -c 'printf "a 1\nt 1,.4,.5 2,.5,.5 3,.6,.5\n" | XDG_RUNTIME_DIR=$(mktemp -d) fedora-hypr-trackpad --dry-run | grep -qx "1 334 1"'
check bash -c 'd=$(mktemp -d); printf "a 1\n" | XDG_RUNTIME_DIR=$d fedora-hypr-trackpad --dry-run; test -z "$(ls -A "$d")"'
```

- [ ] **Step 5:** `cargo test`, then `make check`. Expected: pass.
- [ ] **Step 6:** On the laptop, replay a synthetic three-finger swipe left, then right, into the built receiver. Expected: `hyprctl activeworkspace` changes and returns. Wait 2 s after `ready` before the first contact, so Hyprland has opened the device.
- [ ] **Step 7:** Commit `feat: trackpad receiver for Mac gestures`.

### Task 4: Waybar indicator and docs

**Files:** Create `system/usr/bin/fh-mousehop-status`. Modify `system/usr/share/fedora-hypr/default/waybar/{config.jsonc,style.css}`, `tests/check.sh`, `README.md`, `AGENTS.md`.

**Interfaces:** Consumes the Task 3 state file and signal 11. `fh-mousehop-status` prints one JSON line and exits 0:

| State | Output |
|---|---|
| service not active | `{"text": ""}` |
| running | `{"text": "\udb80\udf7d", "tooltip": "Mousehop is running", "class": "running"}` |
| controlled | same text, `"tooltip": "Controlled by another computer"`, `"class": "active"` |

- [ ] **Step 1: Add failing checks:** the three states, using a stub `systemctl` on `PATH` and a temporary `XDG_RUNTIME_DIR`; controlled uses the test shell's own PID. A fourth check, `stale`, puts a dead PID in the state file and expects class `running`. Also check that the default config's `custom/mousehop` has `signal` 11 and `interval` 5.
- [ ] **Step 2:** Run the overlay loop. Expected: the new checks FAIL.
- [ ] **Step 3:** Implement the script: `systemctl --user is-active --quiet mousehop.service`, then the state file with `kill -0` on its PID. Add `custom/mousehop` to `modules-center` after `custom/notification-silencing-indicator` with `return-type: json` and no click action. Add `#custom-mousehop` to both existing indicator rules in `style.css`, so `.active` is `#a55555`.
- [ ] **Step 4:** README: what this is, `systemctl --user enable --now mousehop`, enabling sshd, pairing through `mac/install.sh`, and the module snippet for customised Waybar configs. AGENTS.md: layout entries, the Mousehop pin and patches, and re-checking the power assertion text on each bump.
- [ ] **Step 5:** `make check`. Expected: all PASS. Commit `feat: Waybar indicator for mousehop`.

### Task 5: Mac companion

**Files:** Create `trackpad-bridge/src/gate.rs`, `src/mac/{mod,touch,tap,power,link}.rs`, `src/bin/trackpad-bridge.rs`.

**Interfaces:** Consumes `Frame`, `Touch`. Produces the binary `trackpad-bridge --host USER@HOST --key PATH`, and:

```rust
pub struct Gate; // starts inactive, link down
impl Gate {
    pub fn new() -> Self;
    pub fn set_active(&mut self, on: bool) -> Vec<Frame>;
    pub fn set_link(&mut self, up: bool) -> Vec<Frame>;
    pub fn touches(&mut self, t: Vec<Touch>) -> Option<Frame>;
    pub fn blocking(&self) -> bool; // active && link up
}
// mac/link.rs
pub struct Link;
impl Link { pub fn try_send(&self, f: Frame) -> bool; } // never blocks; false if dropped
```

- [ ] **Step 1: Write failing tests.** `two_fingers_never_sent`; `third_finger_starts`; `dropping_to_two_sends_one_empty` (then `None` until three again); `leaving_mid_swipe_lifts` (`set_active(false)` gives `[Touches([]), Active(false)]`); `link_up_replays_state` (`set_link(true)` while active gives `[Active(true)]`); `blocks_only_when_active_and_linked` (all four combinations). For `Link`, `stalled_child_never_blocks`: with `sleep 60` as the child, 10,000 `try_send` calls finish within 1 s.
- [ ] **Step 2:** `cargo test` on the Mac. Expected: FAIL.
- [ ] **Step 3:** Implement `Gate` and `Link`. `Link` has a writer thread behind a bounded channel of 64 and sends `Ping` every second. Command: `ssh -T -i KEY -o IdentitiesOnly=yes -o BatchMode=yes -o ServerAliveInterval=2 -o ServerAliveCountMax=2 HOST`. The link is up when the child prints `ready`, and down when it exits. Retry after 1, 2, 4, 8, 16, then every 30 s, resetting after `ready`. State changes (`Active` and the empty `Touches`) must survive a full channel: keep the latest pending and send it first.
- [ ] **Step 4:** Implement the FFI modules.
  - `touch`: `MTDeviceCreateList`, `MTRegisterContactFrameCallback`, `MTDeviceStart`. The contact struct is 96 bytes: `int frame; double ts; int id, state, finger, hand; float x, y, vx, vy, size; int; float angle, major, minor, mmx, mmy, mmvx, mmvy; int[2]; float density`. Assert the size at compile time. Keep states 3 to 5.
  - `tap`: active tap at `kCGHIDEventTap` for event types 29, 30 and 31. Handle types as raw `u32`, since they aren't in any published enum. Drop when `blocking()`, read from an `AtomicBool`. Re-enable on both tap-disabled events.
  - `power`: every 100 ms, `IOPMCopyAssertionsByProcess`; active when any assertion is named `Mousehop: controlling a peer`.
- [ ] **Step 5:** Main: prompt for Accessibility and poll `AXIsProcessTrusted` every 2 s until granted, then start. Exit 0 so launchd restarts it when the wall clock runs more than 5 s ahead of `Instant` (the Mac slept) or the set of multitouch device IDs changes, checked every 2 s. Log state changes to stderr, never key or touch contents.
- [ ] **Step 6:** `cargo test && cargo clippy --all-targets -- -D warnings` on both machines. Expected: pass.
- [ ] **Step 7:** Commit `feat: Mac companion for trackpad gestures`.

### Task 6: Mac installer

**Files:** Create `mac/install.sh`, `mac/uninstall.sh`. Test: `tests/mac_install_test.sh`, added to `make test-tools`.

**Interfaces:** Consumes `mousehop/fetch.sh` and the Task 5 binary. `mac/install.sh USER@HOST [left|right|top|bottom]`, default `right`. Both scripts accept `--dry-run`, which prints each command and changes nothing.

- [ ] **Step 1: Write the failing test:** both scripts pass `shellcheck -S error`; install without a host exits 2 with usage; an invalid position exits 2; `--dry-run` with a temporary `HOME` leaves it empty and prints both LaunchAgent paths.
- [ ] **Step 2:** `make test-tools`. Expected: FAIL.
- [ ] **Step 3: Implement `install.sh`:**
  1. `brew install gtk4 libadwaita imagemagick librsvg`; `cargo install cargo-bundle --locked`.
  2. `fetch.sh` into `~/Library/Caches/fedora-hypr-mousehop`, then upstream's release steps: `cargo build --release`, `scripts/makeicns.sh`, `cargo bundle --release` run from `mousehop/`, and `scripts/copy-macos-dylib.sh` on the bundled binary.
  3. Replace `/Applications/Mousehop.app`, moving any existing copy to the Trash, and run `tccutil reset Accessibility com.mousehop.Mousehop`, since the old grant belongs to a different signature.
  4. Install the companion to `~/.local/bin/trackpad-bridge`.
  5. Create `~/.ssh/trackpad-bridge` (ed25519, no passphrase) if absent. Over the user's own SSH login, add `restrict,command="/usr/bin/fedora-hypr-trackpad" <public key>` to the laptop's `authorized_keys` if absent.
  6. Pair over SSH: read each side's certificate fingerprint with `openssl x509 -fingerprint -sha256`, lower-cased. If a side has no `config.toml`, write it; otherwise print the lines to add and change nothing.
  7. Write and load `~/Library/LaunchAgents/com.fedora-hypr.{mousehop,trackpad-bridge}.plist`. Mousehop uses `KeepAlive: {SuccessfulExit: false}`, so quitting from the menu bar sticks. The companion uses `KeepAlive: true` and `ThrottleInterval: 1`.
- [ ] **Step 4: Implement `uninstall.sh`:** unload and remove both agents, the app, the companion and its key, and print the laptop's `authorized_keys` line to delete. Leave `~/.config/mousehop` and say so.
- [ ] **Step 5:** `make test-tools`. Expected: PASS. Commit `feat: installer for the Mac side`.

### Task 7: Remove the test setup

Runs on the two machines before Task 8. Nothing to commit.

- [ ] **Step 1 (Mac):** stop the hand-started bridge and quit the test Mousehop from its menu bar icon.
- [ ] **Step 2 (laptop):** `systemctl --user stop mousehop-spike`; delete `~/.local/share/applications/com.mousehop.Mousehop.desktop`, which points at the test build; keep `~/.config/mousehop`.
- [ ] **Step 3:** Delete `~/mousehop-spike` on both machines once Task 8 passes.

### Task 8: Set up and accept on the real machines

- [ ] **Step 1 (user, needs sudo and a reboot):** build and boot the local image as described in AGENTS.md "Daily workflow".
- [ ] **Step 2 (laptop):** back up `~/.config/waybar/{config.jsonc,style.css}`, add the module and CSS, and run `fh-restart-waybar`. Then `systemctl --user enable --now mousehop`.
- [ ] **Step 3 (Mac):** run `mac/install.sh` and add the printed fingerprints. The user grants Accessibility to Mousehop and `trackpad-bridge`.
- [ ] **Step 4: Acceptance**, recording each result:
  - Crossing both ways; scroll, tap, right-click, drag; `SUPER+RETURN`, `SUPER+K`, `ALT+TAB`.
  - Swipes in four directions move only the laptop; on the Mac they work as usual.
  - Kill `trackpad-bridge` while controlling the laptop: Mac gestures work at once, and it restarts.
  - Mac sleep and wake, laptop Wi-Fi off and on, trackpad off and on: gestures return within 35 s without help.
  - Waybar: hidden when the service stops, shown when it runs, coloured while controlled, uncoloured within 5 s of Wi-Fi dropping.
  - Menu bar icon present; Quit stays quit.
  - Remove the laptop's fingerprint from the Mac's config: Mousehop refuses to connect. Put it back.
  - The companion's key cannot run a command: `ssh -i ~/.ssh/trackpad-bridge HOST id` starts the receiver instead.
  - Reboot both machines: everything comes back after login.
