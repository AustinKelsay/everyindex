# 03 — Release Packaging, Install Paths, and Guide Refresh

**Status:** done

## Requirements

1. `.github/workflows/release.yml` on `v*` tags: build `eidx` for `aarch64-apple-darwin`, package `eidx-<version>-aarch64-apple-darwin.tar.gz` with `bin/eidx`, `share/everyindex/helpers/clipstral/{clipstral_embed.py,pyproject.toml,uv.lock}`, shell completions, `LICENSE`, and `README.md`; publish SHA-256 checksums and the guide PDF as release assets.
2. `install.sh`: downloads a release tarball (or installs from a local tarball), verifies its checksum, installs `eidx` to `~/.local/bin` and the helper to `~/.local/share/everyindex/helpers/clipstral/` (already on the helper resolution path).
3. `Formula/eidx.rb`: Homebrew formula installing the same layout, tappable with `brew tap AustinKelsay/everyindex https://github.com/AustinKelsay/everyindex`.
4. Helper resolution also finds Homebrew's `<prefix>/share/everyindex/helpers/clipstral/`.
5. Guide refresh: regenerate `guide/GUIDE.md`, `guide/index.html`, and captures so they cover `doctor`, `status`, `compact`, `source remove`, `completions`, and event-driven `watch`. Stop tracking `guide/everyindex-guide.pdf` (ship it as a release asset).
6. GitHub repo metadata: topics and homepage.

## Comments

- The guide PDF is attached to each release manually (`RELEASING.md` step 3) rather than built in the release workflow, because the build needs Chrome and the captured session; the workflow publishes the tarball and checksum.
- Repo topics are set. The homepage is left empty until a public page exists (the repository is private; GitHub Pages on a private repo needs a paid plan).
