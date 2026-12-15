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

# a compositor that doesn't answer is an error, not "nothing to do"
check env HYPRCTL_FAIL=1 bash -c '! fh-workspace-bg apply'
# a daemon that never answers: gives up in seconds (it holds the lock meanwhile)
check env AWWW_HANG=1 bash -c 's=$SECONDS; ! fh-workspace-bg apply && ((SECONDS - s <= 8))'

# the picker: offers the theme's images (they live under ~/.config) but no hidden ones, and applies the choice
fh-theme-set nord >/dev/null 2>&1
pic=$(basename "$(readlink -f "$link")")
mkdir -p "$HOME/Wallpapers/.hidden"; cp "$t/blue.png" "$HOME/Wallpapers/"; cp "$t/blue.png" "$HOME/Wallpapers/.hidden/no.png"
cp "$t/not.png" "$HOME/Wallpapers/broken.png"; cp "$t/blue.png" "$HOME/Wallpapers/it's \$(x).png"
list=$XDG_RUNTIME_DIR/fedora-hypr-backgrounds-stub.json
icon() { jq -r --arg t "$1" '.[] | select(.Text == $t) | .Icon' "$list"; }
PICK=$pic fh-workspace-bg menu
check grep -qxF "$pic" "$t/offered"
check grep -q -- "-m menus:fhbackgrounds -t fh-backgrounds" "$t/walker-args"
# thumbnails: complete images of one size; none for a file that is no image; remade when the image changes
check test "$(magick identify -format '%m %wx%h' "$(icon "$pic")")" = "JPEG 352x220"
check test -z "$(icon broken.png)"
before=$(icon blue.png); magick -size 9x9 xc:green "$HOME/Wallpapers/blue.png"; PICK= fh-workspace-bg menu
check bash -c '[[ -s $1 && -s $2 && $1 != "$2" ]]' _ "$before" "$(icon blue.png)"
cp "$t/blue.png" "$HOME/Wallpapers/blue.png"
thumbs=$HOME/.cache/fedora-hypr/background-thumbnails
check test -z "$(find "$thumbs" -type f ! -name '*.jpg' ! -name '*.jpg.failed' ! -name .lock)"
check test "$(find "$thumbs" -name '*.failed' | wc -l)" = 1   # broken.png, not tried again
# same size, same second, other content: another thumbnail
cp "$t/blue.png" "$HOME/Wallpapers/twin.png"; touch -d '2026-01-01 10:00:00.1' "$HOME/Wallpapers/twin.png"; PICK= fh-workspace-bg menu; before=$(icon twin.png)
touch -d '2026-01-01 10:00:00.2' "$HOME/Wallpapers/twin.png"; PICK= fh-workspace-bg menu
check bash -c '[[ -s $1 && -s $2 && $1 != "$2" ]]' _ "$before" "$(icon twin.png)"; rm "$HOME/Wallpapers/twin.png"
# pruning: unused for a month goes, in use stays however old
touch -d '40 days ago' "$thumbs/gone.jpg" "$(icon blue.png)"; fh-workspace-bg thumbnails
check bash -c '[[ ! -e $1 && -s $2 ]]' _ "$thumbs/gone.jpg" "$(icon blue.png)"
# someone else is making thumbnails and takes long: the picker opens anyway
(flock 7; sleep 6) 7>"$thumbs/.lock" &
s=$SECONDS; rm -f "$t/offered"; PICK= FH_THUMBNAIL_WAIT=1 fh-workspace-bg menu; check test $((SECONDS - s)) -le 3 -a -s "$t/offered"; wait $!
# the list cannot be written: says so and does not open an old one
mv "$list" "$list.old"; mkdir -p "$list/x"; rm -f "$t/offered"; PICK= fh-workspace-bg menu
check bash -c 'grep -q "Could not list" "$1" && [[ ! -e $2 ]]' _ "$t/notified" "$t/offered"
rm -r "$list"; mv "$list.old" "$list"; rm -f "$list".[0-9]*
check env -u XDG_RUNTIME_DIR bash -c '! fh-workspace-bg menu'
PICK="it's \$(x).png" fh-workspace-bg menu; check cmp "$t/blue.png" "$store/ws-1"
odd=$'new\nline %VALUE% %CLIPBOARD%.png'; cp "$t/my red.png" "$HOME/Wallpapers/$odd"
PICK=$odd fh-workspace-bg menu; check cmp "$t/my red.png" "$store/ws-1"
# nothing from a file reaches a command line: the action is fixed, entries carry none
check grep -qxF 'Actions = { activate = "fh-workspace-bg pick" }' /etc/xdg/elephant/menus/fhbackgrounds.lua
check jq -e 'all(.[]; keys == ["Icon", "Text", "Value"])' "$list"
PICK=$pic fh-workspace-bg menu
# the elephant menu hands exactly these entries on (jsonDecode is elephant's; stubbed by counting Text keys)
check test "$(lua -e 'jsonDecode = function(s) local t = {}; for _ in s:gmatch("\"Text\"") do t[#t + 1] = {} end; return t end
  dofile("/etc/xdg/elephant/menus/fhbackgrounds.lua"); print(Name, #GetEntries())')" = "fhbackgrounds	$(jq length "$list")"
check grep -qxF blue.png "$t/offered"
check bash -c "! grep -q no.png '$t/offered'"
check cmp "$(readlink -f "$link")" "$store/ws-1"
PICK=broken.png fh-workspace-bg menu
check grep -q "Could not set the background" "$t/notified"
check cmp "$(readlink -f "$link")" "$store/ws-1"
PICK="Use theme background" fh-workspace-bg menu
check test ! -e "$store/ws-1"

# watch: applies once connected, then on a workspace event, and ignores the rest
fh-workspace-bg set 1 "$t/my red.png"; fh-workspace-bg set 5 "$t/blue.png"
rm -rf "$t/shown"; : >"$t/log"
sock=$XDG_RUNTIME_DIR/hypr/stub/.socket2.sock
logged() { for _ in {1..80}; do grep -qxF "$1" "$t/log" && return 0; sleep 0.1; done; return 1; }
serve() { rm -f "$sock" "$t/ev"; mkfifo "$t/ev"; socat -u "OPEN:$t/ev" "UNIX-LISTEN:$sock" 2>/dev/null & sp=$!; exec 8>"$t/ev"; }
timeout 60 fh-workspace-bg watch 2>/dev/null & wp=$!   # before the socket exists: it must retry
sleep 0.5; check test ! -s "$t/log"
serve
check logged "img eDP-1 $store/ws-1"
sleep 0.5; : >"$t/log"
echo 5 >"$t/ws1"
echo 'activewindow>>foo,bar' >&8; sleep 0.5; check test ! -s "$t/log"
echo 'workspacev2>>5,5' >&8; check logged "img eDP-1 $store/ws-5"
# a monitor added in the middle of a burst, which the daemon only learns about later
sleep 0.5; echo "../a b" >"$t/ws2"; fh-workspace-bg set "../a b" "$t/blue.png"; sleep 0.5
rm "$t/shown/DP-2"; touch "$t/no-DP-2"; : >"$t/log"
printf 'workspacev2>>5,5\nmonitoraddedv2>>1,DP-2,x\nfocusedmonv2>>DP-2,2\n' >&8
sleep 1; rm "$t/no-DP-2"
check logged "img DP-2 $store/ws-..%2Fa%20b"
# the connection drops while the compositor lives: it reconnects
exec 8>&-; kill "$sp" 2>/dev/null; : >"$t/log"; echo 1 >"$t/ws1"; serve
check logged "img eDP-1 $store/ws-1"
# the compositor is gone: it ends
touch "$t/gone"; exec 8>&-; kill "$sp" 2>/dev/null; wait "$wp"; check test $? -eq 0
rm -rf "$t"
exit $fail
