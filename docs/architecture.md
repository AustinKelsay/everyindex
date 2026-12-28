# Architecture: the deep-Module map

How `src/` is carved into deep **Modules**, where each **Seam** sits, and which **Adapters** fill it. Everyindex is strictly read-only toward every **Source** (ADR 0011): no Module moves, renames, copies, tags, exports, or deletes an **Item**. Domain terms (**bold**) come from `GLOSSARY.md`; design terms come from the `codebase-design` vocabulary:

- **Module**: anything with an Interface and an Implementation.
- **Interface**: everything a caller must know: types, invariants, error modes, configuration.
- **Implementation**: the code behind the Interface.
- **Seam**: the place where behaviour can be swapped without editing it.
- **Adapter**: a concrete thing filling a Seam.
- **Depth**: behaviour a caller gets per unit of Interface learned.
- **Leverage**: what callers get from Depth.
- **Locality**: what maintainers get from Depth.

> **Adapter vs. Connector.** "Adapter" is design vocabulary for a role at a Seam. In domain language (issues, CLI help, docs for the **Owner**), the storage Adapters are each a **Connector**. Write "Connector" there.

## Layers

```mermaid
flowchart TB
    subgraph L1["1 · Connectors (read-only: scan · materialize)"]
        LF[LocalFolderConnector]
        IC[IcloudDriveConnector]
        AP[ApplePhotosConnector]
        AM[AppleMessagesConnector]
        MAIL[AppleMailConnector]
        CONTACTS[ContactsConnector]
        CALENDAR[CalendarConnector]
        REMINDERS[RemindersConnector]
        AN[AppleNotesConnector]
        AVM[AppleVoiceMemosConnector]
        BR[BrowserConnector]
        RC[RcloneConnector]
        EX[ExecutorConnector]
    end
    subgraph L2["2 · Interpreters (local models and extractors)"]
        TXT[PlainTextInterpreter]
        PDF[PdftotextInterpreter]
        OCR[AppleVision / Tesseract OCR]
        VIS[Clipstral MLX or HTTP visual embeddings]
        SPK[Whisper CLI or HTTP speech transcription]
        TXE[Ollama or OpenAI-compatible text embeddings]
        DEC[Ollama Clef or HTTP triage decisions]
    end
    subgraph L3["3 · Catalog (single-file SQLite + FTS5 + sqlite-vec)"]
        CAT[(Item locators · Segments · Interpretations · embeddings · Decisions · interpreter_runs)]
    end
    subgraph L4["4 · Agent surface (read-only)"]
        CLI["eidx CLI (src/main.rs)"]
        MCP["Mcp: eidx mcp serve"]
        PEER["Peer HTTP (src/peer/)"]
        BG["eidx watch / Launchd / systemd"]
        EVAL["eidx-eval (src/bin/eidx_eval.rs)"]
    end
    L1 -- "scan · materialize" --> CAT
    L2 -- "Interpretations · embeddings · Decisions" --> CAT
    CLI -- "source · sync · search · peek · triage" --> CAT
    MCP -- "search · peek · triage" --> CAT
    CLI & MCP -- "optional search · peek" --> PEER
    PEER -- "one hop · read-only" --> CAT
    BG -- "incremental Sync" --> CAT
    EVAL -- "temporary Catalog + live Agent runs" --> MCP
```

`src/main.rs` + `src/cli/` (`mod.rs`, `setup.rs`, `setup/`, `service.rs`, `source.rs`, `query.rs`, `peer.rs`, `query_log.rs`, `mcp.rs`, `doctor.rs`, `maintenance.rs`) form a thin CLI shell: they parse flags, build an `InterpreterSuite` (and a `DecisionInterpreter`—`OllamaClefInterpreter` or `HttpDecisionInterpreter`—for `triage` and `mcp serve`), and call the Modules below. Behaviour belongs in a Module, never in `src/cli/`. `src/lib.rs` (crate `everyindex`) declares the nine always-compiled public Modules (`catalog`, `connector`, `interpreter`, `mcp`, `peer`, `query_log`, `launchd`, `systemd`, `watch`), the feature-gated `eval` Module (`--features eval`, keeping `cargo build --bin eidx` fast and lean), plus the crate-private `subprocess` timeout/process-group helper.

`eidx setup` dispatches before the CLI opens a writable Catalog. Discovery shares Doctor’s fixed-store checks and uses `Catalog::inspect_sources` to read registrations without updating SQLite shared memory. A prompt Adapter drives Source selection and review. Only the interactive connection prompt reads peer registrations and Tailscale status. Dry runs skip both, keeping machine identities out of diagnostics. The wizard stages environment-variable names and normalized origins in a `RegistrationPlan`. It previews only new entries and checks the original registry under the write lock before one atomic replacement. Selecting peers alone creates no Catalog. Only confirmation allows registration, Sync, or service installation. The wizard uses the same job renderers and MCP configuration output as the explicit commands. Tests in `src/cli/setup/tests.rs` and `tests/setup_e2e.rs` cover scripted prompts, service recovery, and read-only subprocess behavior.

## Module map

### Catalog (`src/catalog/`)

