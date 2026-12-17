#!/usr/bin/env bash
# fetch.sh DEST: the pinned Mousehop source with this directory's patches applied.
# Runs in the image build and on the Mac (bash 3.2).
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: $0 DEST" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd)
ref=$(cat "$here/REF")
rm -rf "$1"
git clone -q https://github.com/jondkinney/mousehop "$1"
git -C "$1" checkout -q --detach "$ref"
for patch in "$here"/*.patch; do
  git -C "$1" apply "$patch"
  echo "applied ${patch##*/}"
done
