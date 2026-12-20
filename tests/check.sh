#!/usr/bin/env bash
# Runs inside the built image. Every check prints PASS/FAIL; exits 1 on any FAIL.
set -uo pipefail
fail=0
check() { if "$@" >/dev/null 2>&1; then echo "PASS $*"; else echo "FAIL $*"; fail=1; fi; }

# --- Task 2: packages
for b in Hyprland hyprlock hypridle hyprpicker hyprsunset uwsm \
         walker elephant waybar mako awww awww-daemon grim slurp satty wl-copy \
         alacritty ghostty starship lazygit mise impala bluetui wiremix gum greetd tuigreet \
         gpu-screen-recorder hyprland-preview-share-picker firefox nautilus \
         zsh chsh nvim gh btop bat eza fd rg zoxide jq dust tldr fastfetch magick \
         fcitx5 flatpak cc gcc g++ make strace; do
  check command -v "$b"
done
check aws --version
check bash -c "ghostty +version | grep -q ^Ghostty"
check test -x /usr/libexec/hyprpolkitagent
# magenta.nvim runs every sandboxed command as `strace -f -qq -e trace=file,... -o FILE -- bash -c CMD`
# and parses the trace; existence is not enough, ptrace has to actually work.
check bash -c 't=$(mktemp); strace -f -qq -e trace=file,network,process -e signal=none -o "$t" -- bash -c "cat /etc/os-release >/dev/null" && grep -q "openat(" "$t"'
# 0.57+ (Lua-only config) from lionheartp/Hyprland, with the libs every hypr* package links from the same COPR
check bash -c 'v=$(rpm -q --qf "%{VERSION}" hyprland) && [ "$(printf "0.57\n%s\n" "$v" | sort -V | head -1)" = 0.57 ]'
# every installed hypr-stack package (hyprland-preview-share-picker is whelanh's, on purpose)...
check bash -c 'l=$(rpm -qa --qf "%{NAME}\t%{VENDOR}\n" "hypr*" aquamarine uwsm awww "xdg-desktop-portal-hyprland*" | grep -v "^hyprland-preview-share-picker	") &&
  [ "$(wc -l <<<"$l")" -ge 18 ] && ! grep -v "lionheartp\$" <<<"$l"'
# ...and every hypr lib the compositor, lock and idle daemon really load, so a lib that slipped past
# includepkgs and resolved from another repo fails here rather than at runtime
check bash -c 'libs=$(ldd /usr/bin/Hyprland /usr/bin/hyprlock /usr/bin/hypridle | grep -oE "/[^ ]*lib(hypr|aquamarine)[^ ]*" | sort -u) &&
  [ -n "$libs" ] && ! rpm -qf --qf "%{VENDOR}\n" $libs | grep -v lionheartp'
check rpm -q fprintd
check command -v chromium-browser
check command -v swayosd-server
check command -v swayosd-client
check rpm -q nerd-fonts-jetbrainsmono nerd-fonts-firacode jetbrains-mono-fonts \
      fontawesome-6-free-fonts google-noto-sans-fonts yaru-icon-theme kvantum \
      libva-intel-media-driver xdg-desktop-portal-hyprland xdg-desktop-portal-gtk \
      qt5-qtwayland qt6-qtwayland podman-docker gnome-keyring-pam fprintd-pam iwd
# No third-party repos left in the runtime image
check bash -c '! ls /etc/yum.repos.d/ | grep -Eq "^(lionheartp|washkinazy|mineiro|agaspar|whelanh|scottames|tailscale)"'

# --- Task 3: session plumbing
check test -f /etc/greetd/config.toml
check test -x "$(sed -n 's/^command = "\(.*\)"/\1/p' /etc/greetd/config.toml)"
# the greeter wrapper passes tuigreet the session command, and the wordmark only where it fits
check python3 "$(dirname "$0")/greeter_pty_test.py"
# greetd must run as the user its RPM creates (sysusers), not a made-up one
check getent passwd "$(sed -n 's/^user = "\(.*\)"/\1/p' /etc/greetd/config.toml)"
check grep -q 'd /var/cache/tuigreet 0755 greetd greetd' /usr/lib/tmpfiles.d/fedora-hypr.conf
# session launches via the RPM-owned hyprland.desktop (start-hyprland); we ship no session file of our own
check test -x "$(sed -n 's/^Exec=//p' /usr/share/wayland-sessions/hyprland.desktop)"
check rpm -V hyprland
check test "$(systemctl is-enabled greetd 2>/dev/null)" = enabled
check test "$(systemctl is-enabled getty@tty1 2>/dev/null)" = disabled
check bash -lc 'test "$FH_PATH" = /usr/share/fedora-hypr'
check grep -q 'wifi.backend=iwd' /etc/NetworkManager/conf.d/wifi-backend-iwd.conf
check test "$(systemctl is-enabled iwd 2>/dev/null)" = enabled
check command -v tailscale
check command -v tailscaled
check test "$(systemctl is-enabled tailscaled 2>/dev/null)" = enabled
check test "$(systemctl is-enabled sshd 2>/dev/null)" = disabled
# first boot runs preset-all (empty machine-id); our preset must win over 90-default's "enable sshd"
check test -f /usr/lib/systemd/system-preset/05-fedora-hypr.preset
check grep -q '^disable sshd.service' /usr/lib/systemd/system-preset/05-fedora-hypr.preset
check grep -q '^disable getty@tty1.service' /usr/lib/systemd/system-preset/05-fedora-hypr.preset
# grub-boot-success.timer fails on every login (grub2-set-bootflag can't write bootc's read-only /boot):
# off for every user, no enablement symlink left in /etc for bootc's merge to keep, and our user
# preset beats 90-default-user's "enable" (a preset run must leave it disabled; this container is throwaway)
check test ! -e /etc/systemd/user/timers.target.wants/grub-boot-success.timer
check test ! -L /etc/systemd/user/timers.target.wants/grub-boot-success.timer
check test "$(systemctl --global is-enabled grub-boot-success.timer 2>/dev/null)" = disabled
check grep -q '^disable grub-boot-success.timer' /usr/lib/systemd/user-preset/05-fedora-hypr.preset
# enable it first so the preset has to actively disable it (a no-op or failing preset can't pass)
check bash -c 'systemctl --global enable grub-boot-success.timer >/dev/null 2>&1 && systemctl --global preset grub-boot-success.timer >/dev/null 2>&1 && test "$(systemctl --global is-enabled grub-boot-success.timer 2>/dev/null)" = disabled'
systemctl --global disable grub-boot-success.timer >/dev/null 2>&1 || true
# power key opens the system menu (Hyprland XF86PowerOff bind), not an instant logind poweroff;
# the last HandlePowerKey in the merged config wins, so no later drop-in may override ours
check bash -c 'systemd-analyze cat-config systemd/logind.conf | grep -E "^HandlePowerKey=" | tail -1 | grep -qx HandlePowerKey=ignore'
check grep -qF 'fh.bind("XF86PowerOff", "Power menu", "fh-menu system", { locked = true })' /usr/share/fedora-hypr/default/hypr/bindings/utilities.lua
# systemd-gpt-auto-generator's boot.automount (ESP automount, 120s idle timeout) wraps ostree's /boot bind
# mount; once it idles out and re-triggers, the mount is torn down at shutdown before ostree-finalize-staged
# runs ("Remounting /boot read-write: Invalid argument") and staged bootc upgrades are silently dropped
check test -L /usr/lib/systemd/system/boot.automount
check test "$(readlink /usr/lib/systemd/system/boot.automount)" = /dev/null
check test "$(systemctl is-enabled boot.automount 2>/dev/null)" = masked
# lid: suspend, then hibernate where fh-setup-hibernation made a swap file
bash "$(dirname "$0")/hibernation_test.sh" || fail=1
check grep -q pam_fprintd /etc/pam.d/system-auth
check grep -q 'fingerprint:enabled = true' /etc/skel/.config/hypr/hyprlock.conf
check zsh -lc 'test "$FH_PATH" = /usr/share/fedora-hypr'
# Login shells and uwsm's POSIX profile preload must beat Fedora's nano default.
for shell in bash zsh sh; do
  check env -u EDITOR -u VISUAL "$shell" -lc 'test "$EDITOR" = nvim && test "$VISUAL" = nvim'
