# Executor Connector and Hybrid Extension Strategy

Everyindex integrates with the [Executor](https://executor.sh/docs) v2 CLI (`SourceKind::Executor`) so an Owner can index cloud and app content using accounts already authenticated in Executor without storing service credentials in Everyindex. This complements [ADR 0009](0009-native-macos-apple-and-rclone-external-connectors.md) (`rclone` remains available for external file trees) while preserving the [read-only boundary](0011-everyindex-read-only-multimodal-index.md): Everyindex never invokes write or mutation operations.

## Considered Options

- Direct service clients would require Everyindex to own OAuth clients, token refresh, and per-service APIs.
- Arbitrary tool execution would let a Source select operations that mutate external content.
- Requiring custom Everyindex connectors for every service would duplicate Executor's ecosystem; relying exclusively on stock Executor apps cannot crawl full file or mail stores that lack pagination or MIME/document decoding.

## Consequences

The Owner chooses a trusted Executor installation, host, and apps. Registration binds the app installation ID, deployment, and a digest of the local mapping. Sync checks them again on the same MCP connection before reading items. Everyindex refuses to call any mapped tool unless Executor confirms `readOnly: true`, `kindConfirmed: true`, and no destructive annotations.

Everyindex remains strictly read-only toward every Source, while the underlying Executor app may keep action tools (draft, send, create issue, comment—guarded by Executor approvals) for an Agent. To connect search ("eyes") with actions ("hands"), `Catalog::peek` surfaces `executor_ref: { app, id }` for active Executor items without exposing raw external IDs in `search` locators, and clears the reference when an item becomes stale.

## Amendments / Current State

### Local mappings, auto-setup, and incremental detail sync

An Owner can discover apps and confirmed read tools with `eidx executor discover`, generate and review a private mapping under `~/.config/everyindex/executor/<NAME>.json` with `eidx executor setup`, or author a manual JSON mapping (`docs/executor.md`).

- **Query mappings** support JSON-pointer projection, scalar-only enforcement, cursor pagination (`nextPageToken`, `nextCursor`, `next`, etc.), exact-total completeness verification (preserving missing items when no exact total is available), and optional two-step `detail` queries.
- **Deferred incremental detail sync (`detail.defer: true`):** For immutable items whose listing endpoint returns IDs (such as Gmail `messages.list`), `detail.defer: true` skips calling the detail query for already-indexed active items on repeat Sync and populates `relative_path` from the detail response on first index.
- **Structured `facts` and read-only Directory overlay (`eidx directory overlay`):** Query mappings may declare optional scalar `"facts"` (`label -> JSON pointer`), persisted in an `executor_facts` table and cleared when items become stale. `eidx directory overlay` opens the Catalog strictly read-only (`Catalog::open_readonly`) with zero network calls and emits observed card facts (`status`, `tone`, up to 4 `[Label, Value]` pairs, and read-only `executorRef`) from an owner-only card map without touching Directory's curated personal layer.
- **App table mappings** use Executor's read-only app database interface with parameterized equality filters (`IS ?`) and validated identifiers.

### Hybrid Executor strategy and official extensions

Everyindex follows a hybrid model for Executor Sources:

- **Stock Executor apps by default:** Structured services such as Google Calendar, GitHub (repositories and issues/PRs), Board, and local SQLite apps work directly through `eidx executor setup` or manual JSON mappings with zero custom app code.
- **Companion Executor apps in a separate repository:** When a stock Executor app lacks pagination, MIME/document decoding, or clean read-only inventory queries, the custom Executor TypeScript apps live separately in [`AustinKelsay/executor-apps`](https://github.com/AustinKelsay/executor-apps) so Everyindex stays strictly about local indexing and search (no service-specific write tools or API wrappers in this repo):
  - `drive/` (`drive.readonly`, paginated `inventory` + versioned chunked `document` queries)
  - `gmail/` (extends stock Gmail keeping action tools intact, adding `inventory`, `messageIds`, and `message` with rate-limit backoff)
  - `linear/` (Personal API key auth, paginated `issues` + `teams` queries, approval-gated `createIssue` and `addComment` mutations)
  - `plaid/` (strictly read-only Plaid `accounts` and paginated `transactions` queries with exact `total`, multi-item support, and structured scalar balance fields for `eidx directory overlay`)
- **Current coupling note:** The `document_tool` mapping field implements `executor-apps/drive`'s wire contract (`account`, `/id`, `/name`, `/document`, versioned chunked base64 reads) rather than an arbitrary stock-app interface. Generalizing binary document downloads across additional file stores requires stabilizing that contract first.
