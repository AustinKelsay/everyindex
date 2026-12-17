# Browser Connector Expansion (Major Browsers + Multi-Profile + Firefox/Zen)

**Status:** in-progress  
**ADR:** [0021-multi-browser-and-gecko-profile-discovery.md](../../docs/adr/0021-multi-browser-and-gecko-profile-discovery.md)

## Goal

Expand the read-only `BrowserConnector` (`SourceKind::Browser`) beyond Ardia and Safari so Owners on macOS and Linux can discover and index bookmarks and titled history from:

- **Chromium-family browsers (multi-profile):** Ardia, Arc, Dia, Google Chrome, Brave, Microsoft Edge, Vivaldi, and Chromium (`Default`, `Profile 1`, `Profile 2`, ...).
- **Safari:** macOS `~/Library/Safari` (`History.db`, `Bookmarks.plist`).
- **Gecko-family browsers (multi-profile):** Firefox and Zen (`places.sqlite`, discovered via `profiles.ini` / `installs.ini` and profile directories).

## Invariants

- Read-only in place (ADR 0011): never launches a browser, makes network calls, writes to profile directories, or reads cookies, sessions, passwords, or page bodies.
- Uses `sqlite_ro::snapshot` for `places.sqlite`, `History`, and `History.db` so live WAL/locked databases never fail or mutate the Source.
- Zero Catalog schema migrations (stays v6) and zero Tailnet peer protocol changes (`SourceKind::Browser`, `browser://<root_id>/<url_hash>`).
- Strict diagnostic redaction: `eidx doctor` and `eidx setup --dry-run` emit only fixed browser labels and ordinal profile markers (e.g. `"Chrome (profile 2)"`), never profile directory hashes, custom profile names, emails, or filesystem paths.
- Backward-compatible discovery order on macOS (`Ardia` -> `Safari` -> remaining detected browsers) and family-specific CLI aliases (`--kind chrome`, `--kind firefox`, `--kind zen`, `--kind arc`, `--kind dia`, `--kind brave`, `--kind edge`, `--kind vivaldi`, `--kind chromium`, `--kind safari`, `--kind ardia`, `--kind browser`).

## Out of Scope

- Reading browser cookies, autofill, saved passwords, open tabs, or full page HTML bodies.
- Browser-specific proprietary sidebar formats (e.g. Arc `StorableSidebar.json`).
- Windows profile discovery paths.