done
# An explicitly selected editor still wins in a shell.
check env EDITOR=vi VISUAL=vim bash -lc 'test "$EDITOR" = vi && test "$VISUAL" = vim'
# Desktop services get the same defaults without sourcing a shell profile.
check bash -c 'out=$(env -i PATH=/usr/bin HOME=/nonexistent /usr/lib/systemd/user-environment-generators/30-systemd-environment-d-generator) && eval "$out" && test "$EDITOR" = nvim && test "$VISUAL" = nvim'
# Nautilus + GTK file choosers show hidden files by default (gschema override, compiled in)
check test -f /usr/share/glib-2.0/schemas/10-fedora-hypr.gschema.override
check test "$(gsettings get org.gnome.nautilus.preferences show-hidden-files)" = true
check test "$(gsettings get org.gtk.gtk4.Settings.FileChooser show-hidden)" = true

# --- Task 4: first boot (two units: user creation before greetd, flatpaks once online)
check test "$(systemctl is-enabled fh-first-boot-user 2>/dev/null)" = enabled
check test "$(systemctl is-enabled fh-first-boot-flatpaks 2>/dev/null)" = enabled
check systemd-analyze verify /usr/lib/systemd/system/fh-first-boot-user.service
check systemd-analyze verify /usr/lib/systemd/system/fh-first-boot-flatpaks.service
check grep -q '^Before=greetd.service' /usr/lib/systemd/system/fh-first-boot-user.service
check bash -c '! grep -q network /usr/lib/systemd/system/fh-first-boot-user.service'
check grep -q '^After=network-online.target fh-first-boot-user.service' /usr/lib/systemd/system/fh-first-boot-flatpaks.service
check grep -q '^Restart=on-failure' /usr/lib/systemd/system/fh-first-boot-flatpaks.service
check grep -q '^Type=simple' /usr/lib/systemd/system/fh-first-boot-flatpaks.service
check grep -q '^Type=oneshot' /usr/lib/systemd/system/fh-first-boot-user.service
check bash -c 'FH_USER=testuser fh-first-boot-user && id -nG testuser | grep -qw wheel && test -d /var/home/testuser'
# password is NOT expired (tuigreet cannot run the PAM change conversation); a marker drives fh-setup-password instead
check bash -c '! grep -q "chage" /usr/bin/fh-first-boot-user'
check grep -q -- "--shell /usr/bin/zsh" /usr/bin/fh-first-boot-user
check grep -qF '"${FH_USER:-user}"' /usr/bin/fh-first-boot-user   # generic default account name
check test -x /usr/bin/fh-setup-password
check test -f /var/home/testuser/.local/state/fedora-hypr/password-change-pending
check test "$(stat -c %U /var/home/testuser/.local/state/fedora-hypr/password-change-pending)" = testuser
check grep -q fh-setup-password /usr/bin/fh-first-run
check grep -q fh-setup-password /usr/bin/fh-menu
# time zone: the image ships none (UTC), so fh-first-run prompts via fh-setup-timezone until one is chosen
check test ! -e /etc/localtime
check test -x /usr/bin/fh-setup-timezone
check grep -q fh-setup-timezone /usr/bin/fh-first-run
check grep -q fh-setup-timezone /usr/bin/fh-menu
check test -f /usr/share/zoneinfo/tzdata.zi   # timedatectl itself needs the system bus (booted system only)
# the theme is rendered into the new HOME before any Hyprland session, as that user
check bash -c 'test "$(cat /var/home/testuser/.config/fedora-hypr/current/theme.name)" = tokyo-night'
check test -L /var/home/testuser/.config/fedora-hypr/current/background
check test -f /var/home/testuser/.config/fedora-hypr/current/theme/hyprland.lua
check test "$(stat -c %U /var/home/testuser/.config/fedora-hypr/current/theme.name)" = testuser
check bash -c 'FH_USER=testuser fh-first-boot-user'   # idempotent: second run succeeds
check test -f /etc/sudoers.d/wheel
check bash -c 'FH_USER=testuser2 fh-first-boot-user && test -f /var/lib/fedora-hypr/user.done'
# flatpaks: an empty list succeeds and writes the marker; a failing app leaves no marker
check bash -c 'rm -f /var/lib/fedora-hypr/flatpaks.done; FH_FLATPAKS_LIST=/dev/null fh-first-boot-flatpaks && test -f /var/lib/fedora-hypr/flatpaks.done'
check bash -c 'rm -f /var/lib/fedora-hypr/flatpaks.done; l=$(mktemp); echo org.example.DoesNotExist > "$l"; ! FH_FLATPAKS_LIST=$l fh-first-boot-flatpaks && ! test -f /var/lib/fedora-hypr/flatpaks.done'
# every shipped entry is a reverse-DNS app id flatpak will accept (a typo here only
# surfaces on a real first boot, where the unit then retries forever)
check bash -c '! grep -vE "^\\s*(#|$)|^[A-Za-z][A-Za-z0-9-]*(\\.[A-Za-z0-9_-]+)+$" /usr/share/fedora-hypr/flatpaks.txt'
check grep -qx io.dbeaver.DBeaverCommunity /usr/share/fedora-hypr/flatpaks.txt

