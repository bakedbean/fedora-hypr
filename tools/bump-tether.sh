#!/usr/bin/env bash
# Pin the Containerfile's tether release RPM (TETHER_VERSION/TETHER_SHA256) to the newest upstream
# release that installs on the image's Fedora. tether has no dnf repo, only GitHub release assets,
# so the tether-fetch stage downloads one by version and hash-checks it; this keeps that pin moving.
#
# "Newest that installs", not "latest": upstream builds against the newest Fedora, so a release can
# need libraries the image's Fedora lacks (0.3.3+ link OpenSSL 4, which F44 does not ship). Each
# release newer than the current pin is tried newest-first with a real `dnf install` in the
# tether-fetch stage's (digest-pinned) Fedora; if none installs, the pin stays and this says so.
# Never moves backwards. The hash is GitHub's recorded asset digest, re-checked on the download.
#
# Run by the weekly CI build next to bump-base.sh (CI commits the result only after the image
# passes tests/check.sh) and by `make bump-tether`. Prints the lines that changed; exits 0 unless
# it cannot determine anything. $GITHUB_TOKEN (optional) lifts the API rate limit; $CONTAINER
# picks the engine (default podman).
set -euo pipefail
cd "$(dirname "$0")/.."
engine=${CONTAINER:-podman}

current=$(sed -nE 's/^ARG TETHER_VERSION=([0-9.]+)$/\1/p' Containerfile)
fedora=$(sed -nE 's/^FROM ([^[:space:]]+) AS tether-fetch$/\1/p' Containerfile)
[[ -n $current && -n $fedora ]] || { echo "bump-tether: tether-fetch stage / TETHER_VERSION not found" >&2; exit 1; }

auth=()
[[ -n ${GITHUB_TOKEN:-} ]] && auth=(-H "Authorization: Bearer $GITHUB_TOKEN")
releases=$(curl -fsSL "${auth[@]}" -H 'Accept: application/vnd.github+json' \
  'https://api.github.com/repos/zackb/tether/releases?per_page=50')

# "<version> <sha256>" for every published release with an x86_64 RPM, newer than the pin, newest first
mapfile -t candidates < <(jq -r '.[] | select(.draft | not) | select(.prerelease | not)
    | (.tag_name | ltrimstr("v")) as $v
    | .assets[] | select(.name == "tether-\($v)-1.x86_64.rpm") | "\($v) \(.digest | ltrimstr("sha256:"))"' \
    <<<"$releases" \
  | while read -r v h; do
      [[ $v =~ ^[0-9]+(\.[0-9]+)*$ && $h =~ ^[0-9a-f]{64}$ ]] || continue
      [[ $v != "$current" && $(printf '%s\n%s\n' "$current" "$v" | sort -V | tail -1) == "$v" ]] && echo "$v $h"
    done | sort -rV)
((${#candidates[@]})) || { echo "bump-tether: already current ($current)"; exit 0; }

work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
for c in "${candidates[@]}"; do
  read -r v h <<<"$c"
  curl -fsSLo "$work/tether-$v.rpm" "https://github.com/zackb/tether/releases/download/v$v/tether-$v-1.x86_64.rpm"
  echo "$h  $work/tether-$v.rpm" | sha256sum -c --quiet - || { echo "bump-tether: v$v digest mismatch" >&2; exit 1; }
done

# One container, newest first; prints the first version whose RPM installs (deps resolved from Fedora).
chosen=$("$engine" run --rm -v "$work:/rpms:ro,z" "$fedora" bash -c '
  for v in "$@"; do
    if dnf -y -q install --setopt=install_weak_deps=False "/rpms/tether-$v.rpm" >/dev/null 2>/tmp/err; then
      echo "$v"; exit 0
    fi
    echo "bump-tether: v$v does not install here: $(grep -m1 "nothing provides" /tmp/err || tail -1 /tmp/err)" >&2
  done' _ "${candidates[@]%% *}")

if [[ -z $chosen ]]; then
  echo "bump-tether: no release newer than $current installs on $fedora; pin unchanged"
  exit 0
fi
hash=$(printf '%s\n' "${candidates[@]}" | awk -v v="$chosen" '$1 == v { print $2 }')
sed -i -E -e "s/^ARG TETHER_VERSION=.*/ARG TETHER_VERSION=${chosen}/" \
          -e "s/^ARG TETHER_SHA256=.*/ARG TETHER_SHA256=${hash}/" Containerfile
echo "bump-tether: $current -> $chosen"
