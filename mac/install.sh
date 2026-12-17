#!/usr/bin/env bash
# Builds and installs the Mac side of Mac input sharing, then pairs it with a laptop that runs
# fedora-hypr with mousehop and sshd enabled (README). Safe to run again, e.g. after a bump.
# Works with macOS's bash 3.2.
set -euo pipefail

usage() {
  echo "usage: $0 USER@HOST [left|right|top|bottom] [--dry-run]" >&2
  echo "  the position is where the laptop sits relative to this Mac (default: right)" >&2
  exit 2
}

dry=0 target='' position=''
for arg in "$@"; do
  case $arg in
    --dry-run) dry=1 ;;
    left|right|top|bottom) position=$arg ;;
    *@*) [ -z "$target" ] || usage; target=$arg ;;
    *) usage ;;
  esac
done
position=${position:-right}
# Goes into a plist, a TOML file and ssh's command line
[[ $target =~ ^[A-Za-z0-9_][A-Za-z0-9._-]*@[A-Za-z0-9][A-Za-z0-9.-]*$ ]] || usage

repo=$(cd "$(dirname "$0")/.." && pwd)
source=$HOME/Library/Caches/fedora-hypr-mousehop
tools=$HOME/Library/Caches/fedora-hypr-tools
agents=$HOME/Library/LaunchAgents
logs=$HOME/Library/Logs
config=$HOME/.config/mousehop
key=$HOME/.ssh/trackpad-bridge
apps=${MAC_INPUT_APPS:-/Applications} # only the tests set this
mousehop=$apps/Mousehop.app
bridge="$apps/Trackpad Bridge.app"
todo=

say() { printf '\n==> %s\n' "$*"; }
# Runs a command, or only prints it with --dry-run
run() {
  if [ $dry = 1 ]; then printf '+'; printf ' %q' "$@"; echo; else "$@"; fi
}
# Writes stdin to a file, or only prints it with --dry-run
write() {
  if [ $dry = 1 ]; then echo "write $1"; cat; else mkdir -p "$(dirname "$1")"; cat >"$1"; fi
}
laptop() { ssh -o BatchMode=yes "$target" "$@"; }
fingerprint() { openssl x509 -noout -fingerprint -sha256 | cut -d= -f2 | tr 'A-F' 'a-f'; }

if [ $dry = 0 ]; then
  [ "$(uname)" = Darwin ] || { echo "this runs on the Mac" >&2; exit 1; }
  laptop 'command -v mousehop >/dev/null && command -v fedora-hypr-trackpad >/dev/null' \
    || { echo "cannot reach $target by SSH key, or its image lacks mousehop or fedora-hypr-trackpad" >&2; exit 1; }
  laptop 'test -r ~/.config/mousehop/mousehop.pem' \
    || { echo "on the laptop, first run: systemctl --user enable --now mousehop" >&2; exit 1; }
fi

say "Giving the companion its own SSH key, which can only run the gesture receiver"
if [ $dry = 1 ] || [ ! -e "$key" ]; then
  run ssh-keygen -q -t ed25519 -N '' -C trackpad-bridge -f "$key"
fi
restrict='restrict,command="/usr/bin/fedora-hypr-trackpad"'
if [ $dry = 1 ]; then
  echo "+ add to $target:.ssh/authorized_keys: $restrict <$key.pub>"
else
  # shellcheck disable=SC2016 # expands on the laptop
  printf '%s %s\n' "$restrict" "$(cat "$key.pub")" | laptop '
    umask 077; mkdir -p ~/.ssh; f=~/.ssh/authorized_keys; touch "$f"; read -r line
    grep -qxF -- "$line" "$f" && exit 0
    [ -z "$(tail -c1 "$f")" ] || echo >>"$f"
    printf "%s\n" "$line" >>"$f"'
fi

say "Building Mousehop (several minutes)"
run brew install gtk4 libadwaita imagemagick librsvg
# 0.12 rejects this Mousehop's bundle settings. Kept apart from the user's own cargo tools.
run cargo install cargo-bundle --version 0.11.0 --locked --root "$tools"
run "$repo/mousehop/fetch.sh" "$source"
# The order and directories of upstream's release workflow
build_mousehop() {
  cd "$source"
  cargo build --release --locked
  scripts/makeicns.sh
  (cd mousehop && PATH=$tools/bin:$PATH cargo bundle --release)
  scripts/copy-macos-dylib.sh target/release/bundle/osx/Mousehop.app/Contents/MacOS/mousehop
}
if [ $dry = 1 ]; then echo "+ build $source"; else (build_mousehop); fi

say "Building the trackpad companion"
run cargo build --release --locked --manifest-path "$repo/trackpad-bridge/Cargo.toml" --bin trackpad-bridge

say "Installing the apps"
if [ $dry = 0 ]; then
  for agent in mousehop trackpad-bridge; do
    launchctl bootout "gui/$UID/com.fedora-hypr.$agent" 2>/dev/null || true
  done
  for _ in 1 2 3 4 5; do pgrep -xq mousehop || break; sleep 1; done
  if pgrep -xq mousehop; then
    echo "Mousehop is running: quit it from its menu bar icon, then run this again" >&2; exit 1
  fi
