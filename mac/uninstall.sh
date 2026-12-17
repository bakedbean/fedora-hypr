#!/usr/bin/env bash
# Removes what mac/install.sh set up on this Mac. Apps go to the Trash.
set -euo pipefail

dry=0
case ${1:-} in
  '') ;;
  --dry-run) dry=1 ;;
  *) echo "usage: $0 [--dry-run]" >&2; exit 2 ;;
esac
run() {
  if [ $dry = 1 ]; then printf '+'; printf ' %q' "$@"; echo; else "$@"; fi
}

for name in mousehop trackpad-bridge; do
  run launchctl bootout "gui/$UID/com.fedora-hypr.$name" || true
  run rm -f "$HOME/Library/LaunchAgents/com.fedora-hypr.$name.plist"
done
for app in "Mousehop" "Trackpad Bridge"; do
  if [ $dry = 1 ] || [ -e "/Applications/$app.app" ]; then
    run mv "/Applications/$app.app" "$HOME/.Trash/$app $(date +%Y%m%d-%H%M%S).app"
  fi
done
run tccutil reset Accessibility com.mousehop.Mousehop || true
run tccutil reset Accessibility com.fedora-hypr.trackpad-bridge || true

key=$HOME/.ssh/trackpad-bridge
if [ -e "$key.pub" ]; then
  echo "On the laptop, delete this key's line from ~/.ssh/authorized_keys:"
  echo "  $(cat "$key.pub")"
fi
run rm -f "$key" "$key.pub"
run rm -rf "$HOME/Library/Caches/fedora-hypr-mousehop" "$HOME/Library/Caches/fedora-hypr-tools"
echo "Kept: ~/.config/mousehop (settings and this Mac's identity) and Homebrew's packages."
