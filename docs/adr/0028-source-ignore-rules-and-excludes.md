# ADR 0028: `.eidxignore`, Built-in Cache Skips, and Per-Source `--exclude` Globs

- **Status:** Accepted
- **Date:** 2026-12-19

## Decision

Add first-class, zero-dependency ignore rules across all tree-based **Sources** (`local_folder`, `icloud_drive`, and `rclone`) combining built-in cache directory skips, read-only nested `.eidxignore` files, and Catalog-persisted per-Source `--exclude` globs (Catalog schema **v8**, no Tailnet peer protocol changes).

1. **Zero-dependency, linear-time glob & ignore engine (`src/connector/ignore.rs`).**
   - Supports gitignore-subset syntax: `#` comments (`\#` literal), blank lines, `!` negations, leading `/` root-anchoring, trailing `/` directory-only rules, interior `/` base-relative anchoring, `*` (single segment), `?` (single non-`/` char), `**` (zero or more segments), and `[abc]`/`[a-z]`/`[!a-z]` character classes, evaluated via non-backtracking linear/DP matching so crafted patterns cannot cause ReDoS.
   - Precedence (lowest to highest, last matching rule wins):
     1. Built-in default skips: `node_modules` and `__pycache__` directory names across `local_folder`, `icloud_drive`, and `rclone`, plus standard Cache Directory Tagging Specification (`CACHEDIR.TAG` containing `Signature: 8a477f597d28d172789f06886806bc55`) directories on local/iCloud trees (which skips Cargo `target/`, `pytest`, `mypy`, `ruff`, `ccache`, and `uv` caches automatically without false-positiving on personal folders named `target`).
     2. `.eidxignore` files in the Source root and nested subdirectories (`local_folder` and `icloud_drive`, parent before child). Files are read strictly as regular non-symlink files (opened with `O_NOFOLLOW | O_NONBLOCK` on Unix so FIFOs cannot hang scans) capped at 64 KiB, 1,024 rules per file, and 4,096 active rules along any ancestor chain; on iCloud Drive, evicted `.icloud` / `SF_DATALESS` files are never opened so scanning never triggers bulk cloud downloads.
     3. Per-Source `--exclude` patterns stored in the Catalog (highest precedence, enabling exclusion on read-only mounts and `rclone` remotes without writing files into the Source).
   - Early directory pruning skips descending into ignored directories in O(1) whenever no active `!` negation rule can re-include descendants inside that subtree.
2. **Additive Catalog schema v8 (`source_excludes`).**
   - Adds `source_excludes (source_id, position, pattern)` with `ON DELETE CASCADE`, leaving existing `sources` and `items` tables untouched (zero reindexing on upgrade from v7).
   - Read-only `Catalog::inspect_sources` checks for `source_excludes` before querying so un-migrated v7 Catalogs remain readable without writes.
   - `Source.exclude_patterns` serializes only when non-empty (`skip_serializing_if = "Vec::is_empty"`), preserving JSON backwards compatibility.
3. **CLI ergonomics (`eidx source add --exclude` and `eidx source exclude`).**
   - `eidx source add <ROOT> [--exclude PATTERN]...` validates patterns (non-empty, ≤256 bytes, no control chars, ≤256 patterns per Source) and rejects `--exclude` on non-tree app Sources (`apple_photos`, `apple_mail`, `calendar`, etc.).
   - `eidx source exclude <NAME> [--add PATTERN]... [--remove PATTERN]... [--clear]` inspects or updates excludes on existing tree Sources without removing or re-indexing unchanged Items; the next `eidx sync` automatically marks newly excluded Items `stale` and re-indexes un-excluded Items.

## Considered Options

- **Add the `ignore` / `globset` crate family:** Rejected. Everyindex keeps `Cargo.toml` lean and auditably minimal; a focused ~350-line pure-Rust glob/ignore matcher covers the exact gitignore subset needed with zero transitive dependency bloat and full control over `CACHEDIR.TAG`, iCloud `SF_DATALESS`, symlink-refusal, and byte caps.
- **Ignore any folder named `target`, `build`, or `dist` unconditionally:** Rejected. Personal document folders frequently contain folders named `target` or `build` (e.g., `Documents/Build Notes` or `target`). Detecting `CACHEDIR.TAG` catches Cargo `target/` and Python/C build caches accurately while `node_modules` and `__pycache__` have virtually zero personal-document false positives; anything else is one `--exclude` or `.eidxignore` line away.
- **Honor `.gitignore` automatically:** Rejected. Users routinely want Everyindex to search gitignored local exports, PDFs, notebooks, or scratch docs inside a repo; a dedicated `.eidxignore` file + `--exclude` keeps search inclusion explicit and unsurprising.

## Consequences

- Indexing home directories, dev workspaces, and `rclone` remotes skips `node_modules`, `__pycache__`, and `CACHEDIR.TAG` build caches out of the box and supports arbitrary per-folder or per-Source exclusions.
- Adding an exclude rule never deletes Source files (strictly read-only); the next Sync marks newly ignored Catalog Items `stale` and removes them from active search results.
- Catalog schema advances cleanly to **v8** with zero reindexing and zero peer protocol changes.

## Amendments / Current State

[ADR 0040](0040-protected-local-paths.md) adds Catalog-wide protection for local and iCloud paths in v9. The next Sync still applies per-Source rules. It also discards derived content for stale tree Items so old locators cannot return a previously excluded body.
