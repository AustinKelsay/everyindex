# ADR 0021: Multi-Browser Discovery and Gecko (`places.sqlite`) Support

- **Status:** Accepted
- **Date:** 2026-12-17

## Context

[ADR 0009](0009-native-macos-apple-and-rclone-external-connectors.md) introduced the read-only `BrowserConnector` (`SourceKind::Browser`) covering Chromium (`History`, `Bookmarks`) and Safari (`History.db`, `Bookmarks.plist`), with auto-discovery limited to macOS `Ardia/Default` and `Safari`.

Owners commonly use multiple desktop browsers and profiles across macOS and Linux — including Arc, Dia, Google Chrome, Brave, Microsoft Edge, Vivaldi, Chromium, Firefox, and Zen — and expect `eidx source add --kind <browser>`, `eidx doctor`, and `eidx setup` to discover them without manual path lookups while keeping Everyindex's read-only and diagnostic-redaction guarantees intact.

## Decision

1. **Add read-only Gecko (`places.sqlite`) support inside `BrowserConnector`:**
   - Snapshot `places.sqlite` via `sqlite_ro::snapshot` so active WAL/locked Firefox and Zen profiles are read safely without mutating Source files.
   - Index bookmarks from `moz_bookmarks` joined with `moz_places` (resolving folder paths while skipping synthetic `root________`, excluding the `tags________` tag-mirror subtree, and guarding against parent cycles) and titled, non-hidden visited history from `moz_places`.
   - Convert Gecko Unix microsecond timestamps to Unix nanoseconds and merge into the same canonical-URL `Pages` map used by Chromium and Safari (bookmarks take precedence over history; credentials and fragments are stripped; non-HTTP(S) schemes are ignored).
2. **Expand cross-platform multi-profile discovery:**
   - Discover Chromium profiles (`Default`, then numerically sorted `Profile N` directories containing regular `History`, `Bookmarks`, or `AccountBookmarks` files, skipping `System Profile`, `Guest Profile`, non-numeric directories, and symlinks) for Ardia, Arc, Dia, Chrome, Brave, Edge, Vivaldi, and Chromium on macOS and Linux (`$XDG_CONFIG_HOME` / `~/.config`, Snap, and Flatpak roots).
   - Discover Gecko profiles for Firefox and Zen by parsing `profiles.ini` and `installs.ini` (including bare install-hash sections, rejecting path traversal and symlinked ancestors) with fallback scanning for directories containing a regular `places.sqlite` file across standard, Snap, and Flatpak roots, ordering the default profile first.
   - Preserve macOS priority (`Ardia` -> `Safari` -> remaining detected browsers) for `--kind browser`, and route family-specific CLI aliases (`--kind chrome`, `--kind firefox`, `--kind zen`, `--kind arc`, `--kind dia`, `--kind brave`, `--kind edge`, `--kind vivaldi`, `--kind chromium`, `--kind safari`, `--kind ardia`) to that browser's default profile.
3. **Preserve diagnostic redaction and wire compatibility:**
   - Keep `SourceKind::Browser` (`"browser"`), `browser://<root_id>/<url_hash>` locators, and Catalog schema v6 unchanged.
   - Emit only fixed browser family labels and ordinal profile markers (such as `"Chrome (profile 2)"`) in `eidx doctor` and `eidx setup --dry-run`; never disclose profile directory names, hashes, custom profile names, or filesystem paths.

## Consequences

- Owners on macOS and Linux can discover and register bookmarks and history across 11 major desktop browsers and multiple profiles with zero new dependencies, zero schema migrations, and zero browser process or network access.
- Existing `browser://` locators, Tailnet peer protocols, and macOS `Ardia`/`Safari` defaults remain 100% backward compatible.
- Proprietary browser sidebar stores (such as Arc's `StorableSidebar.json`) and Windows paths remain out of scope and can be added incrementally later.