# --- Task 5: theme engine
check bash /tests/theme_test.sh
# Wallpapers: awww-daemon, driven by fh-workspace-bg (per-workspace images over the theme's)
check bash /tests/workspace_bg_test.sh

# --- Task 6: default config + skel
# Headless --verify-config needs XDG_RUNTIME_DIR, and runs as an unprivileged user (as a real
# session does): as root, Hyprland 0.57 binds its event socket at "/.socket2.sock" (the instance
# path is empty when verifying) and then segfaults adding it to the event loop verify mode lacks.
verify_as_nobody() {
  local home rt; home=$(mktemp -d) rt=$(mktemp -d)
  cp -r /etc/skel/. "$home"; chown -R nobody "$home" "$rt"; chmod 700 "$rt"
  runuser -u nobody -- env -i PATH=/usr/bin:/usr/sbin HOME="$home" FH_PATH=/usr/share/fedora-hypr \
    XDG_RUNTIME_DIR="$rt" FH_THEME_SKIP_BACKGROUND=1 bash -c "$1"
}
check verify_as_nobody 'fh-theme-set tokyo-night && Hyprland --verify-config'
# a FRESH skel HOME with no theme rendered yet must still load (the theme module is optional)
check verify_as_nobody 'Hyprland --verify-config'
# hypridle/hyprlock only search ~/.config/hypr, so their configs live in skel (users own them)
check test -f /etc/skel/.config/hypr/hypridle.conf
check test -f /etc/skel/.config/hypr/hyprlock.conf
check bash -c '
  export HOME=$(mktemp -d); cp -r /etc/skel/. "$HOME"; export FH_PATH=/usr/share/fedora-hypr
  export XDG_RUNTIME_DIR=$(mktemp -d); chmod 700 "$XDG_RUNTIME_DIR"
  FH_THEME_SKIP_BACKGROUND=1 fh-theme-set tokyo-night
  ! (timeout 2 hypridle 2>&1 | grep -q "No hypridle.conf")'
check bash -c '
  export HOME=$(mktemp -d); cp -r /etc/skel/. "$HOME"; export FH_PATH=/usr/share/fedora-hypr
  export XDG_RUNTIME_DIR=$(mktemp -d); chmod 700 "$XDG_RUNTIME_DIR"
  FH_THEME_SKIP_BACKGROUND=1 fh-theme-set tokyo-night
  ! (timeout 2 hyprlock 2>&1 | grep -q "Could not find config")'
# lock screen shows the battery charge (icon + percent) via fh-battery-percent
check grep -q 'cmd\[update:[0-9]*\] fh-battery-percent' /etc/skel/.config/hypr/hyprlock.conf
check bash -c '
  d=$(mktemp -d); mkdir -p "$d/BAT1"; echo Battery >"$d/BAT1/type"; echo 57 >"$d/BAT1/capacity"
  echo Charging >"$d/BAT1/status"; [[ $(FH_POWER_SUPPLY=$d fh-battery-percent) == "󰂉 57%" ]] || exit 1
  echo Discharging >"$d/BAT1/status"; [[ $(FH_POWER_SUPPLY=$d fh-battery-percent) == "󰁿 57%" ]] || exit 1
  echo 100 >"$d/BAT1/capacity"; echo Full >"$d/BAT1/status"; [[ $(FH_POWER_SUPPLY=$d fh-battery-percent) == "󰂅 100%" ]] || exit 1
  e=$(mktemp -d); [[ -z $(FH_POWER_SUPPLY=$e fh-battery-percent) ]]'
# xdg-terminal-exec maps --app-id/--title/--dir onto alacritty flags via the skel desktop entry
check bash -c '
  export HOME=$(mktemp -d); cp -r /etc/skel/. "$HOME"
  out=$(XTE_DEBUG=1 xdg-terminal-exec --app-id=x -e true 2>&1)
  ! grep -q "has no TerminalArgAppId" <<<"$out" && grep -q -- "--class=x" <<<"$out"'
