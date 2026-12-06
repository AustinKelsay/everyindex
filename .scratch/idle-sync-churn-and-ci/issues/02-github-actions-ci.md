# 02: Add GitHub Actions CI workflow

**What to build:** Add `.github/workflows/ci.yml` running `cargo clippy --all-targets -- -D warnings`, `cargo test --quiet`, and `cargo build --release --bin oe --bin oe-eval` on `macos-15` (with `ffmpeg` and `poppler` installed via Homebrew) on pushes to `main` and pull requests.

**Blocked by:** None.

**Status:** done

- [x] `.github/workflows/ci.yml` triggers on `push` to `main` and `pull_request`
- [x] Installs `ffmpeg` and `poppler` on `macos-15`, caches Cargo dependencies, and runs clippy (`-D warnings`), `cargo test --quiet`, and release build for `oe` and `oe-eval`
- [x] YAML syntax validated locally
