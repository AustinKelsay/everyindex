#!/usr/bin/env bash
# Installs a prebuilt Everyindex (`eidx`) release for macOS Apple Silicon.
#
#   curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash
#   ./install.sh [--version v0.1.0] [--tarball PATH] [--prefix ~/.local]
#
# Installs:
#   <prefix>/bin/eidx
#   <prefix>/share/everyindex/helpers/clipstral/   (Clipstral helper; its uv .venv is kept)
#   <prefix>/share/everyindex/helpers/rerank/     (optional local reranking helper)
#   <prefix>/share/{zsh,bash-completion,fish}/...  (shell completions)
#
# Only the files above are written. Your Catalog (~/.local/share/everyindex/catalog.sqlite)
# and every indexed Source are left untouched. Downloads are verified against the
# release's SHA-256 checksum. Uses `gh` when available (works for private repos),
# otherwise `curl`.
set -euo pipefail

repo="AustinKelsay/everyindex"
version="latest"
tarball=""
prefix="${EIDX_PREFIX:-$HOME/.local}"

say() { printf 'eidx install: %s\n' "$*"; }
die() { printf 'eidx install: error: %s\n' "$*" >&2; exit 1; }
usage() {
  cat <<'USAGE'
Usage: install.sh [--version vX.Y.Z] [--tarball PATH] [--prefix DIR]

Installs a prebuilt Everyindex (eidx) release for macOS Apple Silicon into DIR
(default: ~/.local, or $EIDX_PREFIX): bin/eidx, the bundled Clipstral helper under
share/everyindex/helpers/clipstral/, the optional helpers/rerank/ helper, and shell completions. Your Catalog and Sources
are never touched. Release downloads are verified against their SHA-256 checksum.
USAGE
}
# Verifies `$1` against the first field of checksum file `$2`, whatever the file names.
verify_sha256() {
  local want got
  want="$(awk 'NR==1 {print $1}' "$2")"
  got="$(shasum -a 256 "$1" | awk '{print $1}')"
  [[ "$want" =~ ^[0-9a-f]{64}$ ]] || die "malformed checksum file: $2"
  [[ "$want" == "$got" ]] || die "checksum mismatch for $(basename "$1") (expected $want, got $got)"
  say "checksum verified"
}
need_value() { [[ $# -ge 2 && -n "$2" ]] || die "$1 requires a value (see --help)"; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --version) need_value "$@"; version="$2"; shift 2 ;;
    --tarball) need_value "$@"; tarball="$2"; shift 2 ;;
    --prefix) need_value "$@"; prefix="$2"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done
# Accept both `0.1.0` and `v0.1.0`.
[[ "$version" == "latest" || "$version" == v* ]] || version="v$version"

[[ "$(uname -s)" == "Darwin" ]] || die "prebuilt releases are macOS-only; build from source with cargo on other platforms"
[[ "$(uname -m)" == "arm64" ]] || die "prebuilt releases target Apple Silicon (arm64); build from source with cargo"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [[ -z "$tarball" ]]; then
  asset_glob="eidx-*-aarch64-apple-darwin.tar.gz"
  if command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1; then
    tag_args=()
    [[ "$version" != "latest" ]] && tag_args=("$version")
    say "downloading ${version} release with gh"
    gh release download ${tag_args[@]+"${tag_args[@]}"} --repo "$repo" --dir "$work" \
      --pattern "$asset_glob" --pattern "$asset_glob.sha256"
  else
    if [[ "$version" == "latest" ]]; then
      version="$(curl -fsSL "https://api.github.com/repos/$repo/releases/latest" \
        | sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' | head -n1)"
      [[ -n "$version" ]] || die "could not resolve the latest release (private repo? install and log in to gh)"
    fi
    name="eidx-${version#v}-aarch64-apple-darwin.tar.gz"
    base="https://github.com/$repo/releases/download/$version"
    say "downloading $name"
    curl -fsSL "$base/$name" -o "$work/$name"
    curl -fsSL "$base/$name.sha256" -o "$work/$name.sha256"
  fi
  tarball="$(ls "$work"/eidx-*-aarch64-apple-darwin.tar.gz | head -n1)"
  [[ -f "$tarball.sha256" ]] || die "release is missing its .sha256 checksum"
  verify_sha256 "$tarball" "$tarball.sha256"
else
  [[ -f "$tarball" ]] || die "no such tarball: $tarball"
  if [[ -f "$tarball.sha256" ]]; then
    verify_sha256 "$tarball" "$tarball.sha256"
  else
    say "warning: no $(basename "$tarball").sha256 next to the tarball; installing UNVERIFIED"
  fi
fi

tar -xzf "$tarball" -C "$work"
src="$(find "$work" -mindepth 1 -maxdepth 1 -type d -name 'eidx-*' | head -n1)"
[[ -x "$src/bin/eidx" ]] || die "tarball does not contain bin/eidx"

helper_dst="$prefix/share/everyindex/helpers/clipstral"
mkdir -p "$prefix/bin" "$helper_dst" \
  "$prefix/share/zsh/site-functions" "$prefix/share/bash-completion/completions" \
  "$prefix/share/fish/vendor_completions.d"

install -m 0755 "$src/bin/eidx" "$prefix/bin/eidx"
# Replace helper sources but keep an existing uv-managed .venv for fast upgrades.
for f in "$src/share/everyindex/helpers/clipstral/"*; do
  install -m 0644 "$f" "$helper_dst/$(basename "$f")"
done
if [[ -d "$src/share/everyindex/helpers/rerank" ]]; then
  mkdir -p "$prefix/share/everyindex/helpers/rerank"
  for f in "$src/share/everyindex/helpers/rerank/"*; do
    install -m 0644 "$f" "$prefix/share/everyindex/helpers/rerank/$(basename "$f")"
  done
fi
install -m 0644 "$src/share/zsh/site-functions/_eidx" "$prefix/share/zsh/site-functions/_eidx"
install -m 0644 "$src/share/bash-completion/completions/eidx" "$prefix/share/bash-completion/completions/eidx"
install -m 0644 "$src/share/fish/vendor_completions.d/eidx.fish" "$prefix/share/fish/vendor_completions.d/eidx.fish"

say "installed $("$prefix/bin/eidx" --version) to $prefix/bin/eidx"
case ":$PATH:" in
  *":$prefix/bin:"*) ;;
  *) say "add $prefix/bin to your PATH, e.g.: echo 'export PATH=\"$prefix/bin:\$PATH\"' >> ~/.zshrc" ;;
esac
cat <<EOF

Next steps:
  brew install ffmpeg poppler uv     # media, PDF, and Clipstral helper tools
  eidx doctor                        # check tools, permissions, and models
  eidx source add ~/Desktop --name desktop && eidx --visual sync
EOF
