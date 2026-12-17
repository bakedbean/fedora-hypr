#!/usr/bin/env bash
# Host-side test for mac/{install,uninstall}.sh (make test-tools): argument handling, and that
# --dry-run names what it would do without touching HOME, then whole installs between a fake Mac and
# a fake laptop (tests/fixtures/mac-install-stubs). Those never run on a real Mac, where a mistake
# could reach its apps and launchd.
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
install=$here/../mac/install.sh
uninstall=$here/../mac/uninstall.sh
fail=0
check() { if "$@" >/dev/null 2>&1; then echo "PASS $*"; else echo "FAIL $*"; fail=1; fi; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# run NAME SCRIPT ARGS…: exit status in $rc, output in $tmp/NAME, HOME in $tmp/NAME.home
run() {
  local name=$1; shift
  mkdir -p "$tmp/$name.home"
  HOME=$tmp/$name.home bash "$@" >"$tmp/$name" 2>&1 </dev/null
  rc=$?
}

if command -v shellcheck >/dev/null; then check shellcheck -S error "$install" "$uninstall"; fi

run nohost "$install"
check test "$rc" = 2
check grep -q '^usage:' "$tmp/nohost"
run badposition "$install" me@laptop sideways --dry-run
check test "$rc" = 2
run option "$install" --dry-run -oProxyCommand=x
check test "$rc" = 2
run markup "$install" 'me@<laptop>' --dry-run
check test "$rc" = 2

run dry "$install" me@laptop.local --dry-run
check test "$rc" = 0
check grep -q 'Library/LaunchAgents/com.fedora-hypr.mousehop.plist' "$tmp/dry"
check grep -q 'Library/LaunchAgents/com.fedora-hypr.trackpad-bridge.plist' "$tmp/dry"
check grep -q 'position = "right"' "$tmp/dry"
check grep -q 'hostname = "laptop.local"' "$tmp/dry"
check grep -qF 'restrict,command="/usr/bin/fedora-hypr-trackpad"' "$tmp/dry"
check test -z "$(ls -A "$tmp/dry.home")"
run left "$install" --dry-run me@laptop.local left
check grep -q 'position = "left"' "$tmp/left"

run undo "$uninstall" --dry-run
check test "$rc" = 0
check grep -q 'com.fedora-hypr.trackpad-bridge.plist' "$tmp/undo"
check test -z "$(ls -A "$tmp/undo.home")"

# the generated agents must be well-formed, and quitting Mousehop from its menu must stick
for agent in mousehop trackpad-bridge; do
  check python3 - "$tmp/dry" "$agent" <<'PY'
import plistlib, re, sys
text = open(sys.argv[1]).read()
body = re.search(r"write \S*com\.fedora-hypr\.%s\.plist\n(.*?</plist>)" % sys.argv[2], text, re.S).group(1)
agent = plistlib.loads(body.encode())
assert agent["Label"] == "com.fedora-hypr." + sys.argv[2] and agent["RunAtLoad"] is True
if sys.argv[2] == "mousehop":
    assert agent["KeepAlive"] == {"SuccessfulExit": False}
    assert agent["AbandonProcessGroup"] is True  # its Relaunch button leaves a helper behind
else:
    assert agent["KeepAlive"] is True and agent["ThrottleInterval"] == 1
    assert agent["ProgramArguments"][1:3] == ["--host", "me@laptop.local"]
PY
done

if [ "$(uname)" = Darwin ]; then echo "SKIP whole installs: not on a real Mac"; exit $fail; fi

# --- whole installs
pem() { openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -subj /CN=x -days 1 \
  -keyout "$1.key" -out "$1.crt" 2>/dev/null; cat "$1.key" "$1.crt" >"$1"; }
fp() { openssl x509 -in "$1" -noout -fingerprint -sha256 | cut -d= -f2 | tr 'A-F' 'a-f'; }
pem "$tmp/mac.pem"; pem "$tmp/laptop.pem"
mac_fp=$(fp "$tmp/mac.pem"); laptop_fp=$(fp "$tmp/laptop.pem")

# scene NAME: a Mac and a laptop whose mousehop.service has run once, so its config is an empty file
scene() {
  s=$tmp/scene-$1
  mkdir -p "$s/mac/.ssh" "$s/mac/.Trash" "$s/apps" "$s/laptop/bin" "$s/laptop/.config/mousehop"
  cp "$tmp/laptop.pem" "$s/laptop/.config/mousehop/mousehop.pem"
  : >"$s/laptop/.config/mousehop/config.toml"
  local b
  # only these: the machine running the test may have the real receiver installed
  for b in cat grep mkdir tail touch; do ln -s "$(command -v "$b")" "$s/laptop/bin/$b"; done
  for b in mousehop fedora-hypr-trackpad systemctl; do
    printf '#!/bin/sh\necho "laptop %s $*" >>"%s"\n' "$b" "$s/log" >"$s/laptop/bin/$b"; chmod +x "$s/laptop/bin/$b"
  done
}
go() { # [VAR=value…]: run the installer in the current scene
  env "$@" HOME="$s/mac" LAPTOP="$s/laptop" LOG="$s/log" MAC_PEM="$tmp/mac.pem" MAC_INPUT_APPS="$s/apps" \
    PATH="$here/fixtures/mac-install-stubs:$PATH" bash "$install" me@laptop.local >"$s/out" 2>&1 </dev/null
  rc=$?
}
toml() { python3 -c 'import sys, tomllib; c = tomllib.load(open(sys.argv[1], "rb")); assert eval(sys.argv[2])' "$@"; }
macconf=.config/mousehop/config.toml

scene fresh; go
check test "$rc" = 0
check toml "$s/mac/$macconf" "c['authorized_fingerprints'] == {'$laptop_fp': 'laptop'}"
check toml "$s/mac/$macconf" "c['clients'][0]['hostname'] == 'laptop.local' and c['clients'][0]['position'] == 'right'"
check toml "$s/laptop/$macconf" "c['authorized_fingerprints'] == {'$mac_fp': 'mac'}"
# the way back to the Mac while the laptop is locked
check toml "$s/mac/$macconf" "c['release_threshold_px'] == 100"
check grep -q 'laptop systemctl --user restart mousehop' "$s/log"
check grep -q '^restrict,command="/usr/bin/fedora-hypr-trackpad" ssh-ed25519 ' "$s/laptop/.ssh/authorized_keys"
check test -d "$s/apps/Mousehop.app" -a -d "$s/apps/Trackpad Bridge.app"
check bash -c '! grep -q "Still to do" "$1"' _ "$s/out"
go # again
check test "$rc" = 0
check test "$(grep -c trackpad-bridge "$s/laptop/.ssh/authorized_keys")" = 1
check test "$(ls "$s/mac/.Trash" | wc -l)" -eq 2
check bash -c '! grep -q "Still to do" "$1"' _ "$s/out"

# a Mac that has opened Mousehop before has an empty config; that's no config
scene opened; mkdir -p "$s/mac/.config/mousehop"; : >"$s/mac/$macconf"; go
check toml "$s/mac/$macconf" "c['clients'][0]['hostname'] == 'laptop.local'"

# real settings are never edited: the output says what to add, as complete tables, at the end
scene settings; mkdir -p "$s/mac/.config/mousehop"; echo 'port = 4252' | tee "$s/mac/$macconf" >"$s/laptop/$macconf"; go
check test "$rc" = 0
check test "$(cat "$s/mac/$macconf" "$s/laptop/$macconf" | sort -u)" = "port = 4252"
sed -n '/Still to do/,$p' "$s/out" >"$s/todo"
check grep -q "\"$laptop_fp\" = \"laptop\"" "$s/todo"
check grep -q "\"$mac_fp\" = \"mac\"" "$s/todo"
check test "$(grep -c '^ *\[authorized_fingerprints\]' "$s/todo")" = 2
check grep -q 'hostname = "laptop.local"' "$s/todo"

# half an image: mousehop without the receiver
scene half; rm "$s/laptop/bin/fedora-hypr-trackpad"; go
check test "$rc" = 1
# a failed build leaves the running setup alone
scene nobuild; go FAIL_BUILD=1
check test "$rc" != 0
check bash -c '! grep -q launchctl "$1"' _ "$s/log"
exit $fail
