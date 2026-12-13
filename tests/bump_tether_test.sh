#!/usr/bin/env bash
# Host-side test for tools/bump-tether.sh (make test-tools). Runs the real script against a copy of
# the Containerfile with stub curl/dnf/container engine (tests/fixtures/bump-tether-stubs): a
# fabricated releases API answer, and per-version install outcomes. No network, no containers.
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
script=$here/../tools/bump-tether.sh
stubs=$here/fixtures/bump-tether-stubs
fail=0
check() { if "$@" >/dev/null 2>&1; then echo "PASS $*"; else echo "FAIL $*"; fail=1; fi; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/t"
digest() { printf 'rpm-%s' "$1" | sha256sum | cut -d' ' -f1; }

# release JSON: rel <tag> [draft|pre|norpm|nodigest]
rel() {
  local tag=$1 kind=${2:-} v=${1#v} assets
  assets=$(jq -n --arg v "$v" --arg d "sha256:$(digest "${1#v}")" --arg k "$kind" '
    [{name: "tether-\($v).tar.gz", digest: "sha256:00"}]
    + (if $k == "norpm" then [] else
        [{name: "tether-\($v)-1.x86_64.rpm", digest: (if $k == "nodigest" then null else $d end)}] end)')
  jq -n --arg t "$tag" --arg k "$kind" --argjson a "$assets" \
    '{tag_name: $t, draft: ($k == "draft"), prerelease: ($k == "pre"), assets: $a}'
}
api() { local r; for r in "$@"; do eval "rel $r"; done | jq -s . >"$tmp/api.json"; }

# run <current pin> [VAR=value …]: fresh Containerfile copy, script output in $tmp/out
run() {
  local cur=$1; shift
  sed -E -e "s/^ARG TETHER_VERSION=.*/ARG TETHER_VERSION=$cur/" \
         -e "s/^ARG TETHER_SHA256=.*/ARG TETHER_SHA256=$(digest "$cur")/" "$here/../Containerfile" >"$tmp/Containerfile"
  cp "$tmp/Containerfile" "$tmp/Containerfile.orig"
  env PATH="$stubs:$PATH" CONTAINER=engine CONTAINERFILE="$tmp/Containerfile" STUB_API="$tmp/api.json" \
      TMPDIR="$tmp/t" "$@" bash "$script" >"$tmp/out" 2>&1
}
pinned() { grep -qx "ARG TETHER_VERSION=$1" "$tmp/Containerfile" && grep -qx "ARG TETHER_SHA256=$(digest "$1")" "$tmp/Containerfile"; }
unchanged() { cmp -s "$tmp/Containerfile" "$tmp/Containerfile.orig"; }

# picks the newest release that installs, skipping ones whose deps the base lacks
api v0.3.9 v0.3.3 v0.3.2 v0.3.0 v0.2.37
check run 0.2.37 STUB_DNF="0.3.9:deps 0.3.3:deps"
check pinned 0.3.2
check grep -q '0.2.37 -> 0.3.2' "$tmp/out"
# only the Containerfile's two ARG lines change
check bash -c "test \$(diff '$tmp/Containerfile.orig' '$tmp/Containerfile' | grep -c '^>') = 2"

# nothing newer installs: pin unchanged, exit 0 (must not break the weekly run)
check run 0.3.2 STUB_DNF="0.3.9:deps 0.3.3:deps"
check unchanged
check grep -q 'pin unchanged' "$tmp/out"

# already on the newest: exit 0, unchanged; never moves backwards to an older release
api v0.3.2 v0.3.0 v0.2.37
check run 0.3.2
check unchanged
check grep -q 'already current' "$tmp/out"
check run 0.3.5
check unchanged

# a non-dependency dnf failure on the newest is an error, NOT a reason to take an older release
api v0.3.9 v0.3.2
run 0.2.37 STUB_DNF="0.3.9:infra"; rc=$?
check test "$rc" -ne 0
check unchanged
check grep -q 'other than dependencies' "$tmp/out"

# download failure, digest mismatch, API failure, malformed JSON: error, Containerfile untouched
run 0.2.37 STUB_DL_FAIL=0.3.9; rc=$?;  check test "$rc" -ne 0; check unchanged
run 0.2.37 STUB_CORRUPT=0.3.9; rc=$?;  check test "$rc" -ne 0; check unchanged
check grep -q 'does not match its published digest' "$tmp/out"
run 0.2.37 STUB_API_FAIL=1; rc=$?;     check test "$rc" -ne 0; check unchanged
printf '{"message": "API rate limit exceeded"}' >"$tmp/api.json"
run 0.2.37; rc=$?;                     check test "$rc" -ne 0; check unchanged
check grep -q 'unexpected API response' "$tmp/out"

# a newer release whose RPM has no digest: error (the pin must stay hash-checked)
api 'v0.3.9 nodigest' v0.3.2
run 0.2.37; rc=$?;                     check test "$rc" -ne 0; check unchanged

# drafts, prereleases, tags without the v prefix and releases without an x86_64 RPM are ignored
api 'v0.4.0 draft' 'v0.5.0 pre' 0.6.0 'v0.7.0 norpm' v0.3.9 v0.2.37
check run 0.2.37
check pinned 0.3.9

# version order is numeric, not lexical (0.10.0 > 0.9.0)
api v0.10.0 v0.9.0 v0.2.37
check run 0.2.37
check pinned 0.10.0

exit $fail
