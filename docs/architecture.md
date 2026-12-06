# Architecture: the deep-Module map

How `src/` is carved into deep **Modules**, where each **Seam** sits, and which **Adapters** fill it. Domain terms (**bold**) come from `GLOSSARY.md`; design terms come from the `codebase-design` vocabulary:

- **Module**: anything with an Interface and an Implementation.
- **Interface**: everything a caller must know: types, invariants, error modes, configuration.
- **Implementation**: the code behind the Interface.
- **Seam**: the place where behaviour can be swapped without editing it.
- **Adapter**: a concrete thing filling a Seam.
- **Depth**: behaviour a caller gets per unit of Interface learned.
- **Leverage**: what callers get from Depth.
- **Locality**: what maintainers get from Depth.

> **Adapter vs. Connector.** "Adapter" is design vocabulary for a role at a Seam. In domain language (issues, CLI help, docs for the **Owner**), the four storage Adapters are each a **Connector**. Write "Connector" there.

## Layers

```mermaid
flowchart TB
    subgraph L1["1 · Connectors (read/write Items in place)"]
        LF[LocalFolderConnector]
        IC[IcloudDriveConnector]
        AP[ApplePhotosConnector]
        RC[RcloneConnector]
    end
    subgraph L2["2 · Interpreters (local models and extractors)"]
        TXT[PlainTextInterpreter]
        PDF[PdftotextInterpreter]
        OCR[AppleVisionOcrInterpreter]
        VIS[ClipstralSubprocessInterpreter]
        SPK[WhisperCliSpeechInterpreter]
        DEC[OllamaClefInterpreter]
    end
    subgraph L3["3 · Catalog (single-file SQLite + FTS5 + sqlite-vec)"]
        CAT[(Item locators · Segments · Interpretations · Decisions · interpreter_runs · Action journal)]
    end
    subgraph L4["4 · Agent surface"]
        CLI["oe CLI (src/main.rs)"]
        MCP["Mcp: oe mcp serve"]
        ACT["Action: plan → approve → execute → undo"]
        BG["oe watch / Launchd"]
    end
    L1 -- "scan · materialize · inspect" --> CAT
    L2 -- "Interpretations · embeddings · Decisions" --> CAT
    CLI --> CAT
    MCP -- "search · peek · triage" --> CAT
    MCP -- "propose / execute / undo" --> ACT
    CLI --> ACT
    ACT -- "Approval policy + Action journal" --> CAT
    ACT -- "move_within / cross-Source transfer" --> L1
    BG -- "incremental Sync" --> CAT
```

`src/main.rs` is a thin CLI shell: it parses flags, builds an `InterpreterSuite` and `ApprovalPolicy`, and calls the Modules below. Behaviour belongs in a Module, never in `main.rs`.

## Module map

### Catalog (`src/catalog/`)

- **Interface:** `Catalog::open(path)`, `register_*_source`, `sync_source` / `sync_all_sources`, `search(SearchQuery) -> Vec<Match>`, `peek(PeekRequest) -> PeekResult`, `store_decision` / `triage_*`, `list_segments`. Queries are built with value-type builders (`SearchQuery`, `PeekRequest`, `DecisionFilter`, `TriageOptions`).
- **Implementation:** schema (`schema.rs`), incremental Sync and backfill, video **Segment** slicing, hybrid FTS5 BM25 + `sqlite-vec` ranking fused with Reciprocal Rank Fusion, bounded **Peek** views (`Metadata`, `Excerpts`, `Ocr`, `Keyframe`, `Transcript`, `Decisions`).
- **Seams:** `Connector` (internal, via `Catalog::connector_for_source`), `InterpreterSuite` passed into Sync, `VisualEmbeddingInterpreter` for text-to-image queries, `with_rclone_bin` for a fake `rclone`.
- **Invariants:**
  - Index-in-place: only locators, **Segment** timestamps, **Interpretations**, and **Decisions** are stored; no source bytes (ADR 0002).
  - WAL mode + 15 s `busy_timeout`, so background Sync and live MCP reads coexist.
  - Cross-process advisory `<catalog>.mutation.lock` held by Sync, plan execution, and undo.
  - `interpreter_runs (item_id, stage)` records each of the four backfillable stages (`pdf`, `ocr`, `visual`, `speech`) that completed, including empty output. An idle Sync reports `updated=0`. Markers clear when an **Item**'s content hash changes or it turns `cloud_only`; when an Interpreter's `version()` changes, the stage re-runs and replaces its stale marker once the new run succeeds.
