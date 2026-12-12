# Hill Climb #5 — Natural-language dates & places (`feat/hc5-dates-and-places`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0002, 0008, 0009, 0013.

## Problem & coverage findings

- **Catalog schema gap:** Schema v4 (`media_facts` v1) stored only `width`, `height`, `duration_ms`, and `aspect_ratio`, with no capture timestamp, GPS coordinates, or offline place name.
- **Local Apple Photos metadata availability (read-only schema audit, aggregate counts):**
  - `5,871 / 5,871` active assets (`100%`) have `ZASSET.ZDATECREATED`.
  - `3,632 / 5,871` (`62%`) have valid `ZLATITUDE` / `ZLONGITUDE` (excluding the `-180.0` sentinel).
  - `4,505 / 5,871` (`77%`) have a plain UTF-8 `ZMOMENT.ZTITLE` location title.
  - `3,463 / 5,871` (`59%`) carry a `bplist00` (`NSKeyedArchiver`) `ZADDITIONALASSETATTRIBUTES.ZREVERSELOCATIONDATA` blob containing `CNPostalAddress` (`_subLocality`, `_city`, `_state`, `_country`) and `PLRevGeoMapItem` names.

## Shipped changes

1. **Offline capture-date, GPS, and place extraction during Sync (`media_facts` v2, schema v5):**
   - `src/connector/apple_photos/revgeo.rs`: zero-dependency pure-Rust `bplist00` (`NSKeyedArchiver`) decoder for `ZREVERSELOCATIONDATA`, falling back to `ZMOMENT.ZTITLE`.
   - `src/interpreter/video/exif.rs`: pure-Rust JPEG `APP1 Exif\0\0` and TIFF EXIF parser (`DateTimeOriginal` / `CreateDate` / `DateTime` / `OffsetTimeOriginal` + GPS DMS), UTC civil-date arithmetic, ISO-8601 and ISO-6709 parsers.
   - `src/interpreter/video/probe.rs`: extracts `creation_time` and ISO-6709 `location` tags from `ffprobe`.
   - `src/catalog/schema.rs` & `src/catalog/media_facts.rs`: idempotent schema v4 → v5 migration adding `captured_at_ns`, `latitude`, `longitude`, `place_name`, and `idx_media_facts_captured_at`.
2. **Explicit CLI & MCP filters:**
   - `eidx search --after <date> --before <date> --place <text>` (`src/cli/mod.rs`, `src/cli/query.rs`) and MCP `search` `after`, `before`, `place` parameters (`src/mcp/mod.rs`).
   - `parse_date_bound` supports `YYYY`, `YYYY-MM`, `YYYY-MM-DD`, `"Month YYYY"`, seasons (`"summer 2024"`), and relative phrases (`"last week"`, `"last month"`, `"last year"`, `"last N days/months"`, `"yesterday"`, `"today"`).
3. **Conservative natural-language date & place parsing (`src/catalog/search/time_place.rs`, `src/catalog/search/mod.rs`):**
   - Explicit `--after` / `--before` / `--place`, pure-metadata NL queries (e.g., `"photos from March 2025"`), and Catalog-grounded place phrases (`"in Austin"` when the Catalog actually contains matching `place_name` rows) apply strict filters.
   - Topical NL time queries (e.g., `"tax return from 2024"`) promote items whose `media_facts.captured_at_ns` falls in the parsed window without excluding documents whose text mentions a year despite a later file modification date, and fall back to the residual topical query if lexical AND misses prepositions.
   - Ambiguity guards ignore bare `"may"`, `"march"`, `"fall"`, bare standalone years, and ungrounded `"in <topic>"` phrases.

## Discarded `dev` iteration

- **Hard-filtering topical NL time queries against `items.modified_ns`:** Regressed `main dev lexical` `mod:doc R@10` (`0.446 → 0.415`, 2 queries) because documents mentioning a past year in their body text often had newer file `mtime`s. Switched topical NL time cues to non-destructive `captured_at_ns` promotion while keeping explicit flags, pure-metadata queries, and Catalog-grounded places strict.

## Verification

- **Synthetic E2E (`tests/time_place_search_e2e.rs`):** Covers Apple Photos capture date & `bplist00`/`ZMOMENT` places, exact Oct 31 / Nov 1 date boundaries, leap day (`2024-02-29`), multi-word cities (`San Francisco`), MCP `after`/`before`/`place`, local JPEG EXIF capture date overriding fresh `mtime`, ambiguous English words (`"how may I march forward in fall"`), ungrounded `"in markdown"`, missing-metadata topical fallback (`"tax return from 2024"`), and empty explicit `--place`.
- **All 6 held-out quality gates (`--split all --check` on disposable snapshot copy):** `6/6 CHECK PASS`, `0` regressions across `main` (`lexical`, `semantic`, `rerank`) and `extra` (`lexical`, `semantic`, `rerank`).
