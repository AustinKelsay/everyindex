# Search Executor content with Everyindex

Everyindex indexes [Executor](https://executor.sh/docs) apps using [automatic setup](#let-everyindex-choose-the-fields), a [manual mapping](#add-an-app-with-a-json-mapping) or built-in Sources. It uses the accounts linked in Executor. Search and Peek read the local Catalog and work offline after Sync. For active Executor Items, `eidx peek` (CLI and MCP) also returns `executor_ref: { app, id }` so an Agent can hand a found Item back to Executor for actions.

| Root | What enters the Catalog | Scope |
| --- | --- | --- |
| [`map/drive-full`](#index-drive-names-and-document-text) | Names and supported document text | All pages of accessible, non-trashed files and folders for one linked account, including shared drives. |
| [`map/gmail-full`](#index-gmail-messages) | Subject, sender, recipient, preview and decoded body | All pages of matching Gmail messages for one linked account via the Gmail extension (supports instant incremental repeat sync). |
| [`map/linear`](#index-linear-issues) | Issue identifier, title, status, assignee, description, labels, comments and URL | All pages of Linear issues via the Linear extension. |
| Stock apps (`google-calendar`, `github`, etc.) | Selected fields via `eidx executor setup` | Confirmed read-only queries on untouched stock Executor apps (zero custom code). |
| `board` | Task identifier, title, status, description and comments | All projects and statuses in the app named `board`. The app returns at most 1,000 tasks. Sync rejects a list shorter than its reported total. |
| `drive-recent/you@example.com` | Google Doc title and exported text for one linked account | The newest window returned by `google-drive` search, up to 100 Docs. The stock app cannot confirm removals. Earlier Docs can remain searchable. |

## Let Everyindex choose the fields

Run:

```bash
eidx executor setup
```

1. Pick an installed app. You can also start with `eidx executor setup reading-list`.
2. Everyindex checks which tools Executor confirms as read-only and looks for lists with a stable ID and searchable text. If a schema is missing, you can let it read one response from a specific tool. The sample stays in memory. Everyindex uses its structure locally and leaves example values out of the mapping.
3. If the tool catalog is unavailable, you can inspect the app's table and column names instead. This uses app management permissions. **Table access may include every user's rows.** On shared instances, use `--filter` to narrow the scope before approving.
4. Review the suggested collection, fields, scope and pagination. Choose one if several are offered. Type `y` to save a private mapping, register the Source and run its first Sync. Press Enter to cancel. A preview creates neither a mapping nor a Catalog.

For example, these commands limit the selection to one table or request a sample from one confirmed query. Replace the example values with names from your installation.

```bash
eidx executor setup reading-list --table items --filter user_id=your-user-id --name articles
eidx executor setup field-notes --tool notes.list --input project=sample --sample
```

Use `--tables` for all candidate tables. The app slug is the default Source name. Use `--name` to register a second selection from the same app. The mapping is saved under the Everyindex configuration directory as `executor/NAME.json`. An existing, different file is never overwritten. If the first Sync fails, fix the underlying issue and retry with `eidx sync --source NAME`.

### What the suggestions cover

Suggestions use field names and types on this machine. No model or external inference service is involved. Everyindex recognizes common IDs such as `id`, `uuid` and `key`. If those are absent, it looks for a single ID named for the collection. For example, a `files` list or table can use `fileId`, `fileID` or `file_id`. An `ownerId` in the same row can refer to many files, so it is ignored.

Everyindex also recognizes text fields such as `title`, `subject`, `snippet`, `body`, `description`, `from` and `to`, nested collections, and common cursor pairs such as `nextCursor`, `nextPageToken` and `cursor`. A query field changing from a scalar into an object or array stops Sync. Missing Items remain searchable if no exact total was detected.

Check the suggested scope and fields carefully. A generic name such as `content` may contain sensitive text. One response can also be an incomplete window. Empty samples, unusual IDs, multi-step detail requests and custom pagination may need a [manual mapping](#add-an-app-with-a-json-mapping). Keep credentials in Executor. Fixed inputs and filters appear in local previews and the saved mapping.

### Scripted review

With `--json` or noninteractive input, setup prints choices and exits before saving. Pass an app name and repeat the same options with the chosen approval value after reviewing it.

```bash
eidx executor setup reading-list --table items --json
eidx executor setup reading-list --table items --approve 'PASTE_REVIEWED_APPROVAL' --json
```

The approval is tied to the app installation, deployment, Source name and mapping. A changed selection needs another preview. When using `--sample`, the approval command reads the first page again to reproduce the proposal before Sync. With `--json`, successful approval prints the Sync report.

## Add an app with a JSON mapping

Start with a trusted Executor profile. Discovery prints JSON and leaves the Catalog unopened.

```bash
eidx executor discover
eidx executor discover reading-list --tables
```

The first command lists installed app slugs. For any slug, try `eidx executor discover APP` to see confirmed read tools and their schemas. Use `--tables` only if you manage the app and want to inspect its database schema. This returns table and column names. Some apps expose only one of these interfaces. An app that exposes neither needs changes on the Executor side.

### Example with an app table

The Reading List app stores article text in its `items` table. This example indexes titles, URLs and article text for **every row**. Use it on a personal instance. On a shared instance, narrow the selection first. Executor's database permission can reach data for multiple users, even if the app's normal tools show only your own entries.

```bash
dir="${XDG_CONFIG_HOME:-$HOME/.config}/everyindex/executor"
mkdir -p "$dir"
cat > "$dir/reading.json" <<'JSON'
{
  "app": "reading-list",
  "table": "items",
  "id": "id",
  "fields": ["title", "url", "content"]
}
JSON
eidx source add --kind executor map/reading
eidx sync --source reading --json
eidx search lighthouse --source reading --json
```

To limit the rows, add a top-level property such as `"filter": {"user_id": "your-user-id", "status": "unread"}`. All conditions must match. Values are bound as strings, numbers or null. Everyindex constructs a read-only SELECT with the chosen columns and a row count. It follows Executor's row and byte limits across pages. A single row that cannot fit requires a narrower field selection. Use letters, digits, underscores and hyphens for table and column names.

### Example with a query tool

For an app named `field-notes`, run `eidx executor discover field-notes`. Suppose it lists `notes.list`, which accepts a project and returns `{"entries":[{"key":42,"title":"Atlas","body":"Lighthouse"}],"next":null,"count":1}`. Save this mapping as `notes.json` in the same directory and register `map/notes`.

```json
{
  "app": "field-notes",
  "tool": "notes.list",
  "input": {"project": "sample"},
  "items": "/entries",
  "id": "/key",
  "fields": ["/title", "/body"],
  "cursor": {"next": "/next", "param": "after"},
  "total": "/count"
}
```

- Use the app-relative tool name from discovery. Everyindex checks the app ID, deployment, confirmed query status and any contrary annotations before sending your inputs. It never resumes a pending approval.
- Use JSON pointers for response fields. Omit `items` for a top-level array. Each row needs a stable, unique string or integer ID. Only selected fields become text. Selecting an object includes its entire contents. Missing fields fail the scan, while explicit null values are skipped. Put the title first.
- Omit `cursor` for a single page. With a cursor, each response must include the next token. Return null or an empty string at the end. The next call adds that token to the specified input parameter.
- Set `total` only for an exact count across all matching pages. Without an exact count, missing Items remain searchable. When this happens, `sync` and `watch` warn how many previously indexed Items they retained and whether the mapping read one page or followed a cursor to its end. JSON reports include a `warnings` array with `retained_items` and `message` for these cases. A count mismatch aborts the scan.
- If a second query returns the body, remove `"/body"` from the list fields and add `"detail": {"tool":"get","param":"key","id":"/key","fields":["/body"]}`. Everyindex passes the original ID and verifies the returned ID. The detail query may have its own fixed `input`. Add `"defer": true` on `"detail"` for immutable items (such as Gmail messages) so repeat Sync skips already-indexed IDs without calling the detail query again.
- Optional `"facts"`: map short display labels to scalar JSON pointers on each row (for example `{"Balance": "/balance", "Available": "/available"}`). Sync stores those observed key-value pairs in the local Catalog so `eidx directory overlay` can surface clean metrics without re-parsing prose.

## Directory live overlay (`eidx directory overlay`)

`eidx directory overlay` reads the local SQLite Catalog in read-only mode (no network calls, no Executor spawn, no Catalog creation) and emits a JSON overlay of observed facts keyed by stable Directory card ID:

```bash
eidx directory overlay
eidx directory overlay --map ~/.config/everyindex/directory-cards.json --stale-after-secs 86400
```

Create a private local binding file at `~/.config/everyindex/directory-cards.json` (or pass `--map PATH`) to bind cards to observed Catalog state:

```json
{
  "cards": {
    "software:Everyindex": { "kind": "catalog_summary" },
    "projects:Linear": { "kind": "source_summary", "source": "linear" },
    "financials:Checking": {
      "kind": "executor_item",
      "source": "chase",
      "external_id": "acct_1",
      "fields": ["Balance", "Available"]
    }
  }
}
```

- **Hard boundary:** Everyindex emits observed facts only (`status`, `tone`, up to 4 `[Label, Value]` pairs including `Updated`, and an optional informational read-only `executorRef` in `<app>:<id>` form). It never writes to Directory's inventory or touches personal fields (`path`, `alsoIn`, notes, archive state, artwork, or decks).
- **Honest freshness:** Cards report `Synced` / `live` within the stale threshold, `Stale` / `warn` once older than `--stale-after-secs` (or a per-card `stale_after_secs`) or if a mapping without an exact total omitted the Item on a newer Sync, and `Offline` / `offline` when the Catalog, Source, or active Item is absent. When a mapped Item becomes stale or its observed facts turn null/empty on Sync, its stored facts are cleared so stale balances or metrics are never served.
- **Dedicated private Catalogs (financials):** Any card entry may specify `"catalog": "~/.local/share/everyindex/financials.sqlite"` so sensitive financial Sources (Plaid, LND, watch-only Bitcoin) live in a separate local Catalog excluded from general `eidx mcp serve` and Tailnet peer serving while `eidx directory overlay` still merges them locally in read-only mode.

## Directory card suggestions (`eidx directory suggest`)

Directory stays a curated map, not a second inbox. `eidx directory suggest` scans the local SQLite Catalog in read-only mode (no network calls, no Catalog writes, no mutations to Directory) to spot newly indexed high-signal items not yet in Directory (`skill`, `repo`, `account`, and opt-in `source`):

```bash
# Compact Markdown bullets for Universal Inbox (#inbox -> Clarify)
eidx directory suggest --inventory ~/Desktop/Projects/Directory/data/inventory.json --format inbox

# Portable Directory v1 JSON ready for Directory's "Import & export -> Add only new items"
eidx directory suggest --inventory ~/Desktop/Projects/Directory/data/inventory.json --format directory-v1

# Full JSON report (default) including read-only executorRef and directory-cards.json binding hints
eidx directory suggest --kind repo --kind skill --since-secs 604800 --limit 25
```

- Already-bound items in `~/.config/everyindex/directory-cards.json` and existing cards in `--inventory` (matched by ID, title, or link) are skipped automatically.
- Keep financial suggestions private by pointing `--catalog ~/.local/share/everyindex/financials.sqlite` inside your local privacy fence rather than running against the general Agent-facing Catalog.

### Privacy and changes

Use a plain mapping name with letters, digits, underscores or hyphens. Keep the file private and credentials in Executor. Everyindex reads mappings from the Everyindex configuration directory on every Sync. The Source root includes the mapping name, a hash of the mapping, the installed app ID, and the reviewed deployment ID (`@dpl_...`). Item locators add a hash of the row ID. The selected text is stored locally and can appear in Matches and Peek.

Review the app and permissions before registering. Executor and the app supply the read-only metadata. Some newer apps on Executor 2.0.0-beta.95 expose tools in search without confirmed query metadata. Everyindex refuses those tools. A table mapping reads data already stored by that app and cannot fetch remote content missing from its database.

A failed page prevents that Source from applying a partial listing. When a connector fails during an all-Source `eidx sync`, the CLI continues with the remaining Sources, prints reports for successful scans, and exits with an error identifying failed Sources.

A changed mapping or replaced app requires a new registration. To migrate, save the replacement under a new name, register and Sync it, then remove the old Source after checking the results. Search and Peek continue to work when the mapping or Executor is offline.

## Try Board locally

Use a local Executor profile with no hosted sign-in or host override. Check the target before installing apps. The [Executor CLI](https://executor.sh/docs/reference/cli/tools) uses its configured host, including a remembered sign-in. Registration and Sync use the built-in `tools.executor.appManagement.list` query to check the package name and installation ID. If you replace an app, register a new Source with a distinct name. Each Sync uses one MCP connection to the selected host.

Build Everyindex in this checkout. This example uses a disposable Catalog, ignores your local configuration and disables model downloads. Check any explicit `EIDX_CONFIG` and `EIDX_CATALOG` overrides.

```bash
cargo build --bin eidx
export EIDX_CATALOG="$(mktemp -d)/catalog.sqlite"
export EIDX_NO_CONFIG=1 EIDX_SEMANTIC=0 EIDX_RERANK=0
eidx=./target/debug/eidx
executor --version
executor apps list
```

Tested with Executor `2.0.0-beta.95`, available through `npm install -g executor@2.0.0-beta.95`. If Board is missing, install this version in Executor and create a test task containing the word "lighthouse" in Board.

```bash
executor apps install --package @executor.sh/board --commit ba5d9079e17bbb63420313adf1da5138073d96d4 --name board
```

```bash
"$eidx" source add --kind executor board --name tasks
"$eidx" sync --source tasks --json
"$eidx" search lighthouse --source tasks --json
locator=$("$eidx" search lighthouse --source tasks --json | jq -er '.[0].locator')
"$eidx" peek "$locator" --max-chars 180
```

The example uses `jq` to select the first Match. A second Sync should count unchanged tasks as skipped. Run `"$eidx" mcp serve` with the same environment for Agent access. Remove the local registration and its entries with `"$eidx" source remove tasks`.

## Index Drive names and document text

The [Drive app](https://github.com/AustinKelsay/executor-apps/tree/main/drive) (from the separate [`executor-apps`](https://github.com/AustinKelsay/executor-apps) repository) pairs the community app's Google account and request helpers with two new Executor queries, `inventory` and `document`. It requests only `drive.readonly`. Use a trusted local Executor host. Its linked account can read private files, and the local Catalog can contain extracted text.

### Prepare the app once

Start from a reviewed copy of `@palmcode-solutions.executor.community/google-drive` at `07e5b1bb3fcdd515ef09c5fdae5769a144aacfe6`. If necessary, use the install command under [recent Google Docs](#try-recent-google-docs). The stock app itself needs no linked account. Find its app ID with `executor apps list`. From a clone of `executor-apps`, run the following with that ID in `STOCK_APP_ID`.

```bash
work=$(mktemp -d)
executor apps source --app "$STOCK_APP_ID" --out "$work/stock"
mkdir -p "$work/reader/tools"
cp "$work/stock/tools/"{shared,drive}.ts "$work/reader/tools/"
cp drive/{index.ts,inventory.ts,package.json} "$work/reader/"
executor apps create --name drive-readonly --files "$work/reader"
```

Set `READER_APP_ID` to the new app's ID. If you already have this read-only app, skip creation and use its existing ID. Keep the stock app separate.

```bash
executor apps deploy --app "$READER_APP_ID" --files "$work/reader" --message "Add read-only Drive inventory and document queries"
eidx executor discover drive-readonly
```

Configure the Google OAuth client in Executor, enable the Drive API for its project and link the account to **Drive Read Only**. Check that Google offers read-only access. Discovery should list exactly `search`, `read`, `inventory` and `document`. Run `node --test drive/inventory.test.mjs` inside `executor-apps` to test pagination and downloads without an account.

### Register and search

```bash
eidx=./target/debug/eidx
"$eidx" executor setup drive-readonly --tool inventory --document-tool document \
  --input account=you@example.com --sample --name drive-full
"$eidx" search compass --source drive-full
"$eidx" sync --source drive-full
```

Review the account, `/files`, `/id`, `/name`, the `nextPageToken` cursor and the document query before approving. Omit `--document-tool document` for a names-only Source. Setup reads the first page to suggest a mapping and needs at least one row. Sync follows the cursor through empty pages. It rejects repeated cursors, duplicate IDs and incomplete listings before reading document bodies.

- Docs and Slides use plain text. Sheets use XLSX so the local reader can process multiple tabs. Downloadable text, PDF, DOCX, XLSX, PPTX, OpenDocument, RTF and HTML files use the existing local Interpreters. Extraction limits still apply, including 128 MiB per materialized document and the default 8 MiB text budget. Some documents contain no extractable text.
- Folders, media, unsupported formats and download-restricted Items use their names only. The reader never follows shortcuts. Each document read checks the account, file ID and version. Each Google export arrives in one response because repeated exports of the same version can differ. Stored files arrive in validated ranges. Everyindex drops the private temporary copy after interpretation.
- Each Sync lists the account again. Unchanged size and modification time normally skip downloads. A renamed document updates its searchable name. A failed read is recorded in the Sync report and leaves any previously indexed text intact. Retry with `sync`.
- Drive supplies no exact total. V2 keeps missing Items searchable and reports them, even after deletion or loss of access. To clear this local history, remove the Source with `"$eidx" source remove drive-full`. Register the saved mapping again with `"$eidx" source add --kind executor map/drive-full --name drive-full` and Sync for a fresh index.

## Index Gmail messages

The [Gmail app](https://github.com/AustinKelsay/executor-apps/tree/main/gmail) extends `@palmcode-solutions.executor.community/gmail` (`9012a7bda75b2b71b913144890fa8d24dfa37a45`) with a confirmed read-only `inventory` query that pages through Gmail messages and returns decoded plain-text bodies. It keeps all stock Gmail tools (including send, draft, reply and labels) available in Executor for your Agent while Everyindex calls only `inventory`.

### Prepare the app once

Install the stock Gmail app if it is not already present, copy its shared files, and layer the app files from `executor-apps` on top.

```bash
executor apps install --package @palmcode-solutions.executor.community/gmail \
  --commit 9012a7bda75b2b71b913144890fa8d24dfa37a45 --name gmail-stock
```

Find its app ID with `executor apps list` and put it in `STOCK_GMAIL_ID`:

```bash
work=$(mktemp -d)
executor apps source --app "$STOCK_GMAIL_ID" --out "$work/stock"
mkdir -p "$work/gmail/tools"
cp "$work/stock/"{gmail-openapi.json,icon.ts,openapi.ts} "$work/gmail/"
cp "$work/stock/tools/"{shared,gmail}.ts "$work/gmail/tools/"
cp gmail/{index.ts,inventory.ts,package.json} "$work/gmail/"
executor apps create --name gmail-indexed --files "$work/gmail"
```

Deploy the new app (`GMAIL_APP_ID`), link your Google account in Executor (you can reuse your Google Cloud OAuth client after enabling the Gmail API), and verify discovery:

```bash
executor apps deploy --app "$GMAIL_APP_ID" --files "$work/gmail" --message "Add paginated Gmail inventory query"
eidx executor discover gmail-indexed
```

Discovery should include `inventory` alongside `search`, `readMessage`, `readThread`, `labels` and `attachment`, and exclude write actions. Run `node --test gmail/inventory.test.mjs` inside `executor-apps` to test pagination and decoding without an account.

### Register and search

```bash
eidx=./target/debug/eidx
"$eidx" executor setup gmail-indexed --tool inventory \
  --input account=you@example.com --sample --name gmail-full
"$eidx" search "harbor plan" --source gmail-full
```

Add `--input query="newer_than:1y"` (or any Gmail search query) to scope the initial crawl. Review `/messages`, `/id`, `["/subject", "/snippet", "/body", "/from", "/to"]` and the `nextPageToken` cursor before approving. Because Gmail supplies no exact total, missing messages stay searchable until you re-register the Source.

## Index Linear issues

The [Linear app](https://github.com/AustinKelsay/executor-apps/tree/main/linear) authenticates with a Linear Personal API Key, exposes paginated `issues` and `teams` queries for Everyindex, and keeps approval-gated `createIssue` and `addComment` mutations in Executor for your Agent.

```bash
executor apps create --name linear --files linear
executor apps deploy --app "$LINEAR_APP_ID" --files linear --message "Add Linear app"
eidx executor setup linear --tool issues --sample --name linear
```

Run `node --test linear/inventory.test.mjs` inside `executor-apps` to run its unit tests without an account.

## Index Plaid accounts and transactions (read-only)

The [Plaid app](https://github.com/AustinKelsay/executor-apps/tree/main/plaid) is strictly read-only (zero mutations). It stores Plaid `clientId`, `secret`, and `accessToken` inside Executor's local encrypted account store, supports multiple linked bank items (`plaid.many()`), and exposes two confirmed read-only queries:

- `accounts`: calls `/accounts/get` (or `/accounts/balance/get` with `refreshBalances: true`) and returns each checking, savings, and credit card account with formatted `balance`, `available`, and `limit` scalar fields ready for Everyindex `"facts"` and `eidx directory overlay`, plus an exact `total`.
- `transactions`: calls `/transactions/get` over a rolling UTC window (`days`, default `90`) with cursor pagination and an exact `total`.

```bash
executor apps create --name plaid-readonly --files plaid
executor apps deploy --app "$PLAID_APP_ID" --files plaid --message "Add read-only Plaid app"
eidx --catalog ~/.local/share/everyindex/financials.sqlite source add --kind executor map/plaid-accounts --name plaid-accounts
eidx --catalog ~/.local/share/everyindex/financials.sqlite sync --source plaid-accounts --no-visual --no-semantic --json
```

Keep Plaid credentials and live balances strictly local and private in a dedicated Catalog (excluded from general `eidx mcp serve` and Tailnet peers; never share live account balances or tokens with external cloud models). Run `node --test plaid/inventory.test.mjs` inside `executor-apps` to run its synthetic unit tests without credentials.

## Index stock Google Calendar and GitHub apps

Untouched stock Executor apps work directly with `eidx executor setup` and require zero custom code:

```bash
# Google Calendar (after installing a stock google-calendar app and linking your account)
eidx executor setup google-calendar --tool agenda \
  --input account=you@example.com --input from=2025-12-01 --input to=2027-06-01 \
  --sample --name google-calendar

# GitHub repos and issues (after installing a stock github app and linking a Personal Access Token)
eidx executor setup github --tool api.repos.listForAuthenticatedUser \
  --input accountId=YOUR_ACCOUNT_ID --input 'input={"query":{"per_page":100,"sort":"updated"}}' \
  --sample --name github-repos
```

## Try recent Drive filenames

With a trusted Drive app already linked in Executor, you can sample its `search` tool. Replace the app slug and email with your own.

```bash
eidx executor setup drive-readonly --tool search --input account=you@example.com --sample
```

Check for `/files` with `/fileId` as the ID and only `/name` as searchable text. This indexes names from the recent results window, including separate entries for files with identical names. It does not call the document reader. A local read-only copy of the Drive app was tested with this flow. The app chooses the window size and provides no continuation token.

## Try recent Google Docs

The Drive mapping targets the community app `@palmcode-solutions.executor.community/google-drive`, revision `07e5b1bb3fcdd515ef09c5fdae5769a144aacfe6`, installed as `google-drive`. Review the app and its requested permissions before linking an account. Only proceed with an app and host you trust. The app can expose other operations. Everyindex uses only the search and read queries in that app.

```bash
# Only if the reviewed app is missing
executor apps install --package @palmcode-solutions.executor.community/google-drive --commit 07e5b1bb3fcdd515ef09c5fdae5769a144aacfe6 --name google-drive
executor describe 'tools["google-drive"].search' 'tools["google-drive"].read'
"$eidx" source add --kind executor drive-recent/you@example.com --name docs
"$eidx" sync --source docs --json
"$eidx" search compass --source docs
```

Use the linked account's email address. It appears in the Source root and is sent over MCP to the selected Executor host. The Item locator uses a hash of the address and the original Drive file ID. This built-in Docs path is covered by synthetic responses. The live filename test above did not exercise document text retrieval.

## How Sync handles failures

Everyindex starts `executor mcp` through the executable on PATH or `EIDX_EXECUTOR_BIN`. Each Sync reads the selected inventory again and makes any configured detail calls. Repeated scans save local indexing work but still make those calls. Start with manual Sync, especially for large Boards.

For the built-in recent Docs Source, the Connector checks each reply before returning the inventory. A failed call, approval request, mismatched identity, changed revision or truncated Doc stops that Source's scan before reconciliation. The Drive app truncates at 100,000 characters by default. The previous index stays searchable. Check app versions, permissions and account links in Executor before retrying.

The pinned Drive app drops Google's [incompleteSearch field](https://developers.google.com/workspace/drive/api/reference/rest/v3/files/list). When a previously indexed Doc is missing, Sync reports the uncertainty in `errors` and keeps its text searchable. This includes Docs that left the recent window, were deleted or are no longer shared. Remove the Source to clear those entries, then register and Sync again for a fresh window. If an app revision exposes `incompleteSearch`, V2 rejects a true value and accepts false as confirmation for that window.

The Catalog can contain document text and task comments. Protect it like the originals. A remote Agent can receive Matches and Peek excerpts. V2 never sends your local search queries or Catalog to Executor.
