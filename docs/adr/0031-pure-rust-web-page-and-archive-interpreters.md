# ADR 0031 — Pure-Rust Saved Web Page & Archive Interpreters (`.html`, `.htm`, `.mhtml`, `.mht`, `.webarchive`)

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Extend the built-in, zero-external-tool `DocumentInterpreter` (`src/interpreter/document/`) with pure-Rust extraction for saved web pages and single-file web archives — **`.html`/`.htm`**, **`.mhtml`/`.mht`** (RFC 2557 MIME HTML), and Safari **`.webarchive`** (binary/XML property list) — under wire-stable `ItemMediaKind::Text`, reusing existing dependencies (`encoding_rs`, `quick-xml` HTML5 entity tables, `mailparse`, `plist`) with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

1. **Unified `DocumentFormat` & safe Mail boundary.**
   - Add `DocumentFormat::Html` (`.html`, `.htm`, `text/html`, `application/xhtml+xml`), `DocumentFormat::Mhtml` (`.mhtml`, `.mht`, `application/x-mimearchive`, `multipart/related`), and `DocumentFormat::WebArchive` (`.webarchive`, `application/x-webarchive`).
   - Automatically enables indexing and `format:html` (folding `.htm` → `html`), `format:mhtml` (folding `.mht` → `mhtml`), and `format:webarchive` search across LocalFolder, iCloud Drive, `rclone`, Mail attachments, Messages attachments, and Notes attachments.
   - `AppleMailConnector` (`src/connector/apple_mail/media.rs`) explicitly excludes MIME container parts (`multipart/*`, including truncated `multipart/related` parts) and inline `text/html` / `application/xhtml+xml` email bodies (even when carrying a `filename`/`name` parameter) from attachment extraction; only explicit HTML attachments (`Content-Disposition: attachment`) and archive attachments (`.mhtml`/`.webarchive`) become attachment Items.
   - Explicit plain-text extensions (`.txt`, `.md`, etc.) never sniff as HTML, MHTML, or WebArchive. Extensionless sniffing recognizes `<!doctype html` / `<html` (even after leading HTML comments or `<?xml ...?>`), anchored RFC 5322 `MIME-Version:` + `Content-Type: multipart/related` headers (MHTML), and streaming top-level `WebMainResource` dictionary keys in `bplist00` or XML plists (WebArchive).

2. **Bounded, linear-time, offline extraction (`src/interpreter/document/web.rs`).**
   - Reads at most `limits.max_total_decompressed_bytes` (32 MiB) per file via an `O_NONBLOCK` regular-file descriptor check (preventing FIFO hangs and oversized allocations), and enforces `limits.max_entry_bytes` (16 MiB) on decoded HTML payloads and `limits.max_output_bytes` on emitted UTF-8 text.
   - Never fetches remote URLs, never executes scripts, and never resolves external stylesheets or subresources.
   - **HTML5 extraction:** Detects encoding from BOM, archive/MIME hints, or `<meta charset>` / `<meta http-equiv="content-type">` via `encoding_rs` (mapping ASCII-prescanned UTF-16 labels to UTF-8 per WHATWG HTML5 §13.2.3.3). Extracts bounded metadata (`Title`, HTTP(S) `URL` without credentials, `Author`, `Keywords`, `Description`) from `<title>`, `<meta>`, and `<link rel="canonical">`. Skips `<head>` (with HTML5 implicit `</head>` close), `<script>`, `<style>`, `<noscript>`, `<template>`, `<svg>`, `<iframe>`, `<object>`, `<canvas>`, `<audio>`, `<video>` subtrees, and void `<embed>` tags in linear O(N) time (respecting HTML5 raw-text scanning for `<script>`/`<style>`/`<title>`/`<textarea>`, abrupt comments `<!-->`/`<!--->`, and `=`-bound quoted attributes). Only parses attributes on `<meta>` and `<link>` so SingleFile exports with multi-megabyte `data:image/...` attributes skip cleanly in constant memory. Decodes numeric and HTML5 named entities via `quick_xml::escape::resolve_html5_entity` with byte-safe bounded lookahead, emitting clean newlines for block tags and tabs for table cells.
   - **MHTML extraction:** Pre-checks multipart boundary occurrence count before invoking `mailparse` (preventing part-count memory amplification), strips optional leading UTF-8 BOM, bounds MIME depth (16) and part count (1,024), honors `multipart/related` `start` Content-ID (falling back to the first `text/html` / `application/xhtml+xml` part), sanitizes `Content-Location` / `Snapshot-Content-Location` URLs before fallback so `cid:` never shadows an HTTP(S) URL, preserves `Subject`, decodes transfer encodings, and fails closed on non-MIME or HTML-less archives.
   - **Safari `.webarchive` extraction:** Streams binary (`bplist00`) or XML property lists via `plist::from_reader` with custom bounded `serde::de::DeserializeSeed` visitors (zero `plist::Value` tree allocation, immune to bplist DAG OOM bombs and recursive Drop stack overflows) with hard caps on node count (65,536), nesting depth (32), and cumulative decoded bytes (32 MiB), extracting `WebMainResource` (`WebResourceData`, `WebResourceMIMEType`, `WebResourceTextEncodingName`, HTTP(S) `WebResourceURL`) plus bounded `WebSubframeArchives` (max depth 4, max 32 subframes), and failing closed on malformed plists or unsupported binary main resources.

## Considered Options

- **Index `.html` with `PlainTextInterpreter`:** Rejected. Raw `<script>`, `<style>`, `<svg>`, base64 `data:` URIs, and markup tags flood FTS5 indexes, snippets, and embeddings with noise.
- **Add an external HTML DOM crate (`scraper` / `html5ever`) or shell out to `textutil` / `pandoc`:** Rejected. Adds heavy transitive dependencies or macOS-only external tools; a single-pass, bounded pure-Rust scanner handles real-world HTML5, SingleFile dumps, MHTML, and `.webarchive` identically on macOS and Linux with zero new dependencies.

## Consequences

- Saved web pages, SingleFile exports, browser MHTML snapshots, and macOS Safari `.webarchive` files become cleanly searchable by title, source URL, metadata, and article body across both macOS and Linux with zero extra dependencies or schema changes.
- Existing Catalog items require no migration; previously skipped `.html`/`.htm`/`.mhtml`/`.mht`/`.webarchive` files index automatically on the next `eidx sync`.
