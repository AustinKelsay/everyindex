# ADR 0022: Structured Outer-Header Mail Message-ID Provenance

**Status:** Accepted  
**Date:** 2026-12-18

## Decision

Store verified RFC 5322 outer-header `Message-ID` values for Apple Mail message **Items** in a sparse Catalog v7 `mail_metadata` table and expose them as `PeekResult.message_id`, rather than scraping `Message-ID:` lines out of rendered Mail text excerpts.

1. **Strict raw outer-header extraction (`src/connector/apple_mail/message_id.rs`):**
   - `AppleMailConnector` inspects only top-level `Message-ID` headers (`mail.headers.get_all_headers("Message-ID")`) using raw un-decoded header bytes (`get_value_raw()`), never RFC 2047-decoded strings, MIME subparts (`message/rfc822`), or message bodies.
   - Zero or multiple outer `Message-ID` headers yield `None`. A single header must match RFC 5322 §3.6.4 (`[CFWS] "<" id-left "@" id-right ">" [CFWS]`) within 512 bytes and is stored in canonical `<id-left@id-right>` form.
   - Only message locators (`mail://<root>/msg/<rel>`, including cloud-only `.partial.emlx` with intact outer headers) record `message_id`; embedded (`att/`) and sidecar (`side/`) attachments never receive one.
   - Rendered Mail header values (`Mailbox`, `Subject`, `From`, `To`, `Cc`, `Date`, `Message-ID`) also flatten decoded newlines and control characters so an RFC 2047-encoded field cannot inject synthetic header lines into stored text.

2. **Additive Catalog v7 storage and zero-rework backfill (`src/catalog/`):**
   - `mail_metadata(item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE, message_id TEXT NOT NULL)` is populated during Apple Mail `Sync` independently of content hashes, so upgrading a v6 Catalog backfills unchanged messages on the next normal Sync without re-running Interpreters or embeddings.
   - Stale Mail Items delete their `mail_metadata` row so retracted messages never expose a `Message-ID` on Peek.
   - Read-only `Peek` checks for table presence so un-migrated v6 Catalogs remain readable (`message_id: None`) until their next read-write Sync.

3. **Surface exposure and peer validation:**
   - `PeekResult.message_id` (`skip_serializing_if = "Option::is_none"`) is emitted on `eidx peek --json`, human `eidx peek` (`message_id: ...`), MCP `peek`, and Tailnet peer `/v1/peek`, including when text excerpts are truncated (`--max-chars 1000`) or omitted (`views: ["metadata"]`).
   - `PeerClient::peek` rejects any remote payload whose `message_id` is non-canonical, malformed, attached to a stale Item, or attached to a non-Mail message locator.

## Considered Options

- **Scrape `Message-ID:` from rendered `Peek` text:** Fails on two counts: RFC 2047-decoded `Subject`/`Date` headers can inject fake `Message-ID:` lines before or without a real header, and ordinary emails longer than 1,000 characters return truncated excerpts.
- **Store `message_id` as a searchable `Interpretation`:** Pollutes FTS5 and excerpt views with a machine identifier better kept as structured metadata on `PeekResult`.
- **Re-read `.emlx`/`.eml` files on disk during `peek`:** Violates Catalog-only read-only Peek (ADR 0002 / ADR 0004) and fails when the Mail store is offline or queried over a Tailnet peer.

## Consequences

- Downstream callers (such as Raycast or Agents) get tamper-resistant, RFC 5322-validated `Message-ID` provenance for `message://%3C...%3E` links even on truncated or metadata-only Peeks.
- Older v6 Catalogs continue working read-only (`message_id: None`) and upgrade automatically without re-indexing unchanged messages.
- Existing non-Mail Peeks and Mail messages without a unique valid outer `Message-ID` emit identical JSON to v6.
