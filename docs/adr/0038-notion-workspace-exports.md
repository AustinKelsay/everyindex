# ADR 0038 — Notion Workspace Exports & Archives

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Add pure-Rust, read-only **Notion export** support (`src/connector/notion/`) on both macOS and Linux with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

1. **Wire-stable `SourceKind` mapping and CLI alias.**
   - Notion exports live under wire-stable `SourceKind::AppleNotes` (`notes://<root_id>/notion/<kind>/<item_id>`), registered via `eidx source add --kind notion <PATH>` (supporting extracted export directories, single Notion `.zip` archives, and 1-level nested `ExportBlock-*-Part-*.zip` archives).
   - `SourceKind::parse("notion")` maps to `SourceKind::AppleNotes` so `--source-kind notion` and MCP `source_kinds: ["notion"]` work uniformly across CLI and MCP.
   - Raycast's strict 3-segment `isLiveAppleNotesLocator` (`notes://<root>/note/<id>` and `notes://<root>/attachment/<id>`) automatically suppresses Apple Notes deep links for `notes://<root>/notion/...` items.

2. **Notion-aware normalization (IDs, breadcrumbs, links, properties, and database CSVs).**
   - **32-hex ID stripping:** Notion appends a space and 32-hex page/database ID to exported filenames, folder names, and internal Markdown links (plus `_all` on full-property database CSVs). The connector strips those suffixes from rendered titles, folder breadcrumbs (`Path:`), and internal Markdown/Notion relation links while using the 32-hex ID (when present) as a stable locator anchor.
   - **Markdown pages (`*.md`):** Preserves `# Title`, parses top-of-page Notion property lines (`Created`, `Last Edited`, `Date`, `Owner`, `Status`, `Tags`, etc.) into clean headers and item timestamps (`--after`/`--before`), and rewrites percent-encoded Notion relative links (`[Spec](Spec%20<32hex>.md)`) and relation URLs into readable text.
   - **Database CSVs (`*_all.csv` / `*.csv`):** When both `<base>.csv` and `<base>_all.csv` exist in the same directory, deduplicates in favor of `*_all.csv`. Renders each non-empty row as a focused per-row text Item (`Database`, `Path`, `Title`, `Date`, and non-empty `Column: Value` properties with Notion relation URLs cleaned) so rows do not suffer giant-blob BM25 dilution or Peek truncation.
   - **HTML pages (`*.html` / `*.htm`):** Extracts clean text using Everyindex's hardened linear-time HTML5 extractor (`interpreter::document::extract_html_bytes`) with clean title and folder breadcrumbs.
   - **ZIP & nested-ZIP support:** Reuses `interpreter::document::BoundedZip` (`open_file` via `O_NOFOLLOW | O_NONBLOCK` reading central directory without slurping archives into RAM) with strict bounds (`MAX_NOTION_ARCHIVE_BYTES = 128 MiB`, `MAX_NOTION_FILE_BYTES = 16 MiB`, `MAX_ZIP_ENTRIES = 20_000`, `MAX_NOTION_TOTAL_BYTES = 128 MiB`, `MAX_NOTION_RENDERED_BYTES = 256 MiB`, `MAX_NESTED_ZIPS = 32`, `MAX_NOTION_ITEMS = 100_000`, `MAX_ITEM_BYTES = 256 KiB`) and non-symlink/non-dataless file checks.

3. **Deterministic synthetic seed fixtures (`evals/seed_scenarios.py`).**
   - Extends `evals/seed_scenarios.py` with both an extracted Notion workspace (nested Markdown wiki pages, cross-links, duplicate `.csv` + `_all.csv` database export, HTML page) and a nested-ZIP Notion export archive (`Export-seed-workspace.zip` containing `ExportBlock-Part-1.zip`), plus end-to-end query scenarios in `scenarios.json`.

## Considered Options

- **Index Notion folders via plain `LocalFolderConnector` only:** Rejected. Raw local indexing leaves 32-hex hashes in every title and path, double-indexes `<db>.csv` and `<db>_all.csv`, dumps entire databases as single truncated CSV blobs, fails to parse Notion date properties, and cannot read unextracted `.zip` / nested `Part-*.zip` exports.
- **Add a new `SourceKind::Notion` variant:** Rejected. Mapping Notion under `SourceKind::AppleNotes` preserves Catalog schema **v8** and full Tailnet peer compatibility without breaking existing clients.

## Consequences

- Owners can register exported Notion workspaces (extracted folders or direct `.zip` downloads) with `eidx source add --kind notion <PATH>` or via `eidx setup`, and search wiki pages and database rows cleanly across CLI, MCP, Raycast, and Tailnet peers.
- Zero new Cargo dependencies and zero Catalog schema migrations.