check bash /tests/binds_test.sh
# Lua config: every theme and toggle, rollback guard, migration of a .conf account (prints its own PASS/FAIL lines)
bash /tests/hypr_lua_test.sh || fail=1
check bash -c '! grep -rli omarchy /usr/share/fedora-hypr /etc/skel /usr/bin/fh-* /usr/libexec/fedora-hypr /usr/lib/systemd/user/fh-* /usr/share/plymouth'
check test -f /usr/share/fedora-hypr/default/mako/core.ini
check grep -q "fedora-hypr/current/theme/alacritty.toml" /etc/skel/.config/alacritty/alacritty.toml
check bash -c 'sed "s|//.*||" /usr/share/fedora-hypr/default/waybar/config.jsonc | jq .'
check bash -c 'sed "s|//.*||" /etc/skel/.config/waybar/config.jsonc | jq .'
check bash -c '! grep -rn "@import \"~" /usr/share/fedora-hypr /etc/skel'
check test -f /etc/skel/.config/walker/themes/fh-default/style.css
# Walker hides "Waiting for elephant..." only on the window of the theme active when it first
# connects, so a theme that leaves the hint visible keeps showing it beside real results.
check python3 -c 'import sys, xml.etree.ElementTree as E; h = [o for o in E.parse(sys.argv[1]).iter("object") if o.get("id") == "ElephantHint"]; sys.exit(not (len(h) == 1 and any(p.get("name") == "visible" and p.text == "false" for p in h[0].findall("property"))))' /etc/skel/.config/walker/themes/fh-default/layout.xml
# the background picker's theme: hint hidden too, one column (see the file), and reachable: from skel, and
# linked by autostart.lua before Walker starts for older accounts
check python3 -c 'import sys, xml.etree.ElementTree as E; d = {o.get("id"): {p.get("name"): p.text for p in o.findall("property")} for o in E.parse(sys.argv[1]).iter("object")}; sys.exit(not (d["ElephantHint"]["visible"] == "false" and d["List"]["max_columns"] == "1"))' /usr/share/fedora-hypr/default/walker/themes/fh-backgrounds/layout.xml
check python3 -c 'import sys, xml.etree.ElementTree as E; ids = {o.get("id") for o in E.parse(sys.argv[1]).iter("object")}; sys.exit(not {"ItemBox", "ItemImage", "ItemText"} <= ids)' /usr/share/fedora-hypr/default/walker/themes/fh-backgrounds/item_menus-fhbackgrounds.xml
check test -f /etc/skel/.config/walker/themes/fh-backgrounds/style.css
check bash -c 'h=$(mktemp -d); c=$(grep -oP "^start\t\Kmkdir -p ~/.config/walker/themes; .*(?=; cd; uwsm-app)" <<<"$1") && HOME=$h sh -c "$c"; test -f $h/.config/walker/themes/fh-backgrounds/style.css && rm $h/.config/walker/themes/fh-backgrounds && ln -s /mine $h/.config/walker/themes/fh-backgrounds && { HOME=$h sh -c "$c"; test "$(readlink $h/.config/walker/themes/fh-backgrounds)" = /mine; }' _ "$(h=$(mktemp -d) && cp -r /etc/skel/. "$h" && HOME=$h FH_PATH=/usr/share/fedora-hypr lua /tests/hypr_autostart.lua)"
check bash -c 'HOME=$(mktemp -d) elephant listproviders 2>/dev/null | grep -q "menus:fhbackgrounds$"'
# fh-window-overview falls back to walker -m windows when the overview cannot start: the
# elephant provider must ship
check test -f /etc/xdg/elephant/providers/windows.so
check grep -q "../fedora-hypr/current/theme/swayosd.css" /etc/skel/.config/swayosd/style.css
check bash -c '! grep -q dbus-update-activation-environment /usr/share/fedora-hypr/default/hypr/autostart.lua'
check grep -q 'hl.exec_cmd("systemctl --user import-environment' /usr/share/fedora-hypr/default/hypr/autostart.lua
# The PAM-unlocked keyring daemon exits after 120 s unless the session runs --start; GNOME's
# autostart entry for it is OnlyShowIn=GNOME;Unity;MATE;, so autostart.lua does it (else apps prompt
# for the password). Evaluated, not grepped: it must run once at Hyprland start, never at config load.
autostart_cmds=$(h=$(mktemp -d) && cp -r /etc/skel/. "$h" && HOME=$h FH_PATH=/usr/share/fedora-hypr lua /tests/hypr_autostart.lua)
check test "$(grep -cxF "$(printf 'start\tgnome-keyring-daemon --start --components=secrets')" <<<"$autostart_cmds")" = 1
check bash -c 'grep -q "^start" <<<"$1" && ! grep -q "^load" <<<"$1"' _ "$autostart_cmds"
check grep -Eq '^-?auth +optional +pam_gnome_keyring.so' /etc/pam.d/greetd
check grep -Eq '^-?session +optional +pam_gnome_keyring.so auto_start' /etc/pam.d/greetd
check test -f /usr/lib64/security/pam_gnome_keyring.so
check grep -q -- '--dmenu --maxheight "$menu_height" --minheight "$menu_height"' /usr/bin/fh-menu-keybindings
# `hyprctl binds` does not say what a Lua bind runs (0.57: `HL.Dispatcher(exec_cmd)` + an opaque
# arg); the menu recovers it by evaluating hyprland.lua with the standalone interpreter
check command -v lua
check bash -c 'grep -q "command -v lua" /usr/bin/fh-menu-keybindings && grep -q "__fh_dispatcher" /usr/bin/fh-menu-keybindings'
# ...behaviourally, against 0.57's real output: picking "Terminal" runs its command, not
# `dispatch HL.Dispatcher(exec_cmd) 14`; description-less Lua binds (lid switch) stay hidden
menu_keys() {  # menu_keys <description to pick> [--print]; prints the menu (--print) or what it dispatched
  local t; t=$(mktemp -d); mkdir -p "$t/h" "$t/rt"; cp -r /etc/skel/. "$t/h"; : >"$t/dispatch"
  env PATH=/tests/fixtures/menu-keybindings-stubs:$PATH HOME="$t/h" XDG_RUNTIME_DIR="$t/rt" \
    XDG_CACHE_HOME="$t/cache" STUB_DIR="$t" PICK="$1" fh-menu-keybindings ${2:+"$2"} && cat "$t/dispatch"
}
menu_runs_terminal() { menu_keys Terminal | grep -qF 'hl.dsp.exec_cmd("uwsm-app -- alacritty'; }
menu_lists_lua_binds() {
  local out; out=$(menu_keys - --print) || return 1
  grep -q '→ Volume up$' <<<"$out" && ! grep -qE 'Lid Switch|HL\.Dispatcher|function: 0x' <<<"$out"
}
check menu_runs_terminal
check menu_lists_lua_binds
# its cache is keyed on the Lua sources too: `hyprctl binds` names no command, so a command-only edit
check grep -qF '"$HOME"/.config/hypr/*.lua' /usr/bin/fh-menu-keybindings
check grep -q 'FH_PATH:=/usr/share/fedora-hypr' /usr/bin/fh-hyprland-toggle
check bash -c 'grep -q fh-theme-set-gnome /usr/bin/fh-theme-set && grep -q fh-restart-btop /usr/bin/fh-theme-set'
check test -f /usr/share/fedora-hypr/themes/white/light.mode
check grep -q fh-setup-fingerprint /usr/bin/fh-menu

# --- Task 7: helper scripts
check bash /tests/scripts_test.sh
check grep -q 'hl.exec_cmd(fh.launch("fh-workspace-bg watch"))' /usr/share/fedora-hypr/default/hypr/autostart.lua
check bash -c '! grep -rq swaybg /usr/bin/fh-* /usr/share/fedora-hypr/default /etc/skel'
check grep -q 'hl.exec_cmd(fh.launch("elephant"))' /usr/share/fedora-hypr/default/hypr/autostart.lua