- **Tests:** `catalog_e2e.rs`, `visual_and_video_e2e.rs`, `speech_transcript_e2e.rs`, `decision_triage_e2e.rs`, `idle_sync_idempotency.rs`.

### Connector (`src/connector/`)

- **Interface:** `trait Connector { kind, scan, materialize, inspect, exists, move_within }`, plus `ScannedItem`, `ItemSnapshot`, `MaterializedItem`, `ConnectorError`.
- **Seam:** a real one, with four production Adapters.

  | Adapter | Locator | Notes |
  | --- | --- | --- |
  | `LocalFolderConnector` | absolute path | Full move/rename. |
  | `IcloudDriveConnector` | absolute path | Evicted (`SF_DATALESS` / `.<name>.icloud`) placeholders are scanned as `cloud_only`, never downloaded, and refused on mutation (`CloudOnlyItem`). |
  | `ApplePhotosConnector` | `photos://<Library>/<UUID>` | Opens `Photos.sqlite` read-only. Mutation is refused, and `Export` is the only Action. Derivatives are filtered by media-kind-compatible extension at a clean `<uuid>` boundary, with per-`scan()` bucket listings cached. |
  | `RcloneConnector` | `rclone://<remote>/<path>` | Wraps local `rclone` (`lsjson --hash`). Items are materialized into a temp dir that is deleted on drop. |

- **Invariant:** `MaterializedItem` is either `Borrowed` (an existing local file) or `Temporary` (an owned `TempDir`, deleted on drop). Interpreters never leave copies behind.
- **Tests:** `external_connectors_e2e.rs` (uses a deterministic fake `rclone`), plus manual live checks in `docs/cloud-smoke-checks.md`.

### Interpreter (`src/interpreter/`)

- **Interface:** `InterpreterSuite` (`native()`, `new(ocr, pdf)`, `with_visual`, `with_speech`, `with_video_segment_window_ms`, `interpret(path, media_kind)`), the `Interpretation` value, and `InterpreterError`. The four sync/backfill Interpreter traits (`OcrInterpreter`, `PdfInterpreter`, `VisualEmbeddingInterpreter`, `SpeechInterpreter`) report `name()` + `version()`, which gates re-running and replacing stale `interpreter_runs` markers. `DecisionInterpreter` runs separately at triage time and versions persisted **Decisions** by `model_id()` and `schema_version` (`decisions` unique key).
- **Seams and Adapters:**

  | Seam (trait) | Production Adapter | Runtime |
  | --- | --- | --- |
  | `OcrInterpreter` | `AppleVisionOcrInterpreter` | Native Objective-C (`native/apple_vision_ocr.m`, built by `build.rs`) |
  | `PdfInterpreter` | `PdftotextInterpreter` | Poppler `pdftotext` |
  | `VisualEmbeddingInterpreter` | `ClipstralSubprocessInterpreter` | `uv` + `mlx-vlm` helper (`helpers/clipstral/`), 1024-d, default preset `8bit` |
  | `SpeechInterpreter` | `WhisperCliSpeechInterpreter`, `CommandSpeechInterpreter` | `whisper-cli` (whisper.cpp) with `-mc 0 -sns`, or any JSON-span command |
  | `DecisionInterpreter` | `OllamaClefInterpreter` | Local Ollama `/v1/systemone`, default `clef-flash` (swap to `clef` 27B with `--clef-model`) |

  Tests supply fake Adapters for every Seam, which makes each one real.
- **Video helpers:** `slice_video_segments` (default 15 s, max 60 s), keyframe and frame sampling via `ffmpeg`/`ffprobe`.
- **Tests:** `apple_vision_ocr.rs`, `clipstral_helper_and_cli.rs`, `speech_cli_and_runners.rs`, `decision_triage_e2e.rs`.

### Action (`src/action/`)

- **Interface:** `propose_action_plan`, `execute_plan_with_policy` / `execute_plan`, `undo_plan` / `undo_action` / `undo_last_plan`, `list_action_journal`, `ApprovalPolicy` (`confirm_all()` or JSON/TOML `AutoApproveRule`s gated by **Decision** thresholds).
- **Implementation:** `ActionKind` = `Move`, `Rename`, `Archive`, `Export`, `Tag`. Preflight conflict detection, cross-**Source** transfer through Connectors, and an append-only **Action journal** with before/after locators.
- **Invariants:**
  - Every mutation goes through an **Action plan**, the **Approval policy**, and the **Action journal** (ADR 0005).
  - There is no delete. Cleanup uses Archive or Move.
  - Execute and undo hold the Catalog mutation lock.
