#!/usr/bin/env bash
# Pin the Containerfile's wsx (WSX_VERSION/WSX_REF) to the newest release of
# github.com/bakedbean/workspacex. The rust-build stage builds wsx from source at WSX_REF, a commit
# rather than a branch, so the layer cache keys on it and a given image always holds a known wsx;
# this keeps that pin moving.
#
# Releases, not main's HEAD: workspacex tags a release when Cargo.toml's version is bumped, and its
# release workflow (release.yml) runs the test suite on the tagged commit before attaching binaries.
# A release is a candidate once its x86_64 Linux tarball is attached; its tag is then resolved to a
# commit, and that commit must have a successful release.yml run of its own (head_sha), because a
# tag and its assets can change independently: the tarball proves the tests passed on whatever the
# tag pointed at back then, the run proves it for this commit. WSX_REF records the commit, which,
# unlike the tag, cannot move. Never moves backwards; drafts, prereleases and non-`v<numeric>` tags
# are ignored. When already current, the current tag is re-resolved and a tag that no longer points
# at WSX_REF is an error: the Containerfile's own check of that only runs when the clone layer is
# rebuilt (the weekly build is uncached, ordinary pushes are not).
#
# Exit 0 = pin updated or already current; non-zero = could not decide, Containerfile untouched (it
# is only edited at the very end). The weekly CI run treats non-zero as a warning so wsx can never
# block the base refresh. `make bump-wsx` runs it locally.
# Env: GITHUB_TOKEN (optional, API rate limit), CONTAINERFILE (default Containerfile;
#      tests/bump_wsx_test.sh points it at a copy).
set -euo pipefail
cd "$(dirname "$0")/.."
cf=${CONTAINERFILE:-Containerfile}
repo=bakedbean/workspacex
die() { echo "bump-wsx: $*" >&2; exit 1; }

current=$(sed -nE 's/^ARG WSX_VERSION=([0-9]+(\.[0-9]+)*)$/\1/p' "$cf")
grep -qE '^ARG WSX_REF=[0-9a-f]{40}$' "$cf" || die "ARG WSX_REF=<commit> not found in $cf"
[[ -n $current ]] || die "ARG WSX_VERSION=<numeric> not found in $cf"

auth=()
[[ -n ${GITHUB_TOKEN:-} ]] && auth=(-H "Authorization: Bearer $GITHUB_TOKEN")
api() { curl -fsSL --retry 3 --connect-timeout 20 --max-time 60 "${auth[@]}" "$@"; }

# 100 = the API's page maximum; a handful of releases a month, so the newest is always on it
releases=$(api -H 'Accept: application/vnd.github+json' \
  "https://api.github.com/repos/$repo/releases?per_page=100") || die "GitHub API request failed"
# a separate step, not a process substitution, so a jq failure on unexpected JSON is fatal
listed=$(jq -r '.[] | select((.draft or .prerelease) | not)
    | select(.tag_name | test("^v[0-9]+(\\.[0-9]+)*$")) | (.tag_name | ltrimstr("v")) as $v
    | select(any(.assets[]; .name == "wsx-\($v)-x86_64-unknown-linux-gnu.tar.gz")) | $v' <<<"$releases") \
  || die "unexpected API response"
newest=$(sort -V <<<"$listed" | tail -1)
[[ -n $newest ]] || die "no usable release found"

# the commit a tag points at (peels annotated tags); the sha media type answers with bare text
resolve() {
  local sha
  sha=$(api -H 'Accept: application/vnd.github.sha' \
    "https://api.github.com/repos/$repo/commits/v$1") || die "could not resolve v$1"
  [[ $sha =~ ^[0-9a-f]{40}$ ]] || die "v$1 resolved to '$sha', not a commit"
  echo "$sha"
}

if [[ $newest == "$current" || $(printf '%s\n%s\n' "$current" "$newest" | sort -V | tail -1) != "$newest" ]]; then
  pinned=$(sed -nE 's/^ARG WSX_REF=([0-9a-f]{40})$/\1/p' "$cf")
  now=$(resolve "$current")
  [[ $now == "$pinned" ]] || die "tag v$current moved from $pinned to $now; pin unchanged, check upstream"
  echo "bump-wsx: already current ($current)"; exit 0
fi

ref=$(resolve "$newest")
runs=$(api -H 'Accept: application/vnd.github+json' \
  "https://api.github.com/repos/$repo/actions/workflows/release.yml/runs?head_sha=$ref&status=success&per_page=1") \
  || die "could not look up release.yml runs for $ref"
tested=$(jq -r --arg s "$ref" '[.workflow_runs[] | select(.head_sha == $s and .conclusion == "success")] | length' <<<"$runs") \
  || die "unexpected API response for release.yml runs"
[[ $tested -gt 0 ]] || die "v$newest ($ref) has no successful release.yml run; pin unchanged"

sed -i -E -e "s/^ARG WSX_VERSION=.*/ARG WSX_VERSION=${newest}/" \
          -e "s/^ARG WSX_REF=.*/ARG WSX_REF=${ref}/" "$cf"
echo "bump-wsx: $current -> $newest ($ref)"
