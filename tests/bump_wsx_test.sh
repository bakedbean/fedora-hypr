#!/usr/bin/env bash
# Host-side test for tools/bump-wsx.sh (make test-tools). Runs the real script against a copy of
# the Containerfile with a stub curl (tests/fixtures/bump-wsx-stubs): a fabricated releases API
# answer and tag → commit lookups. No network.
set -uo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
script=$here/../tools/bump-wsx.sh
stubs=$here/fixtures/bump-wsx-stubs
fail=0
check() { if "$@" >/dev/null 2>&1; then echo "PASS $*"; else echo "FAIL $*"; fail=1; fi; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
sha() { printf 'commit-%s' "$1" | sha1sum | cut -d' ' -f1; }

# release JSON: rel <tag> [draft|pre|nolinux]
rel() {
  local tag=$1 kind=${2:-} v=${1#v}
  jq -n --arg t "$tag" --arg v "$v" --arg k "$kind" '{tag_name: $t, draft: ($k == "draft"),
    prerelease: ($k == "pre"),
    assets: ([{name: "wsx-\($v)-aarch64-apple-darwin.tar.gz"}]
      + (if $k == "nolinux" then [] else [{name: "wsx-\($v)-x86_64-unknown-linux-gnu.tar.gz"}] end))}'
}
api() { local r; for r in "$@"; do eval "rel $r"; done | jq -s . >"$tmp/api.json"; }

# run <current pin> [VAR=value …]: fresh Containerfile copy, script output in $tmp/out
run() {
  local cur=$1; shift
  sed -E -e "s/^ARG WSX_VERSION=.*/ARG WSX_VERSION=$cur/" \
         -e "s/^ARG WSX_REF=.*/ARG WSX_REF=$(sha "$cur")/" "$here/../Containerfile" >"$tmp/Containerfile"
  cp "$tmp/Containerfile" "$tmp/Containerfile.orig"
  env PATH="$stubs:$PATH" CONTAINERFILE="$tmp/Containerfile" STUB_API="$tmp/api.json" "$@" \
      bash "$script" >"$tmp/out" 2>&1
}
pinned() { grep -qx "ARG WSX_VERSION=$1" "$tmp/Containerfile" && grep -qx "ARG WSX_REF=$(sha "$1")" "$tmp/Containerfile"; }
unchanged() { cmp -s "$tmp/Containerfile" "$tmp/Containerfile.orig"; }

# the real Containerfile carries both ARGs, and the clone checks the tag still points at WSX_REF
check grep -qE '^ARG WSX_VERSION=[0-9]+(\.[0-9]+)*$' "$here/../Containerfile"
check grep -qE '^ARG WSX_REF=[0-9a-f]{40}$' "$here/../Containerfile"
check grep -qF 'rev-parse "v$WSX_VERSION^{commit}")" = "$WSX_REF"' "$here/../Containerfile"

# moves to the newest release, version and commit together; only those two lines change
api v0.2.0 v0.1.7 v0.1.6
check run 0.1.6
check pinned 0.2.0
check grep -q '0.1.6 -> 0.2.0' "$tmp/out"
check bash -c "test \$(diff '$tmp/Containerfile.orig' '$tmp/Containerfile' | grep -c '^>') = 2"

# already on the newest: exit 0, unchanged; never moves backwards
check run 0.2.0
check unchanged
check grep -q 'already current' "$tmp/out"
check run 0.3.0
check unchanged

# drafts, prereleases, tags without the v prefix and releases whose Linux build is missing are ignored
api 'v0.5.0 draft' 'v0.4.0 pre' 0.3.5 'v0.3.0 nolinux' v0.2.0 v0.1.7
check run 0.1.7
check pinned 0.2.0

# version order is numeric, not lexical (0.10.0 > 0.9.0)
api v0.9.0 v0.10.0 v0.1.7
check run 0.1.7
check pinned 0.10.0

# already current, but the tag no longer points at WSX_REF: error, untouched (a cached build would not notice)
api v0.2.0 v0.1.7
run 0.2.0 STUB_MOVED=0.2.0; rc=$?;    check test "$rc" -ne 0; check unchanged
check grep -q 'tag v0.2.0 moved' "$tmp/out"
run 0.2.0 STUB_SHA_FAIL=0.2.0; rc=$?; check test "$rc" -ne 0; check unchanged

# the newest tag's commit has no successful release.yml run (tag moved after its assets were
# published), or the runs lookup fails: error, untouched; never settles for an older release
run 0.1.7 STUB_UNTESTED=0.2.0; rc=$?; check test "$rc" -ne 0; check unchanged
check grep -q 'no successful release.yml run' "$tmp/out"
run 0.1.7 STUB_RUNS_FAIL=1; rc=$?;    check test "$rc" -ne 0; check unchanged

# API failure, malformed JSON, no usable release, tag lookup failure or junk: error, untouched
api v0.2.0 v0.1.7
run 0.1.7 STUB_API_FAIL=1; rc=$?;     check test "$rc" -ne 0; check unchanged
run 0.1.7 STUB_SHA_FAIL=0.2.0; rc=$?; check test "$rc" -ne 0; check unchanged
run 0.1.7 STUB_SHA_JUNK=0.2.0; rc=$?; check test "$rc" -ne 0; check unchanged
check grep -q 'not a commit' "$tmp/out"
printf '{"message": "API rate limit exceeded"}' >"$tmp/api.json"
run 0.1.7; rc=$?;                     check test "$rc" -ne 0; check unchanged
check grep -q 'unexpected API response' "$tmp/out"
api 'v0.2.0 draft'
run 0.1.7; rc=$?;                     check test "$rc" -ne 0; check unchanged

exit $fail