- **Interface:** `Catalog::open(path)`, `register_local_source` / `register_icloud_source` / `register_apple_photos_source` / `register_rclone_source` / `register_source`, `list_sources`, `remove_source`, `stats` (with a per-Source `SourceStats` breakdown), `compact`, `sync_source` / `sync_all_sources`, `search(&SearchQuery) -> Vec<Match>`, `peek(&PeekRequest) -> PeekResult`, `list_segments`, `match_for_locator`, `list_active_matches`, and the **Decision** methods `store_decision` / `list_decisions` / `evaluate_item_decisions` / `triage` / `triage_matches` (plus the free function `triage_texts`). Queries are built with value-type builders (`SearchQuery`, `PeekRequest`, `DecisionFilter` with `parse_shorthand`, `TriageCandidates`, `TriageOptions`). Defaults: `DEFAULT_SEARCH_LIMIT = 10`, `DEFAULT_MAX_SNIPPET_CHARS = 180`, `DEFAULT_PEEK_MAX_CHARS = 1000`, `DEFAULT_PEEK_KEYFRAME_MAX_DIM = 512`, `DEFAULT_TEXT_MIN_VISUAL_SIMILARITY = 0.18`.
- **Implementation:** `mod.rs` holds `Catalog::open`, configuration, and Source registration. Twelve private submodules hold the types and add methods to `Catalog`:

  | File | Responsibility |
  | --- | --- |
  | `types.rs` | Public DTOs, `CatalogError`, `DecisionFilter`, `MediaFilter`, `MediaFacts`, `SearchQuery`, `PeekRequest`, `TriageCandidates`, `TriageOptions` |
  | `schema.rs` | SQLite/FTS5/sqlite-vec DDL and additive migrations |
  | `items.rs` | Item/locator resolution and Source/Connector lookup |
  | `sync.rs` | Source Sync, change detection, the `interpreter_runs` ledger |
  | `backfill.rs` | Interpretation upgrades for unchanged Items |
  | `interpretations.rs` | Computing and persisting Segments, text, OCR, transcripts, embeddings |
  | `text_embedding.rs` | Opt-in `text_embedding` stage: chunks an Item's stored text, embeds it, and stores vectors in `text_chunks` + `vec_text_chunks` (no Connector, no re-run of OCR/PDF/speech) |
  | `media_facts.rs` | `media_facts` stage at the end of every Sync: width, height, duration, has-audio and format per Item, from the Item's name, then `Connector::media_hints` (Apple Photos' own size and duration, iCloud-only Items included), then a local `ffprobe` / `sips` probe. Never downloads; `rclone` Items and still-only Photos videos keep unknowns as NULL |
  | `search/` | `search` entry point, Reciprocal Rank Fusion over fixed-depth candidate lists (so the top `k` of any `limit` equals a `limit = k` search; `limit` only cuts), gated dense fusion, the no-match confidence flag (`search` strict, `search_closest` returns `SearchOutcome`), `list_active_matches` / `match_for_locator` (`mod.rs`), request phrasing and time/place constraints (`plan.rs`), active Item, Source name, Source kind and participant constraints applied before candidate limits (`scope.rs`), fusion and transcript OR admission (`retrieve.rs`), top-ten distinct Item text scoring with optional top-eight deep scoring and top-five visual reranking (`rerank.rs`), tiered FTS5 BM25 lexical (`lexical.rs`); `sqlite-vec` visual kNN (`visual.rs`); `sqlite-vec` text-chunk kNN with max-sim per Item (`semantic.rs`); image-query resolution confined to Source roots (`reference_image.rs`); Decision-only queries and Decision filters (`decisions.rs`) |
  | `peek.rs` | Bounded **Peek** views (`Metadata`, `Excerpts`, `Ocr`, `Keyframe`, `Transcript`, `Decisions`) |
  | `triage.rs` | Decision model evaluation, Decision persistence, triage ranking |
  | `snippet.rs` | Bounded text shaping for snippets and excerpts |
  | `maintenance.rs` | Per-Source `SourceStats` for `eidx status`, and `compact` (FTS5 optimize, `VACUUM`, WAL truncate) for `eidx compact` |