# --- Screensaver: tte (terminaltexteffects) terminal screensaver
check command -v tte fh-launch-screensaver fh-screensaver fh-toggle-screensaver fh-branding-screensaver
check bash -c 'tte --version'
check test -s /usr/share/fedora-hypr/logo.txt
check bash -c '! grep -qi omarchy /usr/share/fedora-hypr/logo.txt'
check test -f /etc/skel/.config/fedora-hypr/branding/screensaver.txt
check bash -c 'diff -q /usr/share/fedora-hypr/logo.txt /etc/skel/.config/fedora-hypr/branding/screensaver.txt'
check grep -q fh-launch-screensaver /etc/skel/.config/hypr/hypridle.conf
check grep -q 'org.fedorahypr.screensaver' /usr/share/fedora-hypr/default/hypr/apps/screensaver.lua
check grep -q 'default/hypr/apps", "default.hypr.apps"' /usr/share/fedora-hypr/default/hypr/apps.lua   # loads every apps/*.lua
check test -f /usr/share/fedora-hypr/default/alacritty/screensaver.toml
check grep -q -- '--config-file /usr/share/fedora-hypr/default/alacritty/screensaver.toml' /usr/bin/fh-launch-screensaver
check grep -q 'pkill -f org.fedorahypr.screensaver' /usr/bin/fh-system-lock
check grep -q fh-toggle-screensaver /usr/bin/fh-menu
check grep -q fh-branding-screensaver /usr/bin/fh-menu
# tte can render the shipped logo without a tty (frame-rate 0 = no throttling, "print"
# reveals the whole canvas and exits) -- a real behavioural check, not just --version
check bash -c 'timeout 10 tte -i /usr/share/fedora-hypr/logo.txt --frame-rate 0 --no-eol print --final-gradient-stops ffffff </dev/null | grep -q .'
# the wallpaper scene (screensaver/ crate): renders, is animated, and bows out (2) without Alacritty
check command -v fedora-hypr-screensaver
scene_moves() {
  local t; t=$(mktemp -d)
  fedora-hypr-screensaver --dump "$t/a.ppm" --at 1 --seed 1 && fedora-hypr-screensaver --dump "$t/b.ppm" --at 2 --seed 1 &&
    [[ $(head -c 11 "$t/a.ppm" | tr '\n' ' ') == "P6 640 400 " ]] && ! cmp -s "$t/a.ppm" "$t/b.ppm"
}
check scene_moves
check bash -c 'fedora-hypr-screensaver </dev/null >/dev/null 2>&1; test $? -eq 2'
# in a fake Alacritty: sizes the cells, ends on a key, and leaves the terminal as it was
check python3 /tests/screensaver_pty_test.py
# fh-screensaver's rotation, with stubs: the scene gets its turn, tte its own, and tte steps in when
# the scene cannot run
screensaver_plays() {  # screensaver_plays <scene exit status> <SCENE_ODDS>; prints what was played
  local t; t=$(mktemp -d); mkdir "$t/bin"
  printf '#!/bin/bash\necho scene >>%s/log; exit %s\n' "$t" "$1" >"$t/bin/fedora-hypr-screensaver"
  printf '#!/bin/bash\necho tte >>%s/log\n' "$t" >"$t/bin/tte"
  printf '%s\n' '#!/bin/bash' '[[ $1 != activewindow ]] || echo "{\"class\":\"org.fedorahypr.screensaver\"}"' >"$t/bin/hyprctl"
  printf '#!/bin/bash\n' >"$t/bin/pkill"
  chmod +x "$t"/bin/*
  sed "s/^SCENE_ODDS=.*/SCENE_ODDS=$2/" /usr/bin/fh-screensaver >"$t/fhs"
  # stdin stays open and silent, like an idle keyboard
  PATH=$t/bin:$PATH HOME=$t timeout 4 bash "$t/fhs" < <(sleep 5) >/dev/null 2>&1
  sort -u "$t/log" | paste -sd' '
}
check test "$(screensaver_plays 0 1)" = scene
check test "$(screensaver_plays 2 1)" = "scene tte"
check test "$(screensaver_plays 0 999999)" = tte

# --- Rust binaries (rust-build stage) + direnv + podman socket for waybar-docker
check command -v wsx
check command -v waybar-docker
check command -v direnv
# wsx creates its state dir under HOME on start; root's HOME in the build container is not writable that way
check bash -c 'HOME=$(mktemp -d) wsx --version'
# no socket in the build container: waybar-docker must still emit a JSON module payload and exit 0
check bash -c 'DOCKER_HOST=unix:///nonexistent timeout 10 waybar-docker | jq -e .class'
# The window overview (overview/ crate): fh-window-overview runs it.
check command -v fedora-hypr-overview
check grep -q '^fedora-hypr-overview "\$@"' /usr/bin/fh-window-overview
check bash -c 'fedora-hypr-overview --help | grep -q -- --close'
check bash -c 'fedora-hypr-overview --help | grep -q -- --workspace'
# everything it dlopens (EGL/GLES/wayland-egl/gbm, libwayland for the shared connection) and its font
for l in libEGL.so.1 libGLESv2.so.2 libwayland-egl.so.1 libgbm.so.1 libwayland-client.so.0; do
  check bash -c "ldconfig -p | grep -q '$l '"