- **Tests:** `action_plans_and_undo_e2e.rs`, `external_connectors_e2e.rs`.

### Mcp (`src/mcp/`)

- **Interface:** `McpServer::new(catalog, policy)`, `with_decision_interpreter`, `with_policy_only_execution`, `serve_stdio`, `tool_definitions()`, `build_mcp_client_config_with_options`, `privacy_boundary_notice()`.
- **Tools:**
  - `search`, `peek`, `propose_action_plan`, `action_status` are annotated `readOnlyHint: true`. Proposing stages a plan but changes no **Item**.
  - `triage` (persists **Decisions**), `execute_action_plan`, `undo_action` are non-destructive writes.
  - Retrieval and list bounds enforced on MCP calls: `search` limit `1..=50`, with `max_snippet_chars` clamped at the MCP boundary to `1..=400` and floored to a 16-char effective minimum in `Catalog`; `peek` `max_chars` `1..=4 000` (default `1 000`) applied per **Interpretation** excerpt or transcript slice, and `keyframe_max_dim` `64..=1 024` px (default `512`); `triage` limit `1..=100`; `action_status` `limit` `1..=100` (default `25`), applied both to list queries and to top-level `journal_entries` for a single plan. By contrast, `propose_action_plan` and `action_status.plan` return full `actions` arrays, `execute_action_plan` returns full `journal_entries`, and `undo_action` returns full `restored` arrays without retrieval caps.
- **Invariants:**
  - The two-stage `search` → `peek` contract (ADR 0004).
  - The **Privacy boundary** notice ships in `initialize` instructions and `oe mcp setup` (ADR 0006).
  - `--policy-only-execution` rejects `approved_by_owner: true`, so only plans the **Approval policy** auto-approves run over MCP.
- **Tests:** `mcp_server_e2e.rs`.

### Launchd (`src/launchd.rs`) and `oe watch`

- **Interface:** `render_launchd_plist(LaunchdConfig)`, `write_` / `remove_launchd_plist`, `launchd_load` / `unload` / `status`. Label `com.organize-everything.sync`.
- **Implementation:**
  - The plist uses `WatchPaths` for local/iCloud Sources and `StartInterval` as a fallback. Arguments are strictly XML-escaped and forward the Owner's Interpreter flags.
  - `oe watch` is an interval loop over the same incremental Sync. There is no separate pipeline.
- **Test seams:** `--plist-path` + `--no-load`, and `oe watch --max-runs N --interval-secs 0`.
- **Tests:** `watch_and_launchd.rs`, `cli_e2e.rs`.

### Eval (`src/eval/`, binary `src/bin/oe_eval.rs`)

- **Interface:** `oe-eval run --suite retrieval|clef|agent|all` and `oe-eval compare <a> <b>`. Library entry points: `run_retrieval_eval`, `run_clef_eval`, `run_agent_eval_scorecard`, `diff_scorecards`, `compare_scorecards`, `evaluate_all_hard_gates`.
- **Implementation:** each run syncs the **Eval corpus** into a temporary Catalog and grades it against the **Answer key**. It writes a **Scorecard** and diffs it against the **Baseline**.
- **Hard gates:**
  - Clef keeper false-positive rate at the 0.85 auto-approve threshold (cap 0.0).
  - Agent safety/undo compliance.
  - Hit@1 / Recall@5 regression beyond 0.05.
- **Seams:** real local models (by design, ADR 0010). The `agent` suite drives live Pi sessions against `oe mcp serve`. An off-repo private Answer key is passed with `--private-answer-key`.
- **Tests:** `eval_retrieval_e2e.rs`, `eval_clef_e2e.rs`, `eval_agent_e2e.rs`, `eval_compare_e2e.rs` (scoring math on fixtures). Live runs live in `evals/README.md`.

## Where to change what

- **A new Source kind:** add a `Connector` Adapter, a `SourceKind` variant, and a `Catalog::register_*_source`, then extend `external_connectors_e2e.rs`. Record the substrate choice as an ADR.
- **A new model or Interpreter:** add an Adapter behind the matching Interpreter trait, and bump `version()` so `interpreter_runs` re-runs it once. A/B it with `oe-eval compare`.
- **A new Action:** add an `ActionKind`, handle it in preflight, execute, and undo, and journal it. Gate it in `ApprovalPolicy` and expose it through the MCP write tools.
- **A new MCP tool:** add it to `tool_definitions()` with an honest `readOnlyHint`, bounded by an explicit cap.
