#!/usr/bin/env bash
# Packages a built `eidx` into a release tarball plus a SHA-256 checksum file.
#
#   scripts/package-release.sh [--bin target/release/eidx] [--out dist] [--target TRIPLE]
#
# Layout (mirrors an install prefix, so `install.sh` and the Homebrew formula
# copy it as-is and `eidx` finds its helper at <prefix>/share/everyindex/...):
#   eidx-<version>-<target>/
#     bin/eidx
#     share/everyindex/helpers/warm_socket.py
#     share/everyindex/helpers/clipstral/{clipstral_embed.py,pyproject.toml,uv.lock,README.md}
#     share/everyindex/helpers/rerank/{rerank.py,pyproject.toml,uv.lock,README.md}
#     share/zsh/site-functions/_eidx
#     share/bash-completion/completions/eidx
#     share/fish/vendor_completions.d/eidx.fish
#     LICENSE  README.md
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
bin="$repo/target/release/eidx"
out="$repo/dist"
target=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin) bin="$2"; shift 2 ;;
    --target) target="${2:?--target requires a triple}"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    -h|--help) sed -n '2,15p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

[[ -x "$bin" ]] || { echo "missing executable $bin (run: cargo build --release --bin eidx)" >&2; exit 1; }
version="$("$bin" --version | awk '{print $2}')"
cargo_version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$repo/Cargo.toml" | head -n1)"
[[ "$version" == "$cargo_version" ]] || { echo "binary version $version != Cargo.toml $cargo_version" >&2; exit 1; }
if [[ -z "$target" ]]; then
  platform="$(uname -s)/$(uname -m)"
  case "$platform" in
    Darwin/arm64) target=aarch64-apple-darwin ;;
    Linux/x86_64) target=x86_64-unknown-linux-gnu ;;
    Linux/aarch64|Linux/arm64) target=aarch64-unknown-linux-gnu ;;
    *) echo "unsupported platform $platform (expected macOS arm64 or Linux x86_64/arm64 with glibc)" >&2; exit 1 ;;
  esac
fi
[[ "$target" =~ ^[a-zA-Z0-9_][a-zA-Z0-9_.-]*$ ]] || { echo "invalid target triple" >&2; exit 2; }
name="eidx-$version-$target"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
root="$stage/$name"
mkdir -p "$root/bin" "$root/share/everyindex/helpers/clipstral" \
  "$root/share/zsh/site-functions" "$root/share/bash-completion/completions" \
  "$root/share/fish/vendor_completions.d"

install -m 0755 "$bin" "$root/bin/eidx"
install -m 0644 "$repo/helpers/warm_socket.py" "$root/share/everyindex/helpers/warm_socket.py"
for f in clipstral_embed.py pyproject.toml uv.lock README.md; do
  install -m 0644 "$repo/helpers/clipstral/$f" "$root/share/everyindex/helpers/clipstral/$f"
done
mkdir -p "$root/share/everyindex/helpers/rerank"
for f in rerank.py pyproject.toml uv.lock README.md; do
  install -m 0644 "$repo/helpers/rerank/$f" "$root/share/everyindex/helpers/rerank/$f"
done
"$bin" completions zsh > "$root/share/zsh/site-functions/_eidx"
"$bin" completions bash > "$root/share/bash-completion/completions/eidx"
"$bin" completions fish > "$root/share/fish/vendor_completions.d/eidx.fish"
install -m 0644 "$repo/LICENSE" "$repo/README.md" "$root/"

mkdir -p "$out"
# Absolute, because tar runs from inside the staging directory below.
out="$(cd "$out" && pwd -P)"
tarball="$out/$name.tar.gz"
# Root-owned entries; COPYFILE_DISABLE keeps macOS AppleDouble (._*) files out.
if tar --version | grep -q 'GNU tar'; then
  owner=(--owner=0 --group=0)
else
  owner=(--uid 0 --gid 0)
fi
(cd "$stage" && COPYFILE_DISABLE=1 tar -czf "$tarball" "${owner[@]}" "$name")
if command -v sha256sum >/dev/null; then
  checksum=(sha256sum)
else
  checksum=(shasum -a 256)
fi
(cd "$out" && "${checksum[@]}" "$name.tar.gz" > "$name.tar.gz.sha256")
echo "$tarball"
