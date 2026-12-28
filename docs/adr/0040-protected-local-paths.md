# ADR 0040 — Protected local paths across Sources

- **Status** Accepted
- **Date** 2026-12-28

## Decision

Keep local paths out of every local folder and iCloud Drive Source in a Catalog. Standard harness storage, the process's `DISTILL_HOME` and recognizable archive layouts are automatic skips. A normal project named `distill` remains eligible. No Distill executable, provider, archive config parser or running service is required.

The Owner can use `eidx source protect --check PATH` to inspect a Catalog without creating or upgrading it. Counts cover Source roots above, at and below a path, existing Items including stale entries, and paths lacking an explicit rule. The check uses component boundaries and resolves existing ancestors for paths that do not exist yet. A private listing is available through `eidx source protect` with no arguments.

Adding a rule takes the Catalog mutation lock, stores the path and removes affected Items and derived data in one transaction. Sync loads the rules for every local and iCloud Source. The Connector checks the root's ancestors, directories before traversal and files including logical iCloud placeholders. Local materialization checks protected paths too. An ignore negation cannot undo this. Removing an explicit rule takes effect at the next Sync for otherwise eligible files.

Schema v9 adds `protected_paths`. The first writable upgrade clears old stale tree content and removes recognized session storage from the ordinary index. FTS and vector rows are removed before their owning rows. The underlying files stay in place. A read-only inspection of older Catalogs does not migrate them.

## Why a separate rule

[Per-Source globs](0028-source-ignore-rules-and-excludes.md) are useful for one tree. An independently registered child has its own rules. Protecting a path covers both Sources and any created later. An ordinary file result could otherwise bypass the fresh authorization and masking of [session retrieval](0039-distill-session-search.md).

An ordinary exclusion takes effect on Sync and retains stale metadata for old locators. Sync discards the derived content of stale tree Items. Peek returns no content, and an explicit locator cannot send an excluded Item to a Decision model. Explicit path protection removes the matching Item rows as well.

## Limits

Rules apply to one Catalog. Each host and additional copy needs its own check. A remote rclone Source still uses its own exclude patterns. Arbitrary text copied outside protected locations cannot be identified by path. Catalog cleanup does not erase old backups, previously delivered results or filesystem remnants. Protect the Catalog itself and its backups. No peer protocol, session collection or training behavior changes.