done
check bash -c 'test -f "$(fc-match -f %{file} sans:bold)"'
# the layout of a fixture desktop (two monitors, one rotated, a named and a special workspace, an
# unmapped client, a disabled monitor): sections in order, every tile on its monitor
ovl=$(timeout 10 fedora-hypr-overview --dump-layout /tests/fixtures/overview 2>/dev/null)
check jq -e '[.[].monitor] == ["eDP-1", "DP-2"]' <<<"$ovl"
check jq -e '[.[1].sections[].label] == ["10", "mail", "scratch (special)"] and ([.[0].sections[].active] == [false, true])' <<<"$ovl"
check jq -e '[.[].sections[].windows[].address] | sort == ["0xa1","0xa2","0xa3","0xa4","0xa5","0xa6"]' <<<"$ovl"
check jq -e '{"eDP-1": [1600, 1000], "DP-2": [1440, 2560]} as $s | all(.[]; .monitor as $m | all(.sections[].windows[].tile; .[0] >= 0 and .[1] >= 0 and .[0] + .[2] <= $s[$m][0] and .[1] + .[3] <= $s[$m][1]))' <<<"$ovl"
# --workspace (the swipe down): only the focused monitor (eDP-1) and its active workspace 3,
# whichever side of --dump-layout the flag is on
ovw=$(timeout 10 fedora-hypr-overview --workspace --dump-layout /tests/fixtures/overview 2>/dev/null)
check jq -e '[.[].monitor] == ["eDP-1"] and [.[0].sections[] | {label, active}] == [{"label": "3", "active": true}]' <<<"$ovw"
check jq -e '[.[].sections[].windows[].address] == ["0xa2","0xa3"]' <<<"$ovw"
check bash -c 'cmp <(timeout 10 fedora-hypr-overview --dump-layout /tests/fixtures/overview --workspace) <(printf "%s\n" "$1")' _ "$ovw"
# no compositor: it exits 2 (fh-window-overview then falls back to Walker); --close with nothing open is a no-op
check bash -c 'rt=$(mktemp -d); env -u WAYLAND_DISPLAY -u HYPRLAND_INSTANCE_SIGNATURE XDG_RUNTIME_DIR=$rt timeout 10 fedora-hypr-overview; test $? -eq 2'
check bash -c 'rt=$(mktemp -d); env -u WAYLAND_DISPLAY XDG_RUNTIME_DIR=$rt timeout 10 fedora-hypr-overview --close'
# a running overview is closed by the next invocation: a stand-in that holds the instance lock and
# listens on the socket gets "close" (and keeps its socket: only the lock holder may unlink it)
check bash -c 'rt=$(mktemp -d); export XDG_RUNTIME_DIR=$rt HYPRLAND_INSTANCE_SIGNATURE=t; s=$rt/fedora-hypr-overview-t.sock; timeout 5 python3 -c "import fcntl,os,socket,sys; f=open(sys.argv[1][:-5]+\".lock\",\"w\"); fcntl.flock(f,fcntl.LOCK_EX); l=socket.socket(socket.AF_UNIX); l.bind(sys.argv[1]); l.listen(); c,_=l.accept(); sys.exit(0 if c.recv(16).startswith(b\"close\") and os.path.exists(sys.argv[1]) else 1)" $s & sleep 0.5; timeout 5 fedora-hypr-overview && wait $!'
# Session env via uwsm's shell preloader (/usr/share/uwsm/env, found through XDG_DATA_DIRS):
# ~/.local/bin on PATH for Waybar's custom modules, DOCKER_HOST with a real runtime dir.
# environment.d must NOT carry either: it cannot expand $HOME/${XDG_RUNTIME_DIR}.
check test -f /usr/share/uwsm/env
check sh -n /usr/share/uwsm/env
check grep -q XDG_DATA_DIRS /usr/libexec/uwsm/prepare-env.sh
check bash -c '! grep -qE "^(DOCKER_HOST|PATH)=" /etc/environment.d/50-fedora-hypr.conf'
check bash -c 'env -i HOME=/h XDG_RUNTIME_DIR=/run/user/1000 PATH=/usr/bin sh -c ". /usr/share/uwsm/env; test \"\$PATH\" = /h/.local/bin:/usr/bin && test \"\$DOCKER_HOST\" = unix:///run/user/1000/podman/podman.sock"'
# idempotent: sourcing twice does not duplicate ~/.local/bin
check bash -c 'env -i HOME=/h XDG_RUNTIME_DIR=/r PATH=/usr/bin sh -c ". /usr/share/uwsm/env; . /usr/share/uwsm/env; test \"\$PATH\" = /h/.local/bin:/usr/bin"'
check test -f /usr/lib/systemd/user/podman.socket
# podman-docker prints an "Emulate Docker CLI" banner on every docker call unless this file exists
check test -f /etc/containers/nodocker
check grep -q 'hl.exec_cmd("systemctl --user start podman.socket")' /usr/share/fedora-hypr/default/hypr/autostart.lua
# docker-compose ships the Compose v2 plugin where `podman compose` (and thus `docker compose`
# via the podman-docker shim) looks for an external provider. Probe the plugin directly:
# `podman compose` itself fails under CI's rootful nested podman (passes rootless).
check test -x /usr/libexec/docker/cli-plugins/docker-compose
check bash -c '/usr/libexec/docker/cli-plugins/docker-compose version | grep -q "^Docker Compose version"'
# postgres client tools only: no local server (databases run in containers)
for b in psql pg_dump pg_dumpall pg_restore; do
  check bash -c "$b --version | grep -q '(PostgreSQL)'"
done
check bash -c '! rpm -q postgresql-server'
# ngrok: pinned binary from the ngrok-fetch stage (Containerfile)
check bash -c "ngrok version | grep -q '^ngrok version 3\\.'"
# tether (iPhone bridge): pinned release RPM from the tether-fetch stage (Containerfile)
check rpm -V tether
for b in tether tetherd tether-gtk tether-dialog tether-native-host; do check command -v "$b"; done
check rpm -q bluez-obexd
check test "$(systemctl --global is-enabled tetherd.service 2>/dev/null)" = enabled
# --global enable starts it in the greeter's (and root's) user manager too, whose tetherd then holds
# 5134/tcp and makes the login user's fail; the drop-in limits it to regular users
check bash -c 'systemctl --global cat tetherd.service | grep -qx "ConditionUser=!@system"'
check bash -c '! setpriv --reuid=greetd --regid=greetd --clear-groups systemd-analyze condition "ConditionUser=!@system" >/dev/null 2>&1'
check bash -c '! systemd-analyze condition "ConditionUser=!@system" >/dev/null 2>&1'
check bash -c 'setpriv --reuid=1000 --regid=1000 --clear-groups systemd-analyze condition "ConditionUser=!@system" >/dev/null 2>&1'
check test "$(systemctl is-enabled tether-btclass@hci0.service 2>/dev/null)" = enabled
# ANCS needs bluetoothd --experimental; the drop-in's ExecStart must be the last one and exist
check bash -c 'systemctl cat bluetooth.service | grep "^ExecStart=." | tail -1 | grep -qx "ExecStart=/usr/libexec/bluetooth/bluetoothd --experimental"'
check test -x /usr/libexec/bluetooth/bluetoothd
check firewall-offline-cmd --zone=public --query-service=tether
check firewall-offline-cmd --zone=public --query-service=mdns
check test "$(firewall-offline-cmd --get-default-zone)" = public
# Mousehop (Mac input sharing): opt-in, so installed and allowed but never enabled by the image
check bash -c 'mousehop --version | grep -q "0\.17\.1"'
check bash -c 'libs=$(ldd /usr/bin/mousehop) && ! grep -q "not found" <<<"$libs"'
check env XDG_RUNTIME_DIR=/tmp systemd-analyze verify --user /usr/lib/systemd/user/mousehop.service
check bash -c 'systemctl --global preset mousehop.service; test "$(systemctl --global is-enabled mousehop.service)" = disabled'
check grep -qx 'ConditionUser=!@system' /usr/lib/systemd/user/mousehop.service
check firewall-offline-cmd --zone=public --query-service=mousehop
# fedora-hypr-trackpad (trackpad-bridge/ crate): the Mac runs it over SSH. 334 is BTN_TOOL_TRIPLETAP
check bash -c 'printf "a 1\nt 1,.4,.5 2,.5,.5 3,.6,.5\n" | XDG_RUNTIME_DIR=$(mktemp -d) fedora-hypr-trackpad --dry-run | grep -qx "1 334 1"'
check bash -c 'd=$(mktemp -d); printf "a 1\n" | XDG_RUNTIME_DIR=$d fedora-hypr-trackpad --dry-run && test -z "$(ls -A "$d")"'
# fh-mousehop-status (Waybar custom/mousehop): $1 = exit status of `systemctl is-active`, $2 = PID in the state file
mousehop_status() {
  local d; d=$(mktemp -d)
  printf '#!/bin/sh\nexit %s\n' "$1" > "$d/systemctl"; chmod +x "$d/systemctl"
  if [ -n "${2:-}" ]; then echo "$2" > "$d/fedora-hypr-trackpad.active"; fi
  PATH=$d:$PATH XDG_RUNTIME_DIR=$d fh-mousehop-status 2>/dev/null | jq -rc '[.text != "", .class // "", .tooltip // ""] | join("|")'
  rm -rf "$d"
}
check test "$(mousehop_status 3)" = "false||"
check test "$(mousehop_status 3 $$)" = "false||"
check test "$(mousehop_status 0)" = "true|running|Mousehop is running"
check test "$(mousehop_status 0 $$)" = "true|active|Controlled by another computer"
# a receiver that was killed leaves its file behind; 4194305 is above the largest possible PID
check test "$(mousehop_status 0 4194305)" = "true|running|Mousehop is running"
check bash -c 'sed "s|//.*||" /usr/share/fedora-hypr/default/waybar/config.jsonc | jq -e ".\"custom/mousehop\" | .signal == 11 and .interval == 5 and .exec == \"fh-mousehop-status\""'
check grep -q '"custom/mousehop"\]' /usr/share/fedora-hypr/default/waybar/config.jsonc
# keep the phone's audio on the phone: exactly one system file may set bluez5.roles
check test "$(grep -rl 'bluez5.roles' /usr/share/wireplumber /etc/wireplumber 2>/dev/null | wc -l)" = 1
check grep -q 'bluez5.roles = \[ a2dp_source bap_source hfp_ag \]' /usr/share/wireplumber/wireplumber.conf.d/51-fedora-hypr-no-phone-audio.conf

