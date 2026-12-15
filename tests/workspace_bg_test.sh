#!/usr/bin/env bash
# Runs inside the built image. fh-workspace-bg against stub hyprctl/awww (fixtures/workspace-bg-stubs).
set -uo pipefail
fail=0
check() { if "$@" >/dev/null 2>&1; then echo "PASS $*"; else echo "FAIL $*"; fail=1; fi; }

t=$(mktemp -d)
export STUB_DIR=$t HOME=$t/home XDG_RUNTIME_DIR=$t/rt WAYLAND_DISPLAY=stub HYPRLAND_INSTANCE_SIGNATURE=stub
export PATH=$(dirname "$(readlink -f "$0")")/fixtures/workspace-bg-stubs:$PATH
store=$HOME/.config/fedora-hypr/workspace-backgrounds
link=$HOME/.config/fedora-hypr/current/background
mkdir -p "$HOME" "$XDG_RUNTIME_DIR/hypr/stub"
echo 1 >"$t/ws1"; echo 2 >"$t/ws2"
magick -size 8x8 xc:red "$t/my red.png"; magick -size 8x8 xc:blue "$t/blue.png"
shown() { cat "$t/shown/$1"; }

# no images of their own: every monitor shows the theme's
fh-theme-set tokyo-night >/dev/null 2>&1
theme=$(readlink -f "$link")
check test -f "$theme"
check test "$(shown eDP-1) $(shown DP-2)" = "$theme $theme"

# one for the current workspace: only its monitor changes; it is a copy
check fh-workspace-bg set "$t/my red.png"
check cmp "$t/my red.png" "$store/ws-1"
check test "$(shown eDP-1) $(shown DP-2)" = "$store/ws-1 $theme"
# an unchanged picture is not sent again
: >"$t/log"; check fh-workspace-bg apply; check test ! -s "$t/log"
# back and forth
echo 3 >"$t/ws1"; fh-workspace-bg apply; check test "$(shown eDP-1)" = "$theme"
echo 1 >"$t/ws1"; fh-workspace-bg apply; check test "$(shown eDP-1)" = "$store/ws-1"

# a theme switch changes the others only
fh-theme-set nord >/dev/null 2>&1
check test "$(shown eDP-1) $(shown DP-2)" = "$store/ws-1 $(readlink -f "$link")"
check cmp "$t/my red.png" "$store/ws-1"

# named workspaces, also awkward ones, stay inside the store
check fh-workspace-bg set "../a b" "$t/blue.png"
check test -f "$store/ws-..%2Fa%20b"
echo "../a b" >"$t/ws2"; fh-workspace-bg apply; check test "$(shown DP-2)" = "$store/ws-..%2Fa%20b"
check test "$(fh-workspace-bg list | sort)" = "$(printf '%s\n' '../a b' 1 | sort)"

# bad input changes nothing
echo text >"$t/not.png"
check bash -c "! fh-workspace-bg set 4 '$t/not.png'"
check bash -c "! fh-workspace-bg set 4 '$t/missing.png'"
check bash -c "! fh-workspace-bg set '' '$t/blue.png'"
check bash -c '! fh-workspace-bg bogus'
check test "$(fh-workspace-bg list | wc -l)" = 2

check fh-workspace-bg clear "../a b"
check test "$(shown DP-2)" = "$(readlink -f "$link")"
# neither the workspace nor the theme has one: black
rm "$link"; fh-workspace-bg apply; check grep -qx "clear DP-2" "$t/log"
# no session (first boot): a quiet no-op
check env -u WAYLAND_DISPLAY fh-workspace-bg apply

# watch: applies at start, then on a workspace event, and ignores the rest
: >"$t/log"
mkfifo "$t/ev"
socat -u "OPEN:$t/ev" "UNIX-LISTEN:$XDG_RUNTIME_DIR/hypr/stub/.socket2.sock" & sp=$!
exec 8>"$t/ev"
for _ in {1..30}; do [[ -S $XDG_RUNTIME_DIR/hypr/stub/.socket2.sock ]] && break; sleep 0.1; done
timeout 20 fh-workspace-bg watch & wp=$!
logged() { for _ in {1..30}; do grep -qxF "$1" "$t/log" && return 0; sleep 0.1; done; return 1; }
check logged "img eDP-1 $store/ws-1"
fh-workspace-bg set 5 "$t/blue.png"; sleep 1; : >"$t/log"
echo 5 >"$t/ws1"
echo 'activewindow>>foo,bar' >&8; sleep 0.5; check test ! -s "$t/log"
echo 'workspacev2>>5,5' >&8; check logged "img eDP-1 $store/ws-5"
exec 8>&-; kill "$sp" 2>/dev/null; wait "$wp"; check test $? -eq 0   # ends with the compositor
rm -rf "$t"
exit $fail
