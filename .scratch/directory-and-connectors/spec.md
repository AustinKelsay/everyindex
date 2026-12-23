# Roadmap: Directory Integration & Next Executor Connectors

**Status:** roadmap

## Goal

Keep **Executor** as the single owner of external account authentication and optional approval-gated actions ("hands"), keep **Everyindex** (`eidx`) as the strictly read-only local source of truth ("eyes", ADR 0011), and feed **Directory** a fast, offline, read-only overlay of observed card facts without creating duplicate connectors or a second inbox.

## Shipped Foundation

- **Executor Connector & Companion Apps (`#99`, `#103`, extracted to [`executor-apps`](https://github.com/AustinKelsay/executor-apps)):** `SourceKind::Executor`, automatic field setup (`eidx executor setup`), deferred incremental detail sync (`detail.defer: true`), Eyes → Hands `executor_ref` on `eidx peek`, stock app support (Google Calendar, GitHub repos & issues/PRs, Board, app SQLite tables), and standalone companion Executor apps (`drive`, `gmail`, `linear`, `plaid`, `lnd`, `bitcoin-watch`) maintained separately from Everyindex.
- **Read-Only Directory Overlay (`#100`, merged):** Structured scalar `"facts"` on Executor query mappings (`executor_facts` table, cleared when items go stale or facts turn empty) and `eidx directory overlay` (opens general and optional per-card private Catalogs via `Catalog::open_readonly`, zero network calls, emits `{ observedAt, cards }` with hard boundary protecting Directory's personal layer).

## Planned Phases

### 1. Wire Everyindex Overlay into Directory

- Add a lightweight local `probe_everyindex()` hook in Directory's `live_status.py` calling `eidx directory overlay` (2 s timeout, zero network calls).
- Bind initial cards in owner-only `~/.config/everyindex/directory-cards.json` (`catalog_summary`, `source_summary` for Drive / Gmail / Calendar / GitHub / Linear, and `executor_item` bindings as structured connectors come online).
- Hard boundary: external sync only updates observed facts (`status`, `tone`, up to 4 `[Label, Value]` metrics, and informational read-only `executorRef`). Never overwrite personal notes, `path` / `alsoIn`, archive state, artwork, or decks.

### 2. Priority Read-Only Directory Connectors

Order is flexible—each connector lives in [`executor-apps`](https://github.com/AustinKelsay/executor-apps) (or uses a stock Executor app when sufficient) and emits clean scalar `"facts"` for `eidx directory overlay`:

- **Social — Read-only X stats (`executor-apps/x/`):** Account stats (followers, following, post/engagement summary), structured so additional social networks can follow the same pattern.
- **Financials — STRICTLY FENCED / PRIVATE-ONLY:**
  - **Plaid / Chase (`executor-apps/plaid/`, shipped):** Read-only balances, available credit, and recent transactions starting with Chase; expand to additional bank accounts and credit cards via Plaid Link.
  - **Lightning LND (`executor-apps/lnd/`, shipped):** Read-only `readonly.macaroon` channel liquidity & node summary over Tailnet (Funnel off).
  - **Watch-only Bitcoin (`executor-apps/bitcoin-watch/`, shipped):** Watch-only public address / descriptor (`scantxoutset`) or watch-only wallet balance & UTXO summary only—**never** seed phrases, private keys, or signing/spending capabilities.
  - **Privacy invariant:** Credentials, tokens, and live balances stay strictly inside Executor + a dedicated local fenced Catalog (`~/.local/share/everyindex/financials.sqlite`) excluded from general MCP and peer serving; never expose live financial data to cloud models.
- **Subscriptions / Access (optional follow-on):** Read-only plan and renewal metadata for tracked subscriptions and AI providers where APIs exist, keeping all credentials inside Executor.

### 3. Discovery Handoff without a Second Inbox (Shipped)

- Directory stays a curated visual map, not an inbox.
- `eidx directory suggest` scans the local Catalog in read-only mode for high-signal unbound candidates (`skill`, `repo`, `account`, and opt-in `source`), deduplicates against `directory-cards.json` and an optional Directory v1 `--inventory`, and emits:
  - `--format inbox`: compact Markdown bullets ready to route through the **Universal Inbox** (`#inbox` → GTD Clarify) rather than auto-creating cards in Directory,
  - `--format directory-v1`: portable Directory v1 JSON (`{ version: 1, cards, decks: [] }`) passing Directory's `store.js` validator for "Add only new items", and
  - `--format json` (default): full report with read-only `executorRef` and `overlayBinding` hints.
- Keep `executorRef` informational/read-only on Directory cards until an explicit decision is made to enable actions from Directory.

### 4. Parked / Future Services

- **ProtonMail & ProtonCalendar:** Proton has no public OAuth API for third-party read apps. Connect via Proton Mail Bridge synced to Apple Mail or Thunderbird (indexed directly by existing `AppleMailConnector`) and ProtonCalendar's private read-only `.ics` feed subscribed in Apple Calendar (indexed by `CalendarConnector`).
- **Slack:** Deferred until worth creating and installing a workspace Slack app in Executor.

## Explicitly Out of Scope

- **AI chat history indexing:** Already handled separately by D.I.S.T.I.L.L.
- **Mutating files or remote state from Everyindex:** Remains strictly prohibited by ADR 0011; actions belong to Executor tools with approval gates.