# --- TUI launchers: Omarchy's stock "Docker"/"Disk Usage" app-launcher entries. Its
# install/packaging/tuis.sh wrote them into ~/.local/share/applications at install time
# via omarchy-tui-install; here they ship in skel. Icons are image-owned because Icon=
# takes an absolute path or an icon-theme name, never ~, and skel cannot know the home.
A=/etc/skel/.local/share/applications
check test -f "$A/Docker.desktop"
check test -f "$A/Disk Usage.desktop"
check command -v lazydocker
check grep -qx 'Exec=xdg-terminal-exec --app-id=TUI.tile -e lazydocker' "$A/Docker.desktop"
check grep -q "^Exec=xdg-terminal-exec --app-id=TUI.float -e bash -c 'dust -r; read -n 1 -s'$" "$A/Disk Usage.desktop"
check grep -qx 'Icon=/usr/share/fedora-hypr/icons/Docker.png' "$A/Docker.desktop"
# every absolute Icon= in skel entries resolves inside the image (name-style Icon=Alacritty is skipped)
check bash -c 'for f in /etc/skel/.local/share/applications/*.desktop; do i=$(sed -n "s/^Icon=//p" "$f"); [[ $i == /* ]] || continue; test -f "$i" || exit 1; done'
check bash -c 'magick identify /usr/share/fedora-hypr/icons/Docker.png "/usr/share/fedora-hypr/icons/Disk Usage.png"'
check grep -q 'TUI.float' /usr/share/fedora-hypr/default/hypr/apps/system.lua   # float style gets the floating tag
# fh-tui-install/remove (ported omarchy-tui-install/remove): 4-arg form with a local icon path
# writes an executable entry using that path as-is; remove deletes the entry
check bash -c 'H=$(mktemp -d); D="$H/.local/share/applications"; HOME=$H fh-tui-install "My TUI" btop float /usr/share/fedora-hypr/icons/Docker.png && test -x "$D/My TUI.desktop" && grep -qx "Exec=xdg-terminal-exec --app-id=TUI.float -e btop" "$D/My TUI.desktop" && grep -qx "Icon=/usr/share/fedora-hypr/icons/Docker.png" "$D/My TUI.desktop" && grep -qx "Name=My TUI" "$D/My TUI.desktop" && HOME=$H fh-tui-remove "My TUI" && test ! -e "$D/My TUI.desktop"'
# tile style; an icon living in the user icon dir is removed along with the entry
check bash -c 'H=$(mktemp -d); I="$H/.local/share/applications/icons"; mkdir -p "$I"; cp /usr/share/fedora-hypr/icons/Docker.png "$I/X.png"; HOME=$H fh-tui-install X btop tile "$I/X.png" && grep -qx "Exec=xdg-terminal-exec --app-id=TUI.tile -e btop" "$H/.local/share/applications/X.desktop" && HOME=$H fh-tui-remove X && test ! -e "$I/X.png" && test ! -e "$H/.local/share/applications/X.desktop"'
# missing args are an error, not a half-written entry
check bash -c 'H=$(mktemp -d); ! HOME=$H fh-tui-install "" btop tile /usr/share/fedora-hypr/icons/Docker.png && test ! -e "$H/.local/share/applications/.desktop"'
check bash -c 'H=$(mktemp -d); ! HOME=$H fh-tui-remove </dev/null'   # nothing to remove -> exit 1

