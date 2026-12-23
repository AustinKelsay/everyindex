# Releasing Everyindex

Releases are tag-driven. `.github/workflows/release.yml` builds `eidx` natively on Apple Silicon macOS and x86_64 and arm64 Ubuntu. Each runner packages its binary with `scripts/package-release.sh` and smoke-tests `install.sh`. Once all three succeed, one job publishes the three tarballs and their `.sha256` files.

1. Bump `version` in `Cargo.toml` (and `Cargo.lock` via `cargo check`) on a branch, merge it.
2. Tag `main` and push the tag:

   ```bash
   git tag -a v0.1.0 -m "Everyindex v0.1.0" && git push origin v0.1.0
   ```

3. When the Release workflow is green, attach the widescreen guide PDF and product walkthrough video (built locally; neither binary is committed):

   ```bash
   CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/video/render.mjs
   CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/build.mjs
   gh release upload v0.9.0 guides/everyindex-guides.pdf guides/video/out/everyindex-explainer.mp4
   ```

4. Point the Homebrew formula at the new tarball and open a PR with the change:

   ```bash
   scripts/update-formula.sh v0.1.0
   ```

5. Verify an install from the published assets:

   ```bash
   ./install.sh --version v0.1.0 --prefix "$(mktemp -d)"
   brew tap AustinKelsay/everyindex https://github.com/AustinKelsay/everyindex && brew install eidx
   ```

Install paths: the repository is public, so Homebrew and anonymous `curl | bash` installs need
no GitHub login. `install.sh` still uses an authenticated `gh` when one is available.
