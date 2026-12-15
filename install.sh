#!/usr/bin/env bash
# Installs a prebuilt Everyindex (`eidx`) release for macOS Apple Silicon and Linux x86_64/arm64.
#
#   curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash
#   ./install.sh [--version v0.1.0] [--tarball PATH] [--prefix ~/.local]
#
# Installs:
#   <prefix>/bin/eidx
#   <prefix>/share/everyindex/helpers/warm_socket.py  (private socket transport)
#   <prefix>/share/everyindex/helpers/clipstral/   (Clipstral helper; its uv .venv is kept)
#   <prefix>/share/everyindex/helpers/rerank/     (optional local reranking helper)
#   <prefix>/share/{zsh,bash-completion,fish}/...  (shell completions)
#
# Only the files above are written. Your Catalog (~/.local/share/everyindex/catalog.sqlite)
# and every indexed Source are left untouched. Downloads are verified against the
# release's SHA-256 checksum. Uses `gh` when available,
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

Installs a prebuilt Everyindex (eidx) release for macOS Apple Silicon and Linux x86_64/arm64 into DIR
(default: ~/.local, or $EIDX_PREFIX): bin/eidx, the bundled Clipstral helper under
share/everyindex/helpers/clipstral/, the optional helpers/rerank/ helper, and shell completions. Your Catalog and Sources
are never touched. Release downloads are verified against their SHA-256 checksum.
USAGE
}
# Verifies `$1` against the first field of checksum file `$2`, whatever the file names.
verify_sha256() {
  local want got
  want="$(awk 'NR==1 {print $1}' "$2")"
  if command -v sha256sum >/dev/null; then
    got="$(sha256sum < "$1" | awk '{print $1}')"
  elif command -v shasum >/dev/null; then
    got="$(shasum -a 256 < "$1" | awk '{print $1}')"
  else
    die "install sha256sum or shasum to verify this release"
  fi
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

platform="$(uname -s)/$(uname -m)"
case "$platform" in
  Darwin/arm64) target=aarch64-apple-darwin ;;
  Linux/x86_64) target=x86_64-unknown-linux-gnu ;;
  Linux/aarch64|Linux/arm64) target=aarch64-unknown-linux-gnu ;;
  *) echo "unsupported platform $platform (expected macOS arm64 or Linux x86_64/arm64 with glibc)" >&2; exit 1 ;;
esac

work="$(mktemp -d)"
binary_tmp=""
cleanup() {
  if [[ -n "$binary_tmp" ]]; then rm -f "$binary_tmp"; fi
  rm -rf "$work"
}
trap cleanup EXIT

if [[ -z "$tarball" ]]; then
  asset_glob="eidx-*-$target.tar.gz"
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
      [[ -n "$version" ]] || die "could not resolve the latest release (check your network connection)"
    fi
    name="eidx-${version#v}-$target.tar.gz"
    base="https://github.com/$repo/releases/download/$version"
    say "downloading $name"
    curl -fsSL "$base/$name" -o "$work/$name"
    curl -fsSL "$base/$name.sha256" -o "$work/$name.sha256"
  fi
  assets=("$work"/eidx-*-"$target".tar.gz)
  tarball="${assets[0]}"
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
[[ -n "$src" && -x "$src/bin/eidx" ]] || die "tarball does not contain bin/eidx"
"$src/bin/eidx" --version >/dev/null || die "cannot run the packaged binary on $platform"

helper_dst="$prefix/share/everyindex/helpers/clipstral"
mkdir -p "$prefix/bin" "$helper_dst" \
  "$prefix/share/zsh/site-functions" "$prefix/share/bash-completion/completions" \
  "$prefix/share/fish/vendor_completions.d"

# Rename a complete new inode, even if the old binary is running or cached by macOS.
binary_tmp="$(mktemp "$prefix/bin/.eidx.XXXXXXXX")"
install -m 0755 "$src/bin/eidx" "$binary_tmp"
mv -f "$binary_tmp" "$prefix/bin/eidx"
binary_tmp=""
if [[ -f "$src/share/everyindex/helpers/warm_socket.py" ]]; then
  install -m 0644 "$src/share/everyindex/helpers/warm_socket.py" "$prefix/share/everyindex/helpers/warm_socket.py"
fi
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

installed_version="$("$prefix/bin/eidx" --version)"
say "installed $installed_version to $prefix/bin/eidx"
case ":$PATH:" in
  *":$prefix/bin:"*) ;;
  *) say "add $prefix/bin to your PATH in your shell profile" ;;
esac
echo
echo "Next steps:"
if [[ "$platform" == Darwin/* ]]; then
  echo "  brew install ffmpeg poppler uv"
  echo "  eidx doctor"
  echo "  eidx source add ~/Desktop --name desktop && eidx --visual sync"
else
  echo "  sudo apt install ffmpeg poppler-utils  # or sudo dnf install ffmpeg poppler-utils"
  echo "  eidx doctor"
  echo "  eidx source add ~/Documents --name documents && eidx sync"
  echo "  eidx peer service install --generate-token  # optional, after connecting Tailscale"
fi
