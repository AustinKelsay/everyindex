# 03. Connecting Apps with Executor

[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **Connectors** · `eidx 0.9.0`

Everyindex connects to local Executor apps through confirmed read-only MCP queries (`eidx executor discover` and `eidx executor setup`). Credentials stay inside Executor, search and peek work offline after Sync, and active Peeks emit `executor_ref: { app, id }` so an Agent can hand a found Item back to Executor for actions.

## 1. Discover confirmed read-only tools, sync locally, and inspect executor_ref

![eidx executor discover inspects confirmed read-only app tools, sync indexes the mapping locally, and eidx peek returns executor_ref for Agent handoff.](../annotated/10-executor-discover-sync.png)

Start with `eidx executor discover` to list installed app slugs without opening the Catalog, then inspect one app (`eidx executor discover <APP>`) to view tools Executor explicitly confirms as read-only (`kindConfirmed: true`, `readOnly: true`).

Everyindex refuses unconfirmed tools and never resumes pending approvals. Once mapped and synced into SQLite, `eidx search` and `eidx peek` run completely offline, and `peek --json` (CLI and MCP) surfaces `executor_ref: { app, id }` alongside bounded text.

- **Guided setup:** `eidx executor setup <APP> --tool <TOOL> --sample` infers IDs, text fields, and cursors locally without saving example values.
- **Deployment pinning:** Source roots pin the mapping hash, app ID, and reviewed deployment (`@dpl_...`) so silent upstream changes cannot drift.
- **Structured facts:** Optional `"facts"` mappings store clean key-value metrics (e.g. `Balance`, `Available`) for offline `eidx directory overlay`.

> **Resilient all-Source sync:** If one Executor connector fails during `eidx sync`, Everyindex continues syncing remaining Sources, preserves previously indexed items, and exits non-zero identifying only the failed Source.

```bash
eidx executor discover
eidx executor discover ledger
eidx source add --kind executor map/ledger --name ledger
eidx sync --source ledger --json
eidx search "Harbor Credit Union" --source ledger
```

## Supported Executor app patterns (see docs/executor.md)

| App / Root | What enters the Catalog | Notes & Scope |
| --- | --- | --- |
| `map/drive-full` (`executor-apps/drive`) | Filenames + extracted text (Docs, Slides, Sheets XLSX, PDF, Office, ODF, HTML) | Requests only `drive.readonly`; drops temp bytes after local interpretation |
| `map/gmail-full` (`executor-apps/gmail`) | Subject, sender, recipient, preview, decoded plain-text body | Supports `"defer": true` on detail lookups for fast incremental repeat Sync |
| `map/linear` (`executor-apps/linear`) | Issue ID, title, status, assignee, description, labels, comments, URL | Read-only pagination in Everyindex; mutations stay approval-gated in Executor |
| `map/plaid-accounts` (`executor-apps/plaid`) | Checking/savings/credit accounts + scalar `Balance` / `Available` facts | Keep in isolated `--catalog ~/.local/share/everyindex/financials.sqlite` |
| Stock `google-calendar` & `github` | Events (`agenda`) or repos (`api.repos.listForAuthenticatedUser`) | Works directly via `eidx executor setup` with zero custom code |
| Built-in `board` & `drive-recent/<email>` | Board tasks (<=1,000 exact total) or recent Google Docs window (<=100) | Built-in mappings; warn when unverified removals retain older Items |
