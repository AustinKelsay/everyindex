#!/usr/bin/env bash
# Points Formula/eidx.rb at a published release tarball and its SHA-256.
#
#   scripts/update-formula.sh v0.1.0
set -euo pipefail
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tag="${1:?usage: scripts/update-formula.sh <tag>}"
version="${tag#v}"
name="eidx-$version-aarch64-apple-darwin.tar.gz"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
gh release download "$tag" --repo AustinKelsay/everyindex --dir "$work" --pattern "$name.sha256"
sha="$(awk '{print $1}' "$work/$name.sha256")"
[[ "$sha" =~ ^[0-9a-f]{64}$ ]] || { echo "bad checksum: $sha" >&2; exit 1; }
formula="$repo_root/Formula/eidx.rb"
sed -i '' -E \
  -e "s#^  url \".*\"#  url \"https://github.com/AustinKelsay/everyindex/releases/download/$tag/$name\"#" \
  -e "s#^  sha256 \".*\"#  sha256 \"$sha\"#" \
  "$formula"
grep -E '^  (url|sha256) ' "$formula"