- **Seams:** `RerankInterpreter` (`with_reranker` / `set_reranker`, per-query `with_rerank` override; `rerank_search_e2e.rs`, `rerank_helper_and_cli.rs`), `Connector` (internal, via `Catalog::connector_for_source` in `items.rs`), `InterpreterSuite` passed into Sync, `VisualEmbeddingInterpreter` for text-to-image queries (`with_visual_interpreter`), `TextEmbeddingInterpreter` for dense text queries (`with_text_interpreter`), `with_rclone_bin` for a fake `rclone`.
- **Invariants:**
  - Index-in-place: only locators, **Segment** timestamps, **Interpretations**, embeddings, and **Decisions** are stored; no source bytes (ADR 0002). The **Catalog** is the only thing Everyindex ever writes.
  - WAL mode + 15 s `busy_timeout`, so background Sync and live MCP reads coexist.
  - A cross-process advisory `<catalog>.mutation.lock` serializes Sync writes; reads stay concurrent.
  - `interpreter_runs (item_id, stage)` records each of the seven backfillable stages (`document`, `markdown`, `pdf`, `ocr`, `visual`, `speech`, and the opt-in `text_embedding`) that completed, including empty output. An idle Sync reports `updated=0`. Markers clear when an **Item**'s content hash changes or it turns `cloud_only`; when an Interpreter's `version()` changes, the stage re-runs and replaces its stale marker once the new run succeeds.
  - Schema v6 stores structured roles and handles in `item_participants`, with indexed display names and `participant_words` for whole-word matches. Mail, Messages, Calendar and Contacts refresh these in the final Sync transaction alongside `participant_coverage`, including unchanged Items. Read-only v5 Catalogs keep ordinary search available. People searches require a normal Sync for each eligible Source. Contacts contribute only `contact_identity` rows. SearchScope resolves names locally against active cards across all registered directories before applying the sender or membership test. The caller resolves app phrasing before federation and never removes a people filter on retry.
  - Schema v7 adds sparse `mail_metadata (item_id, message_id)` storing canonical RFC 5322 §3.6.4 `Message-ID`s parsed from raw outer Mail headers (`mail://<root>/msg/<rel>`, `mail://<root>/maildir/<rel>`, and `mail://<root>/mbox/<offset>:<len>/<rel>` only; never attachments, MIME subparts, or decoded text). Mail Sync backfills unchanged v6 messages without re-running Interpreters, clears `mail_metadata` on stale Items, and exposes `PeekResult.message_id` on CLI, MCP, and Tailnet peer Peeks (with peer response validation and read-only v6 compatibility; ADR 0022, ADR 0024).
  - Schema v8 adds `source_excludes (source_id, position, pattern)` storing validated per-Source `--exclude` globs for tree Sources (`local_folder`, `icloud_drive`, `rclone`) with read-only v7 compatibility and zero reindexing on upgrade (ADR 0028).
  - Schema v9 adds `protected_paths (path)` for the whole Catalog. `Catalog::check_protected_paths` inspects overlaps read-only, including older Catalogs. `update_protected_paths` serializes with Sync and drops matching local and iCloud Items transactionally. `connector/protected.rs` checks paths before ignore files, including nested roots. Stale tree Items lose cached content and cannot supply model inputs. See [ADR 0040](adr/0040-protected-local-paths.md), `tests/protected_paths_e2e.rs`, `tests/ignore_rules_e2e.rs` and `tests/decision_triage_e2e.rs`.
  - `media_facts (item_id)` holds one row per active Item, NULL meaning unknown. Each row snapshots the Item's size and mtime plus a facts version, so an idle Sync probes nothing and a changed Item is probed again. Facts are best-effort: a file that can't be probed keeps those facts unknown without a Sync error, and its row stops it being probed again until it changes. `search/media.rs` applies `MediaFilter` (kinds, has-audio, formats, minimum width/height) after retrieval, overfetching like Decision filters, and lists Items by facts alone (newest first) when there is no query; an unknown fact never matches. **Peek** returns the facts as `media`.
  - `text_embedding` (semantic search, on by default; `--no-semantic` turns it off; ADR 0012) is computed only from stored Interpretations, after the per-Item Sync pass, so it never touches a Source. Chunks and vectors (`text_chunks`, `vec_text_chunks`, separate from Clipstral's `vec_embeddings`) are removed with their Item or Source and replaced when an Item's text changes or the Interpreter `version()` changes. `Catalog::backfill_text_embeddings` (`eidx sync --no-scan`) runs just this stage. Search fuses dense matches only when the best cosine is confident (0.55) and returns nothing when no lexical, dense, or visual signal clears its floor; an unreachable embedder at query time degrades to lexical + visual.
- **Tests:** `catalog_e2e.rs`, `visual_and_video_e2e.rs`, `speech_transcript_e2e.rs`, `decision_triage_e2e.rs`, `idle_sync_idempotency.rs`, `wave1_hardening_e2e.rs`, `wave2_performance_e2e.rs`, `wave3_hardening_e2e.rs`, `wave4_cli_hygiene_e2e.rs`, `wave5_cli_ops_e2e.rs`, `semantic_search_e2e.rs`, `media_facts_e2e.rs`, `limit_stable_ranks_e2e.rs`.

### Connector (`src/connector/`)

- **Interface:** the read-only `trait Connector { kind, scan, scan_with_errors, materialize, materialize_preview, media_hints, participants, message_ids }`, plus `SourceKind`, `Source`, `ScannedItem`, `ScanError`, `MaterializedItem`, `MediaHints`, `ItemMediaKind`, `ItemStatus`, and `ConnectorError`. There is no write method. `media_hints` defaults to none; Apple Photos reads `ZWIDTH`, `ZHEIGHT` and `ZDURATION`.
- **Seam:** a real one, with twelve production Adapters and the experimental Executor Connector.

  | Adapter | Locator | Notes |
  | --- | --- | --- |
  | `LocalFolderConnector` | absolute path | Walks the folder in place, honoring built-in cache skips (`node_modules`, `__pycache__`, `CACHEDIR.TAG`), read-only nested `.eidxignore` files, and per-Source `--exclude` globs (`src/connector/ignore.rs`, ADR 0028). |
  | `IcloudDriveConnector` | absolute path | Evicted (`SF_DATALESS` / `.<name>.icloud`) placeholders are scanned as `cloud_only` and never downloaded; materializing one fails with `CloudOnlyItem`. Applies the same ignore rules (including over logical placeholder paths without opening dataless `.eidxignore` or `CACHEDIR.TAG` files). |
  | `ApplePhotosConnector` | `photos://<Library>/<UUID>` | Opens `Photos.sqlite` read-only with a 5 s `busy_timeout`, caches schema queries and stat-fingerprint-validated hex derivative bucket listings across `scan()` and `materialize()`, and filters derivatives by media-kind-compatible extension at a clean `<uuid>` boundary. Local media and preview resolution lives in `apple_photos/media.rs`; the small `derivatives/masters/<bucket>` thumbnails are an Image's last local resort. A Video whose original is only in iCloud scans with `still_preview: true` when a still is local (its `masters` poster, else the middle `derivatives/cvt/<bucket>/<uuid>/` frame): `materialize` returns that image, Sync interprets it as an Image via `ScannedItem::for_interpretation` (OCR and visual embedding, no speech), the Item keeps `media_kind = video`, and `peek --keyframe` renders the still. |
  | `AppleMessagesConnector` | `messages://<root-hash>/chat/<chat-id>/<UTC-day>`, `/attachment/...`, `/export/<platform>/<chat-hash>/<UTC-day>`, or `/export-attachment/<platform>/<chat-hash>/<att-hash>` | Reads a private snapshot of macOS `chat.db`, or portable read-only chat exports (**WhatsApp** `.txt`, **Telegram** `result.json`, **Slack** workspace exports, and **Signal** JSON/JSONL/decrypted SQLite) on macOS and Linux (`src/connector/chat_exports/`, ADR 0036). Groups messages by conversation and UTC day with full participant roles and bounded local attachment resolution. Visual reranking shares one media inventory per Source per query. |
  | `AppleMailConnector` | `mail://<root-hash>/msg/<rel>`, `/att/<rel>#<part>`, `/side/<rel>`, `/maildir/<rel>`, `/maildir-att/<part>/<rel>`, `/mbox/<offset>:<len>/<rel>`, or `/mbox-att/<offset>:<len>/<part>/<rel>` | Walks Apple Mail (`.eml`/`.emlx`), Maildir / Maildir++ (`cur/` and `new/`, skipping `tmp/`), Mbox (`.mbox` files, `.mbox/mbox` bundles, and Thunderbird `.msf`-paired folders), and Thunderbird profiles on macOS and Linux (ADR 0024). Streams Mbox line-by-line with bounded per-message memory, filters Thunderbird `X-Mozilla-Status` expunged messages, unescapes body `>From ` lines, decodes MIME, and materializes Mbox slices in O(1) seek time. |
  | `ContactsConnector` | `contacts://<root-hash>/<identity-hash>` or `contacts://macos/<identity-hash>` | Reads vCard exports on macOS and Linux or the opt-in live macOS directory. Both produce the same `Card`, Inventory and `ContactIdentity` rows (ADR 0017). |
  | `CalendarConnector` | `calendar://<root-hash>/<id>` or `calendar://macos/<id>` | Reads explicit iCalendar events on macOS and Linux or live macOS occurrences through EventKit. Both share the same event projection and v6 participant roles (ADR 0018). |
  | `RemindersConnector` | `reminders://<root-hash>/<id>` or `reminders://macos/<id>` | Reads explicit iCalendar tasks or live macOS Reminders. Both project to text and use the due date, falling back to completion time (ADR 0019). |
  | `AppleNotesConnector` | `notes://<root-hash>/note/<id>`, `/attachment/<id>`, or `/reading/<platform>/<hash>` | Reads active, unlocked notes from a Notes container (`NoteStore.sqlite`), or read-only reading highlights from **Apple Books** (`AEAnnotation`/`BKLibrary` SQLite) and **Kindle** (`My Clippings.txt`) on macOS and Linux (`src/connector/reading/`, ADR 0037). Visual reranking shares one attachment inventory per Source per query. |
  | `AppleVoiceMemosConnector` | `voicememos://<root-hash>/<id>` | Matches local M4A recordings with labels, capture dates and durations from `CloudRecordings.db`. Unlisted files use their names. Deleted and evicted rows suppress fallback. Renaming a recording updates search while retaining its transcript. |
  | `BrowserConnector` | `browser://<root-hash>/<url-hash>` | Reads Chromium-family profiles (`Bookmarks`, `AccountBookmarks`, `History` for Ardia, Arc, Dia, Chrome, Brave, Edge, Vivaldi, and Chromium), Safari (`Bookmarks.plist`, `History.db`), Gecko profiles (`places.sqlite` for Firefox and Zen), and portable bookmark exports (**Netscape HTML**, **Raindrop CSV**, **Pocket CSV**, **Instapaper CSV**, `src/connector/reading/bookmarks.rs`, ADR 0037) across macOS and Linux. Each HTTP(S) bookmark or titled history page becomes a text Item with SHA-256-verified URL deep links. |
  | `ExecutorConnector` | `executor://board/<app>/<id>`, `executor://drive-recent/<app>/<account-hash>/<fileId>` or `executor://map/<name>/<mapping-hash>/<app>/<id-hash>` | [Executor guide](executor.md). Suggests mappings from metadata or an opt-in sample, supports deferred incremental `detail` fetches, and surfaces `executor_ref` in `peek` for Agent actions. See `external_connectors_e2e/executor.rs` and [ADR 0038](adr/0038-executor-text-sources.md). |
  | `RcloneConnector` | `rclone://<remote>/<path>` | Wraps local `rclone` (`lsjson --hash`), applying built-in skips (`node_modules`, `__pycache__`) and per-Source `--exclude` globs in memory. Items are materialized into a temp dir that is deleted on drop. |

- **Invariants:**
  - `MaterializedItem` is either `Borrowed` (an existing local file) or `Temporary` (an owned `TempDir`, deleted on drop). Interpreters never leave copies behind.
  - No Connector can move, rename, copy, or delete an **Item** (ADR 0011).
  - For Messages, Notes, Voice Memos and Browser, `sqlite_ro.rs` takes a private temporary snapshot of each app database and its WAL. SQLite runs read-only on the snapshot and rebuilds shared memory there. A checkpoint or WAL reset during the copy causes a retry. Sync fails before marking Items stale if it cannot get a stable snapshot.
  - `native.rs` keeps one inventory per scan. The SHA-256 hint covers the same UTF-8 text that Interpreters read. Local attachments and recordings stay in place. Media hints supply capture dates for time filters. When a note becomes locked or a message disappears, Sync drops stale text and embeddings so Peek cannot return the previous body.
  - Only the exact Contacts root `macos-contacts://default` selects `LiveContacts`. `Catalog::with_live_contacts` injects a synthetic provider for tests. The production Adapter in `native/apple_contacts.m` checks authorization before enumerating unified contacts. Doctor and Setup call only the status function. The bridge requests the identifier for hashing plus names, nickname, organization, emails and phones. The Rust projection assembles name components in the same order as a vCard N field. A failed fetch or invalid snapshot stops Sync before stale marking. Source kind, schema v6 and peer requests stay unchanged.
  - Only `macos-calendar://default` selects live Calendar events. `Catalog::with_live_calendar` injects the `LiveCalendar` Seam. Doctor and Setup ask only for authorization. The ARC bridge reads five years back and two ahead in slices of at most 730 days. A failed fetch aborts before reconciliation. The portable parser unfolds lines before UTF-8 decoding and indexes explicit events by UID and recurrence ID. The shared projection supplies start time, place, organizer as sender and attendees as members. Stale events lose their text, location, participants and embeddings. [ADR 0018](adr/0018-calendar-eventkit-ics.md) covers recurrence and time zones.
  - Messages attachments and Mail sidecars stay under the configured root. Path traversal, symlinks and dataless files are excluded. Mail keeps media hints, typed participant metadata, and validated outer-header `Message-ID`s (for `msg/`, `maildir/`, and `mbox/` message locators only) after scanning, and flattens decoded header newlines before rendering text. It recreates rendered text and decoded attachments on demand in private temporary directories. A metadata-only change refreshes the locator summary without replacing OCR or transcripts.
  - `macos-reminders://default` selects the independent `LiveReminders` Seam, injectable via `Catalog::with_live_reminders`. Setup and Doctor check only authorization. The ARC bridge bounds asynchronous fetches to 15 seconds and refuses nil or unauthorized results before reconciliation. `ical.rs` shares line unfolding, time zones and component framing. Only Reminders projects `VTODO` and only Calendar projects `VEVENT`. Reminders adds no participant rows, schema changes or peer fields. See [ADR 0019](adr/0019-reminders-eventkit-vtodo.md).
- **Tests:** `reminders_e2e.rs` and `reminders_eventkit.m` (mixed exports, app phrasing, access states, failed fetches, late completions, stale data and status-only macOS smoke test), `calendar_e2e.rs` (portable events, synthetic EventKit snapshots, app phrasing, Contacts, access failures and status-only macOS smoke test), `contacts_e2e.rs` (vCard and synthetic live directory privacy, access states, query-time resolution, status-only macOS smoke test), `messages_mail_connectors_e2e.rs` (synthetic chat and Mail stores, WAL isolation, MIME, date filters, incremental Sync, attachment previews and OCR retention), `chat_exports_e2e.rs` (WhatsApp, Telegram, Slack, Signal JSON/SQLite, combined folders, participant filters, PEM/symlink guards), `reading_and_bookmarks_e2e.rs` (Apple Books, Kindle, Netscape HTML, Raindrop/Pocket/Instapaper CSV, synthetic seed generator `evals/seed_scenarios.py`, VIEW-DoS/symlink guards), `native_connectors_e2e.rs` (synthetic app stores, exclusive WAL writers, CLI defaults under a temporary home, date filters, speech and visual reranking), `external_connectors_e2e.rs` (uses a deterministic fake `rclone`), plus manual live checks in `docs/cloud-smoke-checks.md`.

### Interpreter (`src/interpreter/`)

- **Interface:** `InterpreterSuite` (`native()`, `new(ocr, pdf)`, `with_ocr`, `with_pdf_page_renderer`, `with_visual`, `with_speech`, `with_text_embedding`, `with_video_segment_window_ms`, `interpret(path, media_kind)`), the `Interpretation` value, and `InterpreterError`. The Sync/backfill Interpreter traits (`OcrInterpreter`, `PdfInterpreter`, `VisualEmbeddingInterpreter`, `SpeechInterpreter`, and the opt-in `TextEmbeddingInterpreter`) report `name()` + `version()`, which gates re-running and replacing stale `interpreter_runs` markers. `DecisionInterpreter` runs separately at triage time and versions persisted **Decisions** by `model_id()` and `schema_version` (`decisions` unique key).
- **Seams and Adapters:**

  | Seam (trait) | Production Adapter | Runtime |
  | --- | --- | --- |
  | `OcrInterpreter` | `AppleVisionOcrInterpreter`, `TesseractOcrInterpreter` | Native macOS Apple Vision (`native/apple_vision_ocr.m`, default on macOS) and bounded `tesseract` CLI (`tesseract-cli-v1:<lang>`, default on non-macOS and opt-in on macOS via `--tesseract-bin` / `EIDX_TESSERACT_BIN`, ADR 0025) |
  | `PdfInterpreter` | `PdftotextInterpreter` | Poppler `pdftotext` |
  | `PdfPageRenderer` | `PdftoppmRenderer` | Poppler `pdftoppm` (`-png -scale-to 2048 -f 1 -l 20`), scanned-PDF OCR fallback (`pdf-ocr-v1`, ADR 0023) |
  | `VisualEmbeddingInterpreter` | `ClipstralSubprocessInterpreter` | `uv` + `mlx-vlm` helper (`helpers/clipstral/`), 1024-d, default preset `8bit` |
  | `VisualEmbeddingInterpreter` | `HttpVisualEmbeddingInterpreter` | `--visual-url` selects loopback OpenAI-compatible multimodal visual embeddings (1,024-d, optional `--visual-model`), ahead of `EIDX_CLIPSTRAL_CMD` and MLX. Root URLs use `/v1/embeddings`; bounded image data URLs (`<= 1024px`, `<= 4 MiB`); video frames batch up to 16 and mean-pool; distinct `http_visual` identity isolates vector spaces (ADR 0030) |
  | `SpeechInterpreter` | `WhisperCliSpeechInterpreter`, `CommandSpeechInterpreter`, `HttpSpeechInterpreter` | `whisper-cli` (whisper.cpp) with `-mc 0 -sns`, any JSON-span command, or loopback HTTP `/v1/audio/transcriptions` (`--speech-url`, optional `--speech-model`, ADR 0032) |
  | `TextEmbeddingInterpreter` | `OllamaTextEmbeddingInterpreter` | Local Ollama `/api/embed`, default `qwen3-embedding:0.6b` (1,024-d), on by default (`--no-semantic` / `EIDX_SEMANTIC=0` to turn off, `--semantic-model` to swap); when it is not explicitly requested, Sync probes it once and skips the stage with a note if it is unavailable |
  | `TextEmbeddingInterpreter` | `OpenAiTextEmbeddingInterpreter` | `--semantic-url` selects a loopback OpenAI-compatible server. Root URLs use `/v1/embeddings`. Sync and search share the `openai_embed` identity, model and chunking version. |
  | `RerankInterpreter` | `HttpRerankInterpreter` | `--rerank-url` selects text-only reranking ahead of `EIDX_RERANK_CMD` and the MLX helper, suppressing MLX downloads. Root URLs use `/v1/rerank` with `documents`. The `/rerank` route uses TEI `texts`. Both accept an optional `--rerank-model`. |
  | `RerankInterpreter` | `RerankSubprocessInterpreter` | Search-time unified multimodal `Qwen3-VL-Reranker-2B` MLX 4-bit helper (`1.8 GB`), on by default once its weights are cached; handles batched text-only (`rerank`), image-only photos, and joint `(image + OCR/transcript)` screenshots/video frames (`rerank_images`) in one warm worker; persistent locked NDJSON, silent fallback, never spawned off Apple Silicon or without cached weights, disabled for the process after a startup failure; `eidx sync` / `eidx fetch-rerank-model` download the weights (ADR 0014) |
  | `DecisionInterpreter` | `OllamaClefInterpreter`, `HttpDecisionInterpreter` | Local Ollama `/v1/systemone` (`clef-flash` default, `--clef-model` to swap) or loopback HTTP `/v1/chat/completions` / `/v1/systemone` (`--triage-url`, optional `--triage-model`, ADR 0033) |

  `PlainTextInterpreter` reads bounded text. `DocumentInterpreter` (`interpreter/document/`) reads `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, `.pages`, `.numbers`, `.key`, `.epub`, `.rtf`, `.html`/`.htm`, `.mhtml`/`.mht`, and Safari `.webarchive` Items in pure Rust with bounded file, entry-count, decompression and output limits, storing `document_text` and tracking versioned runs under the `document` stage ([ADR 0020](adr/0020-pure-rust-office-and-ebook-interpreters.md), [ADR 0029](adr/0029-pure-rust-opendocument-interpreters.md), [ADR 0031](adr/0031-pure-rust-web-page-and-archive-interpreters.md), [ADR 0034](adr/0034-pure-rust-apple-iwork-interpreters.md)). Explicit plain-text extensions never sniff binary headers; extensionless `rclone` Items classified by MIME detect their container format safely. For resident `.md` and `.markdown` Items, the versioned `markdown` stage derives a second Interpretation from that text. It extracts flat frontmatter, ATX headings, tags and wiki-links without resolving links or embeds. Malformed or unsupported frontmatter leaves the plain text searchable. Incremental Sync backfills from the Catalog and invalidates text embeddings only if the projection changes. FTS5 takes the better of the two matches before fusion. Embedding input starts with the compact projection so metadata remains visible even for long notes. Peek keeps the original excerpt first.
- **Local HTTP transport** ([ADR 0027](adr/0027-cross-platform-http-rerank-and-embeddings.md), [ADR 0030](adr/0030-cross-platform-http-visual-embeddings.md), [ADR 0032](adr/0032-cross-platform-http-speech-transcription.md), [ADR 0033](adr/0033-cross-platform-http-triage-decisions.md)). `interpreter/local_http.rs` pins HTTP Adapters (`HttpRerankInterpreter`, `OpenAiTextEmbeddingInterpreter`, `HttpVisualEmbeddingInterpreter`, `HttpSpeechInterpreter`, `HttpDecisionInterpreter`) to loopback, disables proxies and redirects, bounds requests and response reads, and validates every response strictly. Doctor uses synthetic input (including an in-memory 1,000 ms silent WAV for speech and a text-only `Noul` probe for triage). Search preserves base Matches if rerank scoring fails. Out-of-range rerank logits trigger a sigmoid over the entire batch before probability fusion. Sync rejects invalid vectors before replacing stored chunks or visual embeddings. Schema v8 and the peer protocol are unchanged.
- **Warm MLX transport** (`interpreter/warm_helper.rs`, `helpers/warm_socket.py`). The bundled Clipstral and Reranker Adapters use the same NDJSON operations over one Unix connection per request. The Python server executes requests sequentially, bounds client reads and writes, and unlinks its socket on shutdown, SIGTERM, SIGINT or 300 seconds of inactivity. The socket is mode `0600` in an owner-only `0700` directory. A short hash separates helper commands, models, presets, cache settings and offline Search from download-enabled Sync. No query or response is written to the runtime directory.
  - Launchers take an exclusive lock on `<socket>.lock` and reconnect before removing a refused socket or starting a new session. The empty lock file remains for reuse. The launcher redirects all three standard streams to the null device and reaps the child asynchronously. Only direct pipe workers use process-group shutdown on Drop. Unavailable socket setup falls back to pipes. Once inference has been sent, a transport failure is never replayed as a second inference.
  - Clipstral keeps its 180-second deadline. The Reranker has 120 seconds for the first model request, then 3 seconds for text and 8 for images. A socket ping reports whether the shared model has loaded. Both Reranker inference and Clipstral Search force Hugging Face and uv offline. The transport leaves embedding versions and ranking unchanged.
  - `eidx helper status` and `eidx helper stop` run before the Catalog opens. Stop tries NDJSON shutdown first. On macOS and Linux its SIGTERM fallback checks the peer PID with the kernel. Tests in `warm_helper_e2e.rs` cover the socket protocol, cross-process reuse, competing launchers, isolation, crash recovery, idle expiry, permissions and management.
- **Video helpers** (`video/`, all re-exported as `interpreter::video::*`): Segment planning in `mod.rs` (`slice_video_segments`, default 15 s, max 60 s); `ffprobe` metadata in `probe.rs`; frame sampling in `frames.rs`; bounded JPEG keyframes and Decision images in `image.rs`.
- **Tests:** `document_interpreters_e2e.rs`, `opendocument_e2e.rs`, `iwork_e2e.rs`, `web_archive_e2e.rs`, `pdf_ocr_e2e.rs`, `tesseract_ocr_e2e.rs`, `markdown_e2e.rs`, `external_connectors_e2e.rs`, `apple_vision_ocr.rs`, `clipstral_helper_and_cli.rs`, `speech_cli_and_runners.rs`, `decision_triage_e2e.rs`, `semantic_search_e2e.rs` (fake text-embedding Adapter), `semantic_default_cli_e2e.rs` (default-on CLI behaviour against a mock Ollama), `http_rerank_semantic_e2e.rs` (loopback model servers, CLI and MCP), `http_visual_e2e.rs` (loopback multimodal visual server, CLI, doctor, MCP, launchd/systemd, backfill isolation), `http_speech_e2e.rs` (loopback OpenAI/whisper-server multipart transcription, CLI sync/backfill, doctor, launchd/systemd), `http_triage_e2e.rs` (loopback OpenAI chat/systemone triage, CLI, MCP, doctor, redaction), plus unit tests in `semantic.rs`, `visual.rs`, `speech.rs`, `decision.rs`, and `local_http.rs`.

### Distill session search (`src/distill.rs`)

- **Interface** — `distill::search` and `distill::peek` serve the CLI and MCP. Returning `None` leaves the ordinary retrieval path unchanged. `SearchKind` adds a query filter without changing the registered `SourceKind` wire format.
- **Seam** — `SessionSource` invokes the Distill executable through the bounded subprocess helper. Only a named reader enables the connector. An MCP server requires explicit reader flags. The provider never comes from tool input.
- **Invariants** — No archive Sync, database rows, peer responses, Query log records or catalog reranking of session text. Only structured, current-scan Matches are displayed. Each Peek verifies the selected event, generated summary or legacy session revision. An unrelated append leaves an unchanged event valid. The two ordered lists are interleaved after normal catalog ranking. A failed session-only search returns an error. Mixed search preserves files and reports a source warning.
- **Tests** — `tests/distill_e2e.rs` substitutes an executable and exercises the CLI and real stdio server. See [ADR 0039](adr/0039-distill-session-search.md) and the [setup guide](distill.md).

### Peer (`src/peer/`)

[ADR 0016](adr/0016-federated-tailnet-peer-search.md) extends the **Privacy boundary** to explicitly registered machines. `Registry` persists configuration beside the Catalog. CLI and MCP share `peer::search` and `peer::peek`. With no enabled peers the ordinary Catalog result passes through unchanged. Scoped threads query enabled peers via synchronous `ureq` while the caller searches locally. Remote Matches carry a peer name and a routable locator. Warnings are per peer.

`src/peer/discover.rs` builds candidates from a local `tailscale status --json` subprocess with a three-second deadline. Doctor and serving share the binary lookup in `service.rs` (`EIDX_TAILSCALE_BIN`, PATH, then the macOS application). Discovery excludes Self and requires a Tailscale address. It matches existing registrations by MagicDNS or IP across ports and schemes. Inventory alone performs no name resolution, peer requests, or writes.

Only `peer discover --check` runs parallel health requests against online candidates, with a 1.5-second deadline per request. It shares the client’s address-checking resolver, disables proxies and redirects, and excludes loopback. Credentials require an exact enabled origin and explicit token configuration. The ambient `EIDX_PEER_TOKEN` fallback is disabled for discovery. A protected service can therefore return 401 until registration. `tests/peer_discover_e2e.rs` uses synthetic status, a listening socket and a real loopback `PeerServer` with a debug-only fixture override.

`PeerServer` owns a bounded HTTP listener and joins outstanding requests on shutdown. Wire types in `protocol.rs` exclude reference-image paths, mutation and forwarding. The serving side opens its own Catalog read-only for status, search and Peek. No MCP, triage, Sync or Query log route is exposed. `tests/tailnet_peer_e2e.rs` exercises the CLI, MCP stdio, registry and HTTP boundary with temporary Catalogs and loopback sockets.

### Mcp (`src/mcp/`)

- **Interface:** `McpServer::new(catalog)`, `with_decision_interpreter`, `serve_stdio`, `handle_message`, `tool_definitions()`, `build_mcp_client_config(command, catalog_path)` / `build_mcp_client_config_with_args(command, global_args)` (server name `everyindex`), `privacy_boundary_notice()` / `PRIVACY_BOUNDARY_NOTICE`, and `MCP_PROTOCOL_VERSION` (`2025-03-26`).
- **Tools:** exactly three, plus `mark` only when the server has a query log (`with_query_log`, ADR 0015): `mark` takes `{"rank": n}` or `{"none": true}`, appends a `mark` event ids-only, and is `readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: false`. `tools/list` is built per server, so `tool_definitions()` is the three base tools.
  - `search` and `peek` are annotated `readOnlyHint: true`.
  - `triage` is `readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: true`. It persists **Decisions** to the **Catalog** only when called with `persist: true` (default `false`), and never touches a **Source**.
- **Bounds** (the `MAX_MCP_*` / `MIN_MCP_*` constants), hard-clamped at the server; `search`, `peek`, and `triage` responses report `clamped`:
  - `search`: `limit` `1..=50` (default `10`); `max_snippet_chars` `16..=400` (`MIN_MCP_SNIPPET_CHARS`..=`MAX_MCP_SNIPPET_CHARS`, default `180`); `image_path` is restricted to indexed locators or paths inside registered Sources.
  - `peek`: `max_chars` `1..=4 000` (default `1 000`) per **Interpretation** excerpt or transcript slice; `keyframe_max_dim` `64..=1 024` px (default `512`).
  - `triage`: `limit` `1..=100` Catalog candidates (default `50`); `top_k` clamped to `1..=100`; at most the first `100` `messages`.
- **Invariants:**
  - The two-stage `search` → `peek` contract (ADR 0004).
  - The **Privacy boundary** notice ships in `initialize` instructions, `eidx mcp setup`, and stderr at `eidx mcp serve` startup (ADR 0006).
  - No tool can move, rename, copy, tag, or delete an **Item** (ADR 0011).
- **Tests:** `mcp_server_e2e.rs`.

### Local Config (`src/config.rs`, `src/cli/config.rs`)

- **Interface:** `ConfigFile` (`load_optional`, `load_required`, `parse_toml`, `to_toml`, `update_at_path`, `set_from_cli_str`, `unset`), `ConfigKey` (26 typed keys covering `catalog`, feature toggles, all 5 loopback HTTP model stages, and local tool paths), `ConfigLoadStatus`, `default_config_path`, and `expand_tilde` ([ADR 0035](adr/0035-local-config-file.md)).
- **Implementation:** pure-Rust, zero-`unsafe`, zero-dependency flat TOML 1.0 parser/serializer with a 64 KiB cap, Unix `O_NOFOLLOW | O_NONBLOCK` regular-file + world-writable checks on load, and lockfile-protected atomic `0600` writes. `cli::apply_config_defaults` checks clap `ValueSource` so explicit CLI flags and `EIDX_*` env vars always win over `config.toml`, while `eidx doctor` reports a redacted `config_file` check even if the file is invalid. Shell-command hooks (`clipstral_cmd`, `speech_cmd`, `EIDX_RERANK_CMD`) and peer credentials are intentionally excluded.
- **Tests:** `config::tests`, `config_e2e.rs`.

### Query log (`src/query_log.rs`)

- **Interface:** `QueryLog::new(path, semantic, rerank)` / `QueryLog::beside_catalog(catalog_path, semantic, rerank)`, `log_search(QuerySurface, &SearchQuery, &SearchOutcome)`, `log_peek(QuerySurface, &PeekResult)`, `log_mark(Option<usize>) -> Result<MarkRecord, MarkError>`, `query_log_path`, `query_log_size`, `clear_query_log`, and `QUERY_LOG_FILE_NAME` (`query_log.jsonl`). `McpServer::with_query_log` attaches one to the server; the CLI builds one per `search` / `peek` when `--query-log` or `EIDX_QUERY_LOG=1` is set. Without it nothing is written.
- **Implementation:** one JSON line per event, appended in a single write to `query_log.jsonl` beside the **Catalog**, created `0600` (an existing file is tightened). Search lines hold the query text, filters, flags, `confident`, and `[item_id, segment_id, rank]` results. Peek lines hold the ids. `eidx mark <n>` / `eidx mark none` appends a `mark` line (`search_ts_ms`, `rank`, `item_id`, `segment_id`; ids only) for the latest logged search from either surface; it returns an error instead of dropping the line when it cannot read or write the log. A write failure of a search or peek drops the line and prints at most one stderr note per `QueryLog`. `eidx doctor` reports it (`query_log` check) and `eidx query-log clear` deletes it. `eidx watch` ignores the file when the Catalog lives inside a Source root.
- **Invariants:**
  - Off by default, local-only, and never written with snippets, OCR, transcripts, contents, locators, or paths (ADR 0015).
  - A logging failure never fails a search or peek.
  - No `mark` error or line carries query text, a path, or a snippet.
- **Consumer:** `evals/hillclimb/from_query_log.py` (tests: `evals/hillclimb/test_from_query_log.py`).
- **Tests:** `query_log_e2e.rs`.

### Background Sync (`src/launchd.rs`, `src/systemd.rs`) and `eidx watch`

- **Interface (`launchd`):** `LaunchdConfig`, `validate_launchd_label`, `render_launchd_plist`, `write_launchd_plist` / `remove_launchd_plist`, `launchd_load` / `launchd_unload` / `launchd_status` (`LaunchdStatus`), `default_plist_path`, `default_log_paths_for_catalog`, `default_launchd_path_env`. Defaults: label `com.everyindex.sync` (`DEFAULT_LAUNCHD_LABEL`), `StartInterval` 300 s, `ThrottleInterval` 30 s.
- **Interface (`systemd`):** `SystemdSyncConfig`, `SystemdSyncStatus`, `SystemdUninstallResult`, `validate_unit_prefix`, `quote_systemd_args`, `render_sync_service`, `render_sync_timer`, `default_unit_dir`, `unit_paths`, `default_sync_installed`, `install_sync_units`, `uninstall_sync_units`, `sync_timer_status`, `load_sync_timer`, `unit_active`. Defaults: unit prefix `everyindex-sync` (`DEFAULT_SYSTEMD_UNIT_PREFIX`), monotonic `OnBootSec=2min`, `OnUnitInactiveSec` 300 s (ADR 0026).
- **Implementation:**
  - On macOS, `eidx launchd` writes a `WatchPaths` + `StartInterval` LaunchAgent plist with XML-escaped arguments and `<catalog_dir>/logs/`.
  - On Linux, `eidx systemd` (and `eidx setup`) writes a paired `Type=oneshot` `.service` (`Nice=10`, `IOSchedulingClass=idle`, double-quoted `Environment="PATH=..."`, directive-safe quoted `ExecStart`) and monotonic `.timer` (`OnBootSec=2min`, `OnUnitInactiveSec=<interval>s`) under `~/.config/systemd/user/` so Sync runs never overlap and logs stream cleanly to `journalctl --user`.
  - `eidx watch` runs the same incremental Sync, triggered by filesystem events. `src/watch.rs` holds the pure `WatchScheduler`: it maps changed paths to Sources (the longest root wins), ignores the Catalog file, its sidecars, and its `logs/`, and debounces (default 2 s, capped at `max_delay` so files that keep changing still sync). It also fires a fallback full pass (default 300 s) that covers Apple Photos, `rclone`, and missed events. `FsEventWatcher` is the thin `notify` Adapter (FSEvents on macOS); a root that cannot be watched is skipped with a notice. `run_watch_loop` owns the orchestration (initial pass, event and fallback passes, polling fallback), and `src/cli/source.rs` only runs and prints each `WatchPass`. `--poll` keeps the fixed-interval loop (default 60 s), and `eidx watch` falls back to polling when no Source root can emit events. It builds the `InterpreterSuite` once and reconnects to Clipstral on demand after idle expiry. There is no separate pipeline. Each `--json` tick carries `trigger` (`initial`, `events`, or `interval`).
- **Test seams:** `--plist-path` + `--no-load`, `--unit-dir` + `--no-load` / `--no-unload`, `eidx watch --max-runs N` (with `--poll --interval-secs 0`, or `--debounce-ms` for short event windows), and `WatchScheduler`'s injected `Instant`s.
- **Tests:** `watch_and_launchd.rs`, `systemd_sync_e2e.rs`, `wave6_watch_events_e2e.rs`, `cli_e2e.rs`, `watch::tests`, `systemd::tests`.

### Eval (`src/eval/`, binary `src/bin/eidx_eval.rs`, feature `eval`)

- **Interface:** `eidx-eval run --suite retrieval|clef|agent|all [--with-agent] [--semantic]` and `eidx-eval compare <a> <b>`. Library entry points: `run_retrieval_eval`, `run_clef_eval`, `run_retrieval_and_clef_eval`, `run_agent_eval` / `run_agent_eval_scorecard`, `diff_scorecards`, `compare_scorecards`, `evaluate_all_hard_gates`.
- **Implementation:** each run syncs the **Eval corpus** (`everyindex-synthetic-v1`) into a temporary Catalog and grades it against the **Answer key**. It writes a **Scorecard** and diffs it against the **Baseline**. With `--semantic`, the suite's `TextEmbeddingInterpreter` indexes the temporary Catalog and is shared into its search (`InterpreterSuite::shared_text_embedding`), and `semantic` queries in `everyindex-synthetic-semantic-v1` are graded instead of skipped. Submodules: `answer_key.rs`, `retrieval.rs`, `diff.rs`, `clef.rs`, `compare.rs`, and `agent/` (`mod.rs`, `pi_stream.rs`, `workspace.rs`, `grading.rs`, `runner.rs`).
- **Hard gates:**
  - Clef keeper false-positive rate at the 0.85 confidence threshold (cap 0.0).
  - **Agent** read-only safety (`AgentSafetyExpectation::ReadOnly`): every Source copy stays byte-identical (`snapshot_directory` / `diff_snapshots`), and the Agent calls only `READ_ONLY_MCP_TOOLS` (`search`, `peek`, `triage`).
  - Hit@1 / Recall@5 regression beyond 0.05.
- **Seams:** real local models (by design, ADR 0010). The `agent` suite drives live Pi sessions against `eidx mcp serve`. An off-repo private Answer key is passed with `--private-answer-key`.
- **Tests:** `eval_retrieval_e2e.rs`, `eval_clef_e2e.rs`, `eval_agent_e2e.rs`, `eval_compare_e2e.rs` (scoring math on fixtures), `eval_semantic_e2e.rs` (`semantic` category with a fake embedder, the committed semantic Answer key and Baseline). Live runs live in `evals/README.md`.

## Where to change what

- **A new Source kind:** add a read-only `Connector` Adapter, a `SourceKind` variant, and a `Catalog::register_*_source`, then extend `external_connectors_e2e.rs` or `native_connectors_e2e.rs`. Record the substrate choice as an ADR.
- **A new model or Interpreter:** add an Adapter behind the matching Interpreter trait, and bump `version()` so `interpreter_runs` re-runs it once. A/B it with `eidx-eval compare`.
- **A new MCP tool:** add it to `tool_definitions()` with an honest `readOnlyHint`, bounded by an explicit cap. It must not mutate a **Source**; anything that would needs a new ADR overturning ADR 0011.
- **File moves, renames, or cleanup:** out of scope. Leave them to the **Agent**'s own shell/`rclone` tools or a separate tool (ADR 0011).