fi
trash() {
  if [ -e "$1" ]; then run mv "$1" "$HOME/.Trash/$(basename "$1" .app) $(date +%Y%m%d-%H%M%S).app"; fi
}
trash "$mousehop"
trash "$bridge"
run cp -R "$source/target/release/bundle/osx/Mousehop.app" "$mousehop"
run mkdir -p "$bridge/Contents/MacOS"
run cp "$repo/trackpad-bridge/target/release/trackpad-bridge" "$bridge/Contents/MacOS/"
# An app rather than a bare binary, so its permission can be reset by bundle ID
write_info() {
  cat <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>com.fedora-hypr.trackpad-bridge</string>
  <key>CFBundleName</key><string>Trackpad Bridge</string>
  <key>CFBundleExecutable</key><string>trackpad-bridge</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSUIElement</key><true/>
</dict></plist>
PLIST
}
write_info | write "$bridge/Contents/Info.plist"
run codesign --force --sign - "$bridge"
# These builds have no stable signature, so a permission given to an older one no longer applies
run tccutil reset Accessibility com.mousehop.Mousehop || true
run tccutil reset Accessibility com.fedora-hypr.trackpad-bridge || true

say "Pairing"
# Mousehop only notices the pointer leaving a locked laptop if told to count pushes at the edge
mac_config() {
  cat <<TOML
port = 4252
release_threshold_px = 100

[authorized_fingerprints]
"$1" = "laptop"

[[clients]]
position = "$position"
hostname = "${target#*@}"
activate_on_startup = true
TOML
}
laptop_config() {
  cat <<TOML
port = 4252
capture_backend = "layer-shell"
emulation_backend = "wlroots"

[authorized_fingerprints]
"$1" = "mac"
TOML
}
# Mousehop writes an empty config the first time it runs, so empty counts as none. Anything else
# is the user's: never edited, only told what to add.
needs() { # CONFIG FINGERPRINT: prints none, add or ok
  if [ ! -s "$1" ]; then echo none; elif grep -q "$2" "$1"; then echo ok; else echo add; fi
}
add_todo() { todo="$todo
$1
$(sed 's/^/    /')
"; }
if [ $dry = 1 ]; then
  theirs='<laptop fingerprint>'
else
  theirs=$(laptop 'cat ~/.config/mousehop/mousehop.pem' | fingerprint)
fi
case $(needs "$config/config.toml" "$theirs") in
  none) mac_config "$theirs" | write "$config/config.toml" ;;
  add) add_todo "Quit Mousehop, merge this into $config/config.toml, and start it again:" < <(mac_config "$theirs") ;;
esac
if [ $dry = 1 ]; then
  echo "write $target:.config/mousehop/config.toml"; laptop_config '<mac fingerprint>'
fi

say "Starting both at login, and now"
agent() { # NAME KEEPALIVE PROGRAM [ARG…]
  local name=$1 keepalive=$2 arg; shift 2
  cat <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.fedora-hypr.$name</string>
  <key>ProgramArguments</key><array>
$(for arg in "$@"; do echo "    <string>$arg</string>"; done)
  </array>
  <key>RunAtLoad</key><true/>
  <key>AbandonProcessGroup</key><true/>
  <key>KeepAlive</key>$keepalive
  <key>ThrottleInterval</key><integer>1</integer>
  <key>StandardErrorPath</key><string>$logs/$name.log</string>
</dict></plist>
PLIST
}
# Quitting Mousehop from its menu bar icon is a successful exit, and must stick. Its Relaunch button
# leaves a helper behind to reopen it, which launchd would kill without AbandonProcessGroup.
agent mousehop '<dict><key>SuccessfulExit</key><false/></dict>' "$mousehop/Contents/MacOS/mousehop" \
  | write "$agents/com.fedora-hypr.mousehop.plist"
agent trackpad-bridge '<true/>' "$bridge/Contents/MacOS/trackpad-bridge" --host "$target" --key "$key" \
  | write "$agents/com.fedora-hypr.trackpad-bridge.plist"
for name in mousehop trackpad-bridge; do
  run launchctl bootstrap "gui/$UID" "$agents/com.fedora-hypr.$name.plist"
done

if [ $dry = 0 ]; then
  for _ in $(seq 15); do [ -s "$config/mousehop.pem" ] && break; sleep 1; done
  if [ ! -s "$config/mousehop.pem" ]; then
    echo "Mousehop did not start (see $logs/mousehop.log); once it does, run this again to pair" >&2; exit 1
  fi
  ours=$(fingerprint <"$config/mousehop.pem")
  case $(laptop "$(declare -f needs); needs ~/.config/mousehop/config.toml '$ours'") in
    none) laptop_config "$ours" | laptop 'cat >~/.config/mousehop/config.toml && systemctl --user restart mousehop' ;;
    add) add_todo "On the laptop, run systemctl --user stop mousehop, merge this into
~/.config/mousehop/config.toml, and start it again:" < <(laptop_config "$ours") ;;
  esac
fi

say "Last step, by hand"
echo "Allow Mousehop and Trackpad Bridge in System Settings > Privacy & Security > Accessibility,"
echo "and choose Relaunch if Mousehop offers it. Logs: $logs/{mousehop,trackpad-bridge}.log"
if [ -n "$todo" ]; then say "Still to do: these settings files already exist, so they were left alone"; echo "$todo"; fi
