#!/usr/bin/env bash
# Pin the Containerfile's tether release RPM (TETHER_VERSION/TETHER_SHA256) to the newest upstream
# release that installs on the image's Fedora. tether has no dnf repo, only GitHub release assets,
# so the tether-fetch stage downloads one by version and hash-checks it; this keeps that pin moving.
#
# "Newest that installs", not "latest": upstream builds against the newest Fedora, so a release can
# need libraries the image's Fedora lacks (0.3.3+ link OpenSSL 4 and FFmpeg 8, which F44 does not
# ship). Releases newer than the pin are tried newest-first, each downloaded, hash-checked and
# `dnf install`ed in the tether-fetch stage's (digest-pinned) Fedora; the first that installs wins.
# Only dnf's "Failed to resolve the transaction" counts as "does not fit": any other failure
# (network, API, hash, scriptlet) is an error, so a transient problem never selects an older
# release. Never moves backwards; if nothing newer installs, the pin stays (exit 0).
#
# Exit 0 = pin updated or deliberately unchanged; non-zero = could not decide, Containerfile
# untouched (it is only edited at the very end). The weekly CI run treats non-zero as a warning so
# tether can never block the base refresh. `make bump-tether` runs it locally.
# Env: GITHUB_TOKEN (optional, API rate limit), CONTAINER (engine, default podman),
#      CONTAINERFILE (default Containerfile; tests/bump_tether_test.sh points it at a copy).
set -euo pipefail
cd "$(dirname "$0")/.."
engine=${CONTAINER:-podman}
cf=${CONTAINERFILE:-Containerfile}
die() { echo "bump-tether: $*" >&2; exit 1; }

current=$(sed -nE 's/^ARG TETHER_VERSION=([0-9.]+)$/\1/p' "$cf")
fedora=$(sed -nE 's/^FROM ([^[:space:]]+) AS tether-fetch$/\1/p' "$cf")
[[ -n $current && -n $fedora ]] || die "tether-fetch stage / TETHER_VERSION not found in $cf"

auth=()
[[ -n ${GITHUB_TOKEN:-} ]] && auth=(-H "Authorization: Bearer $GITHUB_TOKEN")
# 100 = the API's page maximum; upstream publishes a handful a week and this runs weekly
releases=$(curl -fsSL --retry 3 --connect-timeout 20 --max-time 60 "${auth[@]}" \
  -H 'Accept: application/vnd.github+json' 'https://api.github.com/repos/zackb/tether/releases?per_page=100') \
  || die "GitHub API request failed"

# "<version> <sha256>" for every published v<numeric> release with an x86_64 RPM; a separate step,
# not a process substitution, so a jq failure on unexpected JSON is fatal instead of "no releases"
listed=$(jq -r '.[] | select((.draft or .prerelease) | not)
    | select(.tag_name | test("^v[0-9]+(\\.[0-9]+)*$")) | (.tag_name | ltrimstr("v")) as $v
    | .assets[] | select(.name == "tether-\($v)-1.x86_64.rpm")
    | "\($v) \(.digest // "" | ltrimstr("sha256:"))"' <<<"$releases") \
  || die "unexpected API response"
candidates=()
while read -r v h; do
  [[ -n $v ]] || continue
  [[ $h =~ ^[0-9a-f]{64}$ ]] || die "release v$v has no sha256 digest for its RPM"
  [[ $v != "$current" && $(printf '%s\n%s\n' "$current" "$v" | sort -V | tail -1) == "$v" ]] && candidates+=("$v" "$h")
done < <(sort -rV <<<"$listed")
((${#candidates[@]})) || { echo "bump-tether: already current ($current)"; exit 0; }

# One container (dnf metadata fetched once), candidates newest first, each downloaded only when
# reached. Prints the chosen version; exit 3 = none installs; anything else = error.
rc=0
chosen=$("$engine" run --rm "$fedora" bash -c '
  set -u; t=${TMPDIR:-/tmp} rpm=${TMPDIR:-/tmp}/tether.rpm
  while (($#)); do
    v=$1 h=$2; shift 2
    curl -fsSL --retry 3 --connect-timeout 20 --max-time 300 -o "$rpm" \
      "https://github.com/zackb/tether/releases/download/v$v/tether-$v-1.x86_64.rpm" \
      || { echo "bump-tether: download of v$v failed" >&2; exit 2; }
    echo "$h  $rpm" | sha256sum -c --quiet - >/dev/null 2>&1 \
      || { echo "bump-tether: v$v does not match its published digest" >&2; exit 2; }
    if dnf -y -q install --setopt=install_weak_deps=False "$rpm" >/dev/null 2>"$t/err"; then
      echo "$v"; exit 0
    fi
    if ! grep -q "Failed to resolve the transaction" "$t/err"; then
      echo "bump-tether: dnf failed on v$v for a reason other than dependencies:" >&2; cat "$t/err" >&2; exit 2
    fi
    echo "bump-tether: v$v does not install here: $(grep -m1 "nothing provides\|conflicts" "$t/err" || echo unresolvable)" >&2
  done
  exit 3' _ "${candidates[@]}") || rc=$?

case $rc in
  0) [[ $chosen =~ ^[0-9]+(\.[0-9]+)*$ ]] || die "probe printed '$chosen'" ;;
  3) echo "bump-tether: no release newer than $current installs on $fedora; pin unchanged"; exit 0 ;;
  *) die "probe failed (exit $rc); pin unchanged" ;;
esac
for ((i = 0; i < ${#candidates[@]}; i += 2)); do
  [[ ${candidates[i]} == "$chosen" ]] && hash=${candidates[i+1]}
done
sed -i -E -e "s/^ARG TETHER_VERSION=.*/ARG TETHER_VERSION=${chosen}/" \
          -e "s/^ARG TETHER_SHA256=.*/ARG TETHER_SHA256=${hash}/" "$cf"
echo "bump-tether: $current -> $chosen"
