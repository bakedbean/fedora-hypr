<p align="center">
  <img src="docs/hypedora-logo.png" alt="HYPEDORA" width="320">
</p>

# Hypedora

A [bootc](https://containers.github.io/bootc/) image, built on `ghcr.io/ublue-os/base-main`, that boots
into an opinionated Hyprland desktop on Fedora: an immutable, container-built, atomically-updated
image with a curated look, keybindings, a theme engine, and a helper-script workflow driven from a
single menu. The image and its on-disk paths keep the `fedora-hypr` name (`ghcr.io/bakedbean/fedora-hypr`,
`/usr/share/fedora-hypr`, `~/.config/fedora-hypr`, `fh-*` scripts).

## Host prereqs

- `podman` — rootless is enough for `make build` / `make check`. `make vm` and installing to a disk
  need rootful podman too, since `bootc install` requires loop devices.
- For `make vm`: QEMU + OVMF/UEFI firmware and KVM. On Arch:
  ```
  sudo pacman -S --needed qemu-desktop edk2-ovmf
  ```
  Your user needs KVM access (typically via the `kvm` group) and `sudo`, since `vm.sh` shells out to
  `sudo podman` to run `bootc install to-disk`.

## `make build` / `make check` / `make vm`

```
make build   # podman build -t localhost/fedora-hypr:<TAG> .
make check   # build, then run tests/check.sh inside the image
make vm      # build, then install to vm/disk.raw and boot it in QEMU
```

`TAG` is derived from the `FROM ghcr.io/ublue-os/base-main:<TAG>` line in the `Containerfile`, so it
always tracks the base image's Fedora version (currently `44`).

`make vm` runs `vm.sh`:

- First run: creates a 20G `vm/disk.raw`, loads the image into rootful podman's store (`podman save |
  sudo podman load`, skipped if rootful podman already has the same image id), and runs `bootc install to-disk
  --via-loopback --wipe --filesystem btrfs --generic-image` against it inside a privileged container.
- Later runs: boot the existing `vm/disk.raw` as-is (no reinstall).
- `FRESH=1 make vm`: force a wipe and reinstall to `vm/disk.raw` even if it already exists — use this
  after rebuilding the image to pick up changes.
- Exposes a QEMU monitor on `vm/monitor.sock` and the guest serial console on `vm/serial.sock` (the
  install adds `console=ttyS0,115200 console=tty0` kargs, so a `serial-getty@ttyS0` login and the
  kernel/systemd boot log are on it). Serial console: `socat -,raw,echo=0 UNIX-CONNECT:vm/serial.sock`
  (Ctrl-C to detach); `vm/serial.log` keeps a copy. Log in as `user`/`changeme`.
  Your host's Hyprland intercepts SUPER combos before QEMU sees them, so inject keys through the
  monitor instead, e.g. to open a terminal with SUPER+RETURN in the guest:
  ```
  echo 'sendkey meta_l-ret' | socat - UNIX-CONNECT:vm/monitor.sock
  # or: echo 'sendkey meta_l-ret' | nc -U vm/monitor.sock
  ```
  (`sendkey meta_l-shift-b`, `sendkey ctrl-alt-f2`, … — key names as in `qemu-system-x86_64
  -monitor stdio` → `sendkey ?`). Once Hyprland is running in the guest, Ctrl+Alt+Fn VT switching
  from the QEMU window no longer works because the compositor owns input; use the monitor
  (`sendkey ctrl-alt-f2`) or read `vm/serial.log` instead.
- Boots with UEFI (OVMF), virtio-gpu (GL) as the only GPU (`-vga none`; with QEMU's default VGA
  card also present Hyprland renders on the wrong DRM card and the window stays black), 4 GB RAM,
  virtio net/keyboard/tablet, and a pipewire audio device. OVMF firmware paths default to the Arch locations
  (`/usr/share/edk2/x64/OVMF_{CODE,VARS}.4m.fd`) and can be overridden with the `OVMF_CODE` /
  `OVMF_VARS` env vars on other distros.
- Expected boot sequence: GRUB → Plymouth → tuigreet on tty1. Log in, set a password → Hyprland with
  Waybar and the default wallpaper.

If loading the image into rootful podman's store fails on your host, fall back to `make push` then, on
the host, `sudo podman pull ghcr.io/bakedbean/fedora-hypr:44` and
`IMAGE=ghcr.io/bakedbean/fedora-hypr:44 ./vm.sh`.

## Install to a disk

**First install, from a local build** (no need to push to a registry first):

```
podman save localhost/fedora-hypr:44 | sudo podman load
sudo podman run --rm --privileged --pid=host --security-opt label=type:unconfined_t \
  -v /dev:/dev -v /var/lib/containers:/var/lib/containers \
  localhost/fedora-hypr:44 \
  bootc install to-disk --wipe --filesystem btrfs /dev/sdX
```

Replace `/dev/sdX` with the real target disk — this wipes it. Confirm the target first with
`lsblk -o NAME,SIZE,TRAN,MODEL`.

**Moving to the CI-built image** once it's pushed to `ghcr.io` (see CI below):

```
sudo bootc switch ghcr.io/bakedbean/fedora-hypr:44
```

This re-points the booted system at the registry image without a reinstall; `bootc upgrade` from then
on pulls new layers of that image.

## First login

The disk boots to tuigreet on tty1. Log in as `user` with password `changeme`. Once Hyprland is up, a
floating terminal prompts you to change it (`fh-setup-password`; also under Setup → Password in
`fh-menu`) — the password is not expired at the PAM level because tuigreet cannot run the
change-password conversation. SSH is disabled by default, so the window with the default password is
local-only. The user and its default theme are created by `fh-first-boot-user.service` before greetd
comes up, so the first session already has its colours and wallpaper. The Flatpak apps in `system/usr/share/fedora-hypr/flatpaks.txt` (Signal, Spotify,
1Password, …) are installed in the background by `fh-first-boot-flatpaks.service` once the network is
up; it retries every minute until every app is present. Watch it with
`journalctl -fu fh-first-boot-flatpaks`. To turn SSH on: `sudo systemctl enable --now sshd` (a
`system-preset` keeps it off across the first-boot `preset-all`).

**Fingerprint:** PAM is already configured for fingerprint auth (login, sudo, polkit, hyprlock). Run
`fh-setup-fingerprint` (or Setup → Fingerprint in the `fh-menu`) to enrol a finger.

**Window overview:** swipe up with three fingers (or `SUPER + CTRL + UP`) to see every window on
every workspace, live, grouped by workspace on each monitor; click one (or pick it with the arrow keys
and Enter) and you land on its workspace with it focused. Middle click, the × on the hovered window,
`q` or Delete close a window. Esc, a click outside, either three-finger swipe or the key again close
the overview (`fh-window-overview`, which runs `fedora-hypr-overview`). Swipe down with three fingers
for the same view of just the current workspace's windows (on the focused monitor, plus a special
workspace open over it); on an empty workspace it shows nothing. The three-finger left/right
workspace swipe in your `input.lua` is unaffected.

**Workspace backgrounds:** `SUPER + CTRL + ALT + SPACE` (or Style → Workspace Background in the
`fh-menu`) gives the current workspace its own background, picked from a list with thumbnails of `~/Wallpapers`,
`~/Pictures` and the theme's images; "Use theme background" undoes it. From a terminal: `fh-workspace-bg set 2 photo.jpg`,
`fh-workspace-bg clear 2`, `fh-workspace-bg list`. The image is copied, so it survives the original being
moved, and it stays the same when you change themes; workspaces without one show the theme's background.
The lock screen always uses the theme's. To change the fade between images, set `AWWW_TRANSITION`
(`none` turns it off) or `AWWW_TRANSITION_DURATION` (seconds) with `hl.env` in `~/.config/hypr/envs.lua`.

**Editor:** Neovim (`nvim`) is the system default for `EDITOR` and `VISUAL`, in login
shells and desktop services. Override them in your shell config or
`~/.config/environment.d/90-editor.conf` for desktop services.

**Hyprland config:** Lua. `~/.config/hypr/hyprland.lua` loads the image defaults from
`/usr/share/fedora-hypr/default/hypr`, then your overrides: `monitors.lua`, `input.lua`,
`bindings.lua`, `envs.lua`, `looknfeel.lua`, `autostart.lua` (all yours to edit). Add a binding with
`fh.bind("SUPER + SHIFT + R", "My thing", "my-command")`; change a default one by
`hl.unbind("SUPER + SPACE")` first. `SUPER + K` lists every binding. After editing,
`hyprctl reload`; `hyprctl configerrors` names any line Hyprland rejected (a Lua error in one override
file skips that file, not the session). Syntax reference: https://wiki.hypr.land/Configuring/Start/
(`.luarc.json` points a Lua language server at Hyprland's API stubs).

**Accounts from before the Lua config** (their `~/.config/hypr` has `hyprland.conf`) are migrated once,
automatically, before the first session after the update: your `.conf` overrides are converted to the
`.lua` files above and checked with Hyprland's own verifier; anything that couldn't be converted is
left as a `-- FIXME(conf2lua)` comment and listed in a notification (details in
`~/.local/state/fedora-hypr/hypr-lua-migration.report.shown`). The `.conf` files stay in place and are
also copied to `~/.config/hypr/legacy-conf-<date>/`. If the conversion fails outright you get the
default config and a notification saying so; port the `.conf` files by hand. If you `bootc rollback` to an image from before
the change, `hyprland.lua` steps aside on its own (renamed `hyprland.lua.rolled-back`) and the next
login uses the old `hyprland.conf` again.

## Day 2

- A Waybar icon (`custom/update`, `fh-update-available`) appears in the bar when an update is
  available or already staged; click it to run `fh-update` in a floating terminal. It polls hourly
  and on a Waybar refresh signal, caches its result for 10 minutes, and never shows a false
  positive — no timer runs on the machine on its own, this is purely an indicator.
- `fh-update` — pull and stage the latest image (wraps `bootc upgrade`); reboot to apply.
- `sudo bootc rollback` — boot the previous deployment if an update regresses something; reboot to
  apply. `/home` is untouched by upgrades and rollbacks.
- `sudo bootc switch ghcr.io/bakedbean/fedora-hypr:44-YYYYMMDD` — pin to a specific known-good dated
  build instead of tracking the rolling `:44` tag; switch back to `:44` later to resume tracking.
- Boot splash: the image ships a Plymouth theme (`hypedora`: centred HYPEDORA wordmark and progress bar)
  and the `quiet splash` kernel args in `/usr/lib/bootc/kargs.d/10-fedora-hypr.toml`. bootc applies
  `kargs.d` on install and reconciles it on upgrade, so installs made before the theme landed get the
  args with their next `fh-update`; if the splash still doesn't show, check with `rpm-ostree kargs` and
  add them once with `sudo rpm-ostree kargs --append=quiet --append=splash` (then reboot).
- Hibernation: `fh-setup-hibernation` (or Setup → Hibernation in `fh-menu`), once per machine, creates a swap
  file as large as the RAM. From then on closing the lid (or System → Suspend) suspends, and hibernates after
  two hours on battery, or when the battery drops below 5 %; wake it with the power button. On AC power it
  stays suspended. Without swap on disk the lid only suspends; a swap
  partition or file you made yourself counts too, encrypted or not. Secure Boot must be off, since the kernel
  refuses to hibernate with it on. The memory image goes to the same disk, so it is only as protected as that:
  encrypted if the disk is. `fh-setup-hibernation --remove` undoes it.
  **Not yet tried on a real laptop** (only in a VM), so save your work and test it before relying on it: run
  `systemctl hibernate`, then close the lid on battery with a short delay. For another delay, put
  `HibernateDelaySec=` under `[Sleep]` in `/etc/systemd/sleep.conf.d/50-local.conf`.
- Screensaver: an Alacritty-based terminal screensaver (animated by `tte` from
  `terminaltexteffects`) starts after 2.5 minutes idle and shows the HYPEDORA wordmark
  (`~/.config/fedora-hypr/branding/screensaver.txt`, seeded from `logo.txt`) with a random text
  effect, or now and then the HYPEDORA wallpaper itself, its reflection shimmering in the lake,
  its stars shooting across the sky and smoke rising from the cabin (run `fedora-hypr-screensaver` in an Alacritty window to see just
  that); the system locks 2 minutes after that. Toggle it off with Trigger → Toggle → Screensaver
  in `fh-menu` (or `fh-toggle-screensaver`); edit or restore its wordmark with Style → Screensaver
  (or `fh-branding-screensaver text|reset`).

- iPhone bridge: [tether](https://github.com/zackb/tether) (clipboard sync, file transfer, SMS/iMessage,
  notification mirroring, calls) is preinstalled with its system setup done: `tetherd` runs per user
  from login, `bluetoothd` runs `--experimental` (needed for notifications, *before* pairing),
  `tether-btclass@hci0` keeps the Class of Device iOS wants, the firewalld `public` zone allows the
  `tether` service (5134/tcp), and WirePlumber no longer offers this machine as a speaker for the phone
  (`/usr/share/wireplumber/wireplumber.conf.d/51-fedora-hypr-no-phone-audio.conf`). To pair: install
  "Tether - Linux Companion" on the iPhone and accept the Wi-Fi pairing in `tether-gtk` (or
  `tether pending` / `tether accept <fp>`); for Messages/notifications, pair over Bluetooth on the
  Devices page (or `tether --bt-devices`, `tether --bt-pair <addr>`), then on the iPhone enable "Show
  Message Notifications" and "Sync Contacts" under Settings → Bluetooth → (i) for this computer.
  `tether --bt-setup` should print nothing left to do. Copied files land in `~/Downloads`.

- Share a Mac's keyboard and trackpad: push the pointer off the edge of the Mac's screen and carry on here,
  three-finger gestures included. [Mousehop](https://github.com/jondkinney/mousehop) is preinstalled but off,
  since it accepts input from the network. Turn it on with `systemctl --user enable --now mousehop`, and turn
  on SSH, which carries the gestures (`sudo systemctl enable --now sshd`). Mousehop's port (4252/udp) is open
  in the firewall. Waybar shows a mouse while Mousehop runs, coloured while the Mac is in control. If you
  have your own `~/.config/waybar/config.jsonc`, add `"custom/mousehop"` to one of its module lists, plus:

  ```jsonc
  "custom/mousehop": { "exec": "fh-mousehop-status", "interval": 5, "signal": 11, "return-type": "json" },
  ```

  Then, in a clone of this repo on the Mac (it needs Homebrew, Rust and an SSH key login to the laptop):
  `mac/install.sh USER@LAPTOP [left|right|top|bottom]`, the side the laptop is on. It builds both programs,
  pairs the machines, starts them at login, and leaves allowing them under Accessibility to you; that has to
  be repeated whenever you rebuild. `mac/uninstall.sh` undoes it. To leave a locked laptop,
  keep pushing the pointer against the edge towards the Mac. Stuck pointer: Ctrl+Shift+Command+Option.
  It doesn't work on the login screen.

## CI

`.github/workflows/build.yml` builds the image with BuildKit (`docker buildx`), pushes it to a
`:ci-staging` tag, runs `tests/check.sh` inside it, and only then retags it to
`ghcr.io/bakedbean/fedora-hypr:44` and `ghcr.io/bakedbean/fedora-hypr:44-YYYYMMDD` — so the tags
your machine follows never move to an image that failed its self-check. It runs on every push to
`main` that changes something other than Markdown, on a weekly schedule (Sunday 05:30 UTC, after
ublue's `base-main` rebuilds), and on manual dispatch (`gh workflow run build`). The tag is
derived from the `Containerfile`'s `FROM` line the same way the `Makefile` derives it, so it's never
hard-coded in the workflow. `gh workflow run build --ref <branch>` builds and checks a branch
without moving any release tag (it does push a staging tag and a layer cache).

## Layout

```
fedora-hypr/
├── Containerfile               # FROM ghcr.io/ublue-os/base-main:44 … RUN bootc container lint
├── build/                      # scripts run during image build
│   ├── 10-packages.sh          # dnf install from Fedora repos + pinned COPRs
│   ├── 15-initramfs.sh         # rebuild the initramfs so the Plymouth theme is inside it (own layer: cached across config edits)
│   ├── 20-services.sh          # systemctl enable greetd + first-boot units, disable sshd, authselect; drop COPR repo files; gsettings
│   ├── packages/                 # fedora.txt / copr.txt package lists
│   └── repos/                    # pinned .repo files for COPRs used at build time
├── system/                     # copied verbatim onto / in the image (COPY system/ /)
│   ├── usr/bin/fh-*             # helper scripts (theming, launchers, toggles, first-boot, update, …)
│   ├── usr/share/fedora-hypr/
│   │   ├── default/               # canonical configs: hypr/ (Lua), waybar, mako, swayosd, alacritty
│   │   ├── themed/                # theme-parameterized templates (*.tpl)
│   │   ├── themes/<name>/         # ported theme color definitions
│   │   ├── flatpaks.txt           # Flatpaks installed by fh-first-boot-flatpaks
│   │   └── icons/                 # icons for the stock TUI launcher entries (Docker, Disk Usage)
│   ├── usr/lib/systemd/system/    # fh-first-boot-user.service, fh-first-boot-flatpaks.service
│   ├── usr/lib/systemd/user/      # fh-migrate-hypr-lua.service (one-time .conf → Lua, before the session)
│   ├── usr/libexec/fedora-hypr/   # hypr-conf2lua (the .conf → Lua converter behind it)
│   ├── usr/lib/tmpfiles.d/        # /var/cache/tuigreet
│   ├── usr/lib/systemd/system-preset/ # keep sshd/getty@tty1 disabled through first-boot preset-all
│   ├── usr/lib/bootc/kargs.d/     # quiet splash
│   ├── usr/share/plymouth/themes/hypedora/  # boot splash (HYPEDORA logo; tools/gen-plymouth-logo.py)
│   └── etc/
│       ├── skel/.config/          # thin per-user config seeded on first login; hypr/hyprland.lua loads the defaults
│       │                            # (hypridle.conf / hyprlock.conf live here: both only search ~/.config/hypr)
│       ├── skel/.local/share/applications/  # Alacritty.desktop (xdg-terminal-exec keys), Docker + Disk Usage TUI launchers
│       ├── greetd/config.toml     # fh-greeter (tuigreet, HYPEDORA + Rosé Pine) → uwsm start -e -D Hyprland hyprland.desktop (RPM-owned session)
│       ├── plymouth/plymouthd.conf # Theme=hypedora
│       └── ...                    # NetworkManager, environment.d, sudoers.d, profile.d
├── tests/                       # check.sh (in-image self-check) + scripts_test.sh, theme_test.sh, binds_test.sh, hypr_lua_test.sh
├── tools/                       # migrate-home.sh (existing home → drive), gen-plymouth-logo.py (HYPEDORA wordmark)
├── vm.sh                        # install-to-raw-disk + QEMU boot for local smoke testing
├── Makefile                     # build / shell / check / push / vm targets
└── .github/workflows/build.yml  # CI: buildx build, self-check on :ci-staging, retag to ghcr.io
```

Three layers:

- **Image layer** (`Containerfile`, `build/`): what's installed. Change = rebuild + `bootc upgrade`.
- **System layer** (`system/`): config and scripts owned by the image under `/usr`, read-only on the
  running system, versioned with the image.
- **User layer** (`~/.config`, seeded from `/etc/skel` on first login): the user's overrides, persisted
  across upgrades.

## Attribution

Parts of the helper scripts, theme engine, default configs and boot-splash script are adapted from
third-party MIT-licensed work; the copyright and permission notice is in `LICENSE-THIRD-PARTY`, and
each adapted file says so in its header. Everything else is under `LICENSE`.

## Framework 12 notes

- **Battery while suspended** (i5-1334U, BIOS 03.04, WD SN770M, HDMI card): about 0.9 % per hour over 49 hours
  with the lid closed (s2idle, December 2026), so roughly 20 % a day; set up hibernation (see "Day 2").
  At 10 % the firmware's low-battery alarm starts waking the machine every two minutes or so, and it drained
  completely that way. One
  [forum report](https://community.frame.work/t/high-power-drain-when-suspended-due-to-acpi-table-with-workaround/85433)
  has BIOS 03.07 to 03.09 using 3–5 % per hour with another SSD: measure before and after a BIOS update.

## Framework 16 notes

- **Fingerprint reader** (Goodix MOC, USB `27c6:609c`, firmware `01000334`): works out of the box with the
  image's fprintd. Enrol with `fh-setup-fingerprint`; until a finger is enrolled every prompt silently falls
  back to the password, which looks as if the reader is not detected. `fprintd-list $USER` shows the sensor
  and what is enrolled; `fwupdmgr get-devices` shows its firmware. Logging in at tuigreet with a fingerprint
  leaves the GNOME keyring locked (it needs the password to unlock), so apps may ask for the keyring password.
