# Architecture Decision Records

Every ADR below is **Accepted** except ADR 0005, which ADR 0011 **Superseded**. An ADR whose shipped shape evolved has an `## Amendments / Current State` section at its end. The original decision text stays unchanged as history. Module and Seam map: `docs/architecture.md`.

| ADR | Status | Decision | Key files |
| --- | --- | --- | --- |
| [0001](0001-agent-first-local-interface-over-human-gui.md) ✎ | Accepted | Headless **Agent**-first CLI + MCP; no GUI in v1. | `src/main.rs`, `src/mcp/` |
| [0002](0002-index-in-place-catalog-not-file-store.md) ✎ | Accepted | The **Catalog** stores locators and **Interpretations**, never copies of **Items**. | `src/catalog/`, `src/connector/mod.rs` (`MaterializedItem`) |
| [0003](0003-specialized-local-interpreters-with-decision-models.md) ✎ | Accepted | Small swappable local **Interpreters** plus a calibrated **Decision model** instead of one LLM. | `src/interpreter/`, `interpreter_runs` in `src/catalog/schema.rs` |
| [0004](0004-two-stage-search-and-peek-agent-contract.md) ✎ | Accepted | Two-stage `search` (compact **Matches**) then `peek` (bounded detail). | `src/catalog/`, `src/mcp/` |
| [0005](0005-approval-gated-reversible-actions-with-action-journal.md) | **Superseded by [0011](0011-everyindex-read-only-multimodal-index.md)** | ~~Every mutation goes through an Action plan, the Approval policy, and the Action journal with undo.~~ Historical record only; the Action layer was deleted. | none (removed) |
| [0006](0006-local-by-default-with-explicit-caller-privacy-boundary.md) ✎ | Accepted | Everything runs locally. The **Privacy boundary** is surfaced at caller connection instead of being enforced through ACLs. | `src/mcp/` (`PRIVACY_BOUNDARY_NOTICE`) |
| [0007](0007-rust-core-with-disposable-python-clipstral-helper.md) ✎ | Accepted | Rust core. Python is confined to a disposable Clipstral MLX helper. | `helpers/clipstral/`, `native/`, `build.rs` |
| [0008](0008-sqlite-fts5-sqlite-vec-single-file-catalog.md) ✎ | Accepted | Single-file SQLite + FTS5 + `sqlite-vec` with RRF hybrid ranking. | `src/catalog/schema.rs`, `src/catalog/` |
| [0009](0009-native-macos-apple-and-rclone-external-connectors.md) ✎ | Accepted | Native macOS **Connectors** for iCloud Drive and Apple Photos. `rclone` for external clouds. | `src/connector/`, `docs/cloud-smoke-checks.md` |
| [0010](0010-two-tier-synthetic-and-private-eval-harness.md) ✎ | Accepted | `eidx-eval` grades real local models against a committed synthetic corpus plus an off-repo private **Answer key**. | `src/eval/`, `src/bin/eidx_eval.rs`, `evals/` |
| [0011](0011-everyindex-read-only-multimodal-index.md) | Accepted | Rename to **Everyindex** (`eidx`) and delete the **Action** layer: a strictly read-only, local, multimodal index. File changes are left to the **Agent**'s own tools. | `src/lib.rs`, `src/connector/mod.rs`, `src/mcp/mod.rs`, `src/eval/agent.rs` |
| [0012](0012-local-semantic-text-search-opt-in.md) ✎ | Accepted | Local semantic search (opt-in `--semantic`, on by default since 2026-12-08): a local Ollama text-embedding Interpreter (`text_embedding` stage over stored Interpretations), a separate sqlite-vec table, gated fusion, and a no-match cutoff. | `src/interpreter/semantic.rs`, `src/catalog/text_embedding.rs`, `src/catalog/search/` |
| [0013](0013-private-known-item-hill-climb.md) | Accepted | Search quality is hill-climbed on the Owner's Catalog with a local-model-generated private Answer key, a dev/test split, a committed Ledger, and an aggregate-only committed Baseline gate. | `evals/hillclimb/` |

| [0014](0014-conservative-local-search-reranker.md) | Accepted | Local Qwen3 reranking of top-five text slots and OCR-rich images, on by default once the model is cached (never downloaded by search), preserving photo positions and confidence with silent fallback. | `helpers/rerank/`, `src/interpreter/rerank.rs`, `src/catalog/search/rerank.rs` |
| [0015](0015-opt-in-local-query-log.md) ✎ | Accepted | An opt-in (`--query-log`, `EIDX_QUERY_LOG=1`), local-only, mode-0600 `query_log.jsonl` beside the **Catalog** records real searches and peeks as query text plus result ids (no snippets, contents, or paths), so hill-climb queries can come from real use. `eidx query-log clear` deletes it. `eidx mark <n>` / `eidx mark none` records which Match was right. | `src/query_log.rs`, `evals/hillclimb/from_query_log.py` |
| [0016](0016-federated-tailnet-peer-search.md) | Accepted | Opt-in, one-hop Tailnet search and bounded Peek across independent read-only Catalogs. | `src/peer/`, `src/cli/peer.rs`, `src/mcp/mod.rs` |
| [0017](0017-vcard-directory.md) ✎ | Accepted | Explicit vCard exports and opt-in live macOS Contacts supply a searchable directory and local name resolution at query time. | `src/connector/contacts.rs`, `src/catalog/search/scope.rs` |
| [0018](0018-calendar-eventkit-ics.md) | Accepted | Live macOS EventKit occurrences and portable iCalendar events share one read-only Calendar Source kind, date and place facts, and v6 participant roles. | `src/connector/calendar.rs`, `native/apple_eventkit.m` |
| [0019](0019-reminders-eventkit-vtodo.md) | Accepted | Independently authorized macOS Reminders and portable iCalendar tasks share one read-only Source kind and date projection. | `src/connector/reminders.rs`, `native/apple_eventkit.m` |
| [0020](0020-pure-rust-office-and-ebook-interpreters.md) | Accepted | Pure-Rust, decompression-bounded **Interpreters** extract `.docx`, `.xlsx`, `.pptx`, `.epub`, and `.rtf` as `document_text` under wire-stable `ItemMediaKind::Text`. | `src/interpreter/document/`, `src/catalog/backfill.rs` |
| [0021](0021-multi-browser-and-gecko-profile-discovery.md) | Accepted | Expand `BrowserConnector` with read-only Firefox/Zen `places.sqlite` support and cross-platform multi-profile discovery across 11 major desktop browsers. | `src/connector/browser.rs`, `src/cli/doctor.rs`, `src/cli/setup.rs` |
| [0022](0022-mail-message-id-provenance.md) | Accepted | Store verified RFC 5322 outer-header Mail `Message-ID`s in Catalog v7 `mail_metadata` and expose `PeekResult.message_id`, while flattening decoded newlines in rendered Mail headers. | `src/connector/apple_mail/message_id.rs`, `src/catalog/schema.rs`, `src/catalog/peek.rs`, `src/peer/client.rs` |

✎ = has an Amendments / Current State section.

## Adding an ADR

Write one only when a decision is hard to reverse, would surprise a future reader, and came from a real trade-off. Take the next free number, follow the existing shape (decision paragraph → `## Considered Options` → `## Consequences`), and add a row here. Record later evolution as an amendment at the end of the ADR; leave the original decision text as written. When a later ADR reverses an earlier one, mark the earlier one **Superseded by ADR NNNN** at its top and in this table, and keep its text as history.
