# ADR 0024: Cross-platform Mail (Thunderbird, Mbox, and Maildir)

- **Status:** Accepted
- **Date:** 2026-12-18

## Decision

Expand `AppleMailConnector` (wire kind `apple_mail`) to index read-only **Maildir**, **Mbox** (single `.mbox` files, `.mbox` directory bundles, and Thunderbird `.msf`-paired extensionless folders), and **Thunderbird** profiles on both macOS and Linux, without adding a new `SourceKind`, Catalog schema migration, or peer protocol change.

1. **Unified `apple_mail` Source kind and CLI aliases.** Maildir trees, `.mbox` exports (e.g., Gmail Takeout), and Thunderbird profiles register under `SourceKind::AppleMail` (`"apple_mail"`), inheriting natural-language email routing (`"emails from Sarah"`), Contacts/participant resolution, verified RFC 5322 `Message-ID` provenance (ADR 0022), embedded attachment indexing, and zero-write idle Syncs. Add `--kind thunderbird`, `--kind mbox`, and `--kind maildir` aliases alongside `--kind mail` / `--kind apple-mail`.
2. **Collision-free message and attachment locators.** Keep existing Apple Mail locators (`mail://<root>/msg/<rel>`, `att/<rel>#<part>`, `side/<rel>`) untouched and add unambiguous sub-namespaces:
   - Maildir messages: `mail://<root>/maildir/<rel>` (embedded attachments: `mail://<root>/maildir-att/<part>/<rel>`).
   - Mbox messages: `mail://<root>/mbox/<offset>:<len>/<rel>` (embedded attachments: `mail://<root>/mbox-att/<offset>:<len>/<part>/<rel>`), placing the fixed numeric span before `<rel>` so filenames containing `@`, `:`, or `#` never collide with span or Segment (`#start-end`) parsing.
   - Update `is_mail_message_locator` to accept `msg/` (`.eml`/`.emlx`), `maildir/`, and `mbox/` message locators while continuing to reject attachments, sidecars, traversal segments, control characters, and `peer://` prefixes. Keep Raycast's macOS `Open in Mail` (`message://`) scoped to Apple Mail `msg/` locators.
3. **Bounded streaming Mbox reader.** Scan Mbox files line-by-line via buffered streaming (`BufReader`) with strict `From ` envelope detection, body-only `>From ` unescaping (leaving outer headers untouched for `Message-ID` provenance), Thunderbird `X-Mozilla-Status` expunged-message (`0x0008`) filtering, and a 32 MiB per-message bound so multi-gigabyte exports never load into RAM at once. `materialize()` seeks directly to `(offset, len)` in O(1) after verifying the preceding `From ` line boundary and file bounds.
4. **Hardened Thunderbird profile discovery.** Discover Thunderbird profiles under `~/Library/Thunderbird` (macOS) and `~/.thunderbird`, `~/.var/app/org.mozilla.Thunderbird/.thunderbird`, and `~/snap/thunderbird/common/.thunderbird` (Linux) using the same `profiles.ini`/`installs.ini` precedence and component-by-component symlink-free anchor validation established in ADR 0021. Surface discovered profiles with redacted labels in `eidx doctor` (`mail_profiles`) and unchecked in `eidx setup` without reading message contents.

## Considered Options

- **Add a separate `SourceKind::Thunderbird` / `SourceKind::Maildir`:** Rejected. Splitting email across multiple `SourceKind`s would break wire compatibility with older Tailnet peers, duplicate Contacts/participant SQL joins, duplicate natural-language email scoping, require a Catalog schema or MCP/Raycast contract update, and force users to know which storage backend an email came from.
- **Load whole Mbox files into memory during `scan()` and `materialize()`:** Rejected. Real-world Gmail Takeout and Thunderbird archives routinely exceed 1–2 GB; streaming line-by-line during `scan()` and seeking directly to `(offset, len)` during `materialize()` keeps memory bounded per message.
- **Use `#<offset>-<len>` at the end of Mbox locators:** Rejected. `Catalog::resolve_item_and_segment` parses trailing `#<start>-<end>` as audio/video Segment locators; placing `<offset>:<len>` before `<rel>` eliminates all ambiguity with both Segment suffixes and arbitrary filenames.

## Consequences

- Linux and cross-platform users gain first-class local email search, participant filtering, Contacts resolution, attachment extraction, and verified RFC 5322 `Message-ID` provenance under `eidx source add --kind thunderbird|mbox|maildir|mail`.
- Catalog schema remains **v7**; existing Apple Mail Catalogs, Tailnet peers, MCP schemas, and Raycast deep links remain 100% backward compatible.
- Single-file `.mbox` exports are accepted directly by `Catalog::register_source` and `eidx setup`.
- Compacting a Thunderbird folder shifts Mbox byte offsets and naturally re-indexes the affected folder on the next Sync, while uncompacted appends keep all earlier message offsets and content hashes unchanged.
