# Sharing a Mac's keyboard and trackpad with fedora-hypr

Date: 2026-12-17. Status: approved.

## Intent

Use one wired keyboard and one Magic Trackpad, both attached to a Mac, on the Mac and on a
fedora-hypr laptop beside it: push the pointer off the Mac's right edge and carry on. Key bindings
and trackpad gestures must behave as if the devices were plugged into the laptop. Open source only.

A throwaway test proved the approach on real hardware: pointer, scrolling, key bindings and
three-finger swipes work on the laptop with its existing Hyprland config, and the Mac ignores
swipes made while the laptop is being controlled.

## Goals

- Pointer, scrolling, keys and gestures of three or more fingers work on whichever machine is active.
- Starts at login on both machines; recovers alone from sleep, network drops and trackpad reconnects.
- Input reaches only the intended laptop, encrypted.
- The laptop side survives `bootc upgrade`.

## Non-goals

- Two-finger pinch. Controlling the Mac from the laptop. Clipboard sync.
- The greetd login screen, which has no user session to receive input.

## What would make this a failure

- Mac gestures stay disabled after something crashes.
- Keystrokes can be captured by another machine on the network.
- Every fedora-hypr install starts listening for remote input.

## Approaches

1. **Mousehop plus a gesture companion (chosen by the user).** Mousehop carries pointer, keys and
   scrolling; a small companion carries raw finger contacts. Hyprland sees a real touchpad, so no
   gesture config changes. Cost: relies on a private Apple framework.
2. **Mousehop alone.** Nothing to maintain, but no gestures.
3. **Fork Mousehop to carry the whole trackpad.** Adds pinch, but means maintaining a fork.

Ruled out: Deskflow and Input Leap need a RemoteDesktop portal that Hyprland doesn't ship yet;
Lan Mouse has no gesture support.

## Design

    Mac                                           Laptop
    Mousehop daemon ----- DTLS, UDP 4252 -------> Mousehop daemon --> virtual pointer + keyboard
         | power assertion = "laptop is active"
    companion ----------- SSH ------------------> receiver ---------> virtual touchpad --> Hyprland
      reads contacts; blocks Mac gestures

### Mousehop, both machines

Built from one pinned upstream commit (v0.17.1) with two patches kept in this repo:

- **Edge fix** (upstream #95): without it, entering through the laptop's left edge bounces back.
- **Peer verification** (upstream PR #93): stock Mousehop accepts any certificate when connecting,
  so a machine impersonating the laptop would receive keystrokes. With the patch, the Mac connects
  only to a laptop whose fingerprint it has authorized.

Drop each patch once a release includes it. Mousehop keeps one list of
trusted peers, so authorizing the laptop for this check also lets it control the Mac if it is ever
configured to.
The Mac runs the full app bundle, built from the same patched source, so it keeps its menu bar
indicator (the user's choice).

### Companion and receiver

One Rust crate, `trackpad-bridge/`, with a binary for each side and a shared, unit-tested frame format.

**Mac companion**
- Reads contacts through MultitouchSupport and re-opens the device after sleep or reconnect.
- Knows the laptop is active from Mousehop's "controlling a peer" power assertion. That text is
  upstream's, so re-check it on every Mousehop bump.
- Forwards only contacts of three or more fingers. Blocks macOS gesture events only while the laptop
  is active and the SSH link is up, so any failure leaves Mac gestures working.
- Runs the receiver over SSH, and reconnects with backoff when the link drops.

**Laptop receiver** (`/usr/bin/fedora-hypr-trackpad`)
- Reads frames on stdin and drives a uinput touchpad. No network listener and no root: the image
  already gives the logged-in user access to `/dev/uinput`.
- Records whether the laptop is being controlled in a file under `$XDG_RUNTIME_DIR` and signals Waybar
  on each change. The companion sends this state over the same link, because Mousehop doesn't report
  the end of control to local clients. If the link is down the icon stays but doesn't change colour.
- Lifts all fingers, clears that state and exits when its input ends.

The companion gets its own SSH key, restricted on the laptop to running only the receiver.

### In the image

- Containerfile: build Mousehop and the receiver in the existing `rust-build` stage.
- `mousehop.service` user unit, **off by default**; each user opts in with
  `systemctl --user enable --now mousehop`. `ConditionUser=!@system` keeps it out of the greeter.
- firewalld: allow the `mousehop` service (4252/udp) in the `public` zone. Nothing listens until opt-in.
- Waybar indicator (the user's request): a `custom/mousehop` module in the default config, shown the
  whole time the user's `mousehop.service` is running and hidden otherwise. It changes to the bar's
  existing `.active` indicator colour while the Mac is controlling the laptop; the tooltip says which.
  Backed by a small `fh-mousehop-status` script. Display only, no click action.
- `tests/check.sh`: binaries present, unit valid and not enabled, firewall rule, receiver frame
  handling, and the indicator's stopped, running and controlled output. README: pairing steps. No addresses or
  fingerprints are committed.

The image never edits an existing `~/.config/waybar`, and the user's laptop has a customised one, so
the module is added there by hand, after a backup, as part of setup.

sshd stays off by default in the image; the gesture half needs it enabled, as it is on the laptop now.

### On the Mac

`mac/install.sh` builds Mousehop.app and the companion and starts both at login with LaunchAgents; `mac/uninstall.sh`
reverses it. Each program needs Accessibility permission, granted by hand, and again after each
rebuild because local builds have no stable signing identity.

## Verification

- Unit tests: frame parsing, finger tracking, the three-finger threshold, lift on disconnect.
- `make check` passes in full.
- On the machines: swipes in four directions; Mac gestures after killing the companion mid-control;
  Mac sleep and wake; both indicators appearing and disappearing with Mousehop; laptop Wi-Fi off and on; trackpad off and on; the Mac refusing a laptop with
  an unknown certificate.

## Order of work

1. Image side: Mousehop, receiver, unit, firewall, Waybar indicator, checks. Try it with a local image build.
2. Mac side: companion, installer, LaunchAgents.
3. Remove the test files, the hand-started services and the unpatched Mac app.

Steps 1 and 2 are separate branches, opened as PRs one at a time when asked.

## Left to the builder

Crate layout, libraries, frame encoding, retry timings and log format.