# --- Updates: fh-update-available (Waybar custom/update indicator, no host bootc deployment here)
check command -v fh-update-available skopeo
check grep -q '"custom/update"' /usr/share/fedora-hypr/default/waybar/config.jsonc
# no bootc host in the build/check container: bootc status is unavailable, so the script must never
# print a false positive here — exit 1, empty stdout
check bash -c '[ -z "$(fh-update-available)" ]'
check bash -c 'fh-update-available; test $? -eq 1'
# behavioral, with stub sudo/skopeo on PATH (tests/fixtures/update-stubs; $t/rt holds the cache).
# Waybar polls straight after resume, before Wi-Fi is back: a registry failure must be retried, and a
# failure that outlasts the retries must not be cached as "none" (that hid a real update for a week).
upd='t=$(mktemp -d); mkdir -p $t/bin $t/rt; cp /tests/fixtures/update-stubs/* $t/bin/
run() { env PATH=$t/bin:$PATH STUB_DIR=$t XDG_RUNTIME_DIR=$t/rt FH_UPDATE_NET_WAIT=3 FH_UPDATE_RETRY_DELAY=1 "$@" fh-update-available; }
uncached() { out=$(run "$@"); test $? -eq 1 && test -z "$out" && test ! -e $t/rt/fh-update-available; }'
check bash -c "$upd"'; test "$(run)" = available && grep -q " available$" $t/rt/fh-update-available'
check bash -c "$upd"'; grep -qx -- "--command-timeout 3s inspect --no-tags docker://ghcr.io/x/y:44" <(run >/dev/null; cat $t/args)'
check bash -c "$upd"'; out=$(run DIGEST=sha256:old); test $? -eq 1 && test -z "$out" && grep -q " none$" $t/rt/fh-update-available'
check bash -c "$upd"'; test "$(run STAGED={})" = staged && test ! -e $t/n'   # staged: no registry needed
# a fresh cached answer is reused without asking the registry again
check bash -c "$upd"'; run >/dev/null; test "$(run DIGEST=sha256:old)" = available && test "$(cat $t/n)" = 1'
# offline for two attempts, back on the third: still finds the update
check bash -c "$upd"'; test "$(run FAILS=2)" = available && test "$(cat $t/n)" = 3'
# failures: exit 1, nothing printed, nothing cached, so the next poll asks again
check bash -c "$upd"'; uncached FAILS=99'
check bash -c "$upd"'; uncached DIGEST='                        # registry answered without a digest
check bash -c "$upd"'; uncached SUDO_FAIL=1'
check bash -c "$upd"'; uncached STATUS_JSON="not json"'
check bash -c "$upd"'; uncached STATUS_JSON="{\"status\":{\"booted\":null}}"'
# the retry budget is a hard cap: FH_UPDATE_NET_WAIT=3 with a registry that never answers
check bash -c "$upd"'; s=$SECONDS; uncached FAILS=99; test $((SECONDS - s)) -le 4'
# garbage tuning values fall back to the defaults instead of breaking the arithmetic
check bash -c "$upd"'; test "$(run FH_UPDATE_NET_WAIT=x FH_UPDATE_RETRY_DELAY=-1)" = available'
# booted from local containers-storage: no registry to ask, no retry loop
check bash -c "$upd"'; out=$(run TRANSPORT=containers-storage); test $? -eq 1 && test -z "$out" && test ! -e $t/n'
# scoped sudoers rule: %wheel gets passwordless sudo for exactly this bootc status invocation
check visudo -cf /etc/sudoers.d/zz-fh-update-available
check test "$(stat -c %a /etc/sudoers.d/zz-fh-update-available)" = 440
check grep -qF '/usr/sbin/bootc status --format json' /etc/sudoers.d/zz-fh-update-available
# behavioral: sudo applies the LAST matching rule, so a later %wheel ALL rule (sudoers.d/wheel)
# silently overrides NOPASSWD. Run the real command as a wheel user (not sudo -l: listpw=any skips
# the password whenever any entry is NOPASSWD) and require bootc's JSON, not merely "sudo didn't say
# password": a missing binary would pass that. bootc status answers even in this container. LC_ALL=C
# pins sudo's messages to English for the negative matches.
check bash -c 'runuser -u testuser -- env LC_ALL=C sudo -n /usr/sbin/bootc status --format json | jq -e ".kind == \"BootcHost\"" >/dev/null'
check bash -c 'runuser -u testuser -- env LC_ALL=C sudo -n /usr/sbin/bootc status 2>&1 >/dev/null | grep -q "password is required"'
# and only wheel: a user outside it gets nothing from the rule
check bash -c 'runuser -u nobody -- env LC_ALL=C sudo -n /usr/sbin/bootc status --format json 2>&1 >/dev/null | grep -q "password is required"'

# --- GRUB drop-in (gfxterm + hidden menu)
check test -f /usr/lib/bootupd/grub2-static/configs.d/05_terminal.cfg
check grep -q "terminal_output gfxterm" /usr/lib/bootupd/grub2-static/configs.d/05_terminal.cfg

# --- Boot splash: Plymouth hypedora theme, selected, inside the initramfs, kargs
T=/usr/share/plymouth/themes/hypedora
for f in hypedora.plymouth hypedora.script logo.png progress_bar.png progress_box.png entry.png bullet.png lock.png; do
  check test -f "$T/$f"
done
check rpm -q plymouth-plugin-script
check test -f /usr/lib64/plymouth/script.so   # ModuleName=script needs the plugin
check grep -q '^ModuleName=script' "$T/hypedora.plymouth"
check grep -q "^ScriptFile=$T/hypedora.script" "$T/hypedora.plymouth"
check bash -c 'fc-list | grep -qi cantarell'   # Font= in hypedora.plymouth
check test "$(plymouth-set-default-theme)" = hypedora
check bash -c 'plymouth-set-default-theme --list | grep -qx hypedora'
check grep -q '^Theme=hypedora' /etc/plymouth/plymouthd.conf
# the logo is the upstream-style wordmark: same height, wider (8 letters); regenerate with tools/gen-plymouth-logo.py
check bash -c 'read -r w h < <(magick identify -format "%w %h" /usr/share/plymouth/themes/hypedora/logo.png); test "$h" = 188 && test "$w" -gt 800'
# ported theme script carries the third-party attribution line and nothing naming the source
check grep -q "^# Adapted from third-party MIT-licensed code; see LICENSE-THIRD-PARTY" /usr/share/plymouth/themes/hypedora/hypedora.script
# theme is inside the shipped initramfs (rebuilt by build/15-initramfs.sh)
check bash -c 'KVER=$(ls /usr/lib/modules | head -1); lsinitrd "/usr/lib/modules/$KVER/initramfs.img" | grep -q hypedora/logo.png'
check bash -c 'KVER=$(ls /usr/lib/modules | head -1); lsinitrd "/usr/lib/modules/$KVER/initramfs.img" | grep -q lib64/plymouth/script.so'
check bash -c 'KVER=$(ls /usr/lib/modules | head -1); lsinitrd "/usr/lib/modules/$KVER/initramfs.img" | sed -n "/^dracut modules:/,/^====/p" | grep -qx ostree'
# An update needs the old and the new kernel + initramfs in /boot at once, and an installed /boot can be 510 MB
check bash -c 'cd /usr/lib/modules/*/ && (( $(cat vmlinuz initramfs.img | wc -c) < 200000000 ))'
check bash -c 'l=$(lsinitrd /usr/lib/modules/*/initramfs.img) && ! grep -qE "firmware/nvidia|/nouveau\.ko|/nova[-_]" <<<"$l"'
check bash -c 'l=$(lsinitrd /usr/lib/modules/*/initramfs.img) && grep -q firmware/amdgpu <<<"$l" && grep -q /amdgpu.ko <<<"$l"'
check bash -c 'ls /usr/lib/modules/*/kernel/drivers/gpu/drm/nouveau/nouveau.ko*'   # still loadable after boot
check test ! -e /var/roothome   # dracut helper dir removed again (lint: nothing under /var)
check test ! -e /ctx            # build/ COPY removed again after 20-services.sh
# kernel args: bootc applies kargs.d at install and reconciles the diff on upgrade
check test -f /usr/lib/bootc/kargs.d/10-fedora-hypr.toml
check python3 -c 'import tomllib; k = tomllib.load(open("/usr/lib/bootc/kargs.d/10-fedora-hypr.toml", "rb"))["kargs"]; assert "quiet" in k and "splash" in k'

exit $fail
