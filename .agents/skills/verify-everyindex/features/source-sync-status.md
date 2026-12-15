# Source registration, Sync, and Catalog status

Source management lets an Owner register folders or structured exports (`.vcf` Contacts, `.ics` Calendar/Reminders) into the local **Catalog**, run idempotent incremental **Sync**, inspect totals with `status`, reclaim SQLite space with `compact`, and remove a **Source** without ever copying or altering files on disk.

## Sub-features

- `source-add-and-list` registers a new Source (such as a `.vcf` Contacts export or `.ics` Calendar export) and displays it in `eidx source list`.
- `sync-incremental-and-idle` indexes new Items on the first Sync and completes a repeat idle Sync with zero updates and zero errors.
- `catalog-status` reports Catalog schema version, Source counts, active/stale Items, Segments, and Interpretations read-only.
- `catalog-compact` optimizes FTS5, runs VACUUM, and truncates the WAL without touching Source files.
- `source-remove` deletes a Source and its Catalog entries while leaving the underlying files byte-identical on disk.

## How to get to it (user POV)

- Run `eidx source add [--kind <KIND>] <ROOT> --name <NAME>` in a terminal.
- Run `eidx source list` in a terminal.
- Run `eidx sync [--source <NAME>]` in a terminal.
- Run `eidx status` and `eidx compact` in a terminal.
- Run `eidx source remove <NAME>` in a terminal.

## Driving it with verify-eidx.sh

Preconditions:

- Baseline run is initialized and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor --run-dir "$RUN_DIR"` reports `ok: true` with `corpus` registered (`active_items >= 25`).
- Synthetic exports exist at `$RUN_DIR/exports/contacts.vcf` and `$RUN_DIR/exports/schedule.ics`.

- **Baseline idle Sync.** Re-sync `corpus` with no file changes. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/idle-sync.json" -- sync --source corpus --json`. Exit code `0` and stdout JSON show `errors == 0` and zero re-indexed Items.
- **Add structured Sources.** Register the Contacts vCard and Calendar `.ics` exports. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/source-add-contacts.json" -- source add --kind contacts "$RUN_DIR/exports/contacts.vcf" --name people` and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/source-add-calendar.json" -- source add --kind calendar "$RUN_DIR/exports/schedule.ics" --name schedule`. Both exit `0`.
- **List Sources.** Confirm all three Sources appear. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/source-list.json" -- source list --json`. Exit code `0` and stdout JSON list `corpus`, `people`, and `schedule`.
- **Sync new Sources.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/sync-all.json" -- sync --json`. Exit code `0` and `people` + `schedule` record active Items with zero errors.
- **Inspect Catalog status.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/status-after-add.json" -- status --json`. Exit code `0`, `stats.sources == 3`, and `stats.active_items` reflects `corpus` plus the synced Contacts and Calendar entries.
- **Remove a Source and compact.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/source-remove-schedule.json" -- source remove schedule` and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/compact.json" -- compact --json`. Both exit `0`; follow up with `status --json` recorded to `$EVIDENCE_DIR/source-sync-status/status-after-remove.json` confirming `stats.sources == 2`.
- **Verify read-only invariant.** Confirm every Source file on disk — including the removed `schedule.ics` — is untouched. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh check-readonly --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/source-sync-status/readonly.json"`. Exit code `0` and stdout JSON show `"ok": true`, empty `changed`, `removed`, and `added`.

## Gotchas

- `eidx status` never creates a Catalog file; running it against a non-existent path returns `catalog_exists: false` with exit code `0`, whereas `eidx compact` exits non-zero if no Catalog exists.
- Passing `--kind contacts`, `--kind calendar`, or `--kind reminders` **without** a path targets live macOS stores and depends on TCC permissions. Always pass the explicit `$RUN_DIR/exports/*.vcf` or `*.ics` path in isolated verification.
- If a background reader (such as `eidx peer serve`) holds a read snapshot during `eidx compact`, SQLite WAL truncation reports `checkpoint_busy: true`; stop any peer before asserting full WAL reclamation.
