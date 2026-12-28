//! # Everyindex
//!
//! A local, private, read-only, agent-first multimodal index across an **Owner**'s
//! local folders and cloud **Sources**. Nothing is copied into a vault and nothing is
//! ever moved, renamed, or deleted: the **Catalog** stores **Item** locators,
//! **Segment** timestamps, **Interpretations**, and **Decisions** only. Terminology
//! follows `GLOSSARY.md`.
//!
//! ## Module map
//!
//! - [`connector`] — the read-only boundary for each **Source** (local folders,
//!   Apple iCloud Drive and Photos, `rclone` clouds); lists and temporarily
//!   materializes **Items** in place without ever mutating them.
//! - [`interpreter`] — local **Interpreters** (PDF text, OCR, speech-to-text,
//!   Clipstral visual embeddings, video Segment slicing, **Decision models**) that
//!   produce **Interpretations** for Items and Segments.
//! - [`catalog`] — the SQLite + FTS5 + sqlite-vec **Catalog**: Source sync, hybrid
//!   search returning compact **Matches**, bounded **Peeks**, and **Decision**
//!   triage behind the single [`catalog::Catalog`] Interface.
//! - [`peer`] — opt-in, one-hop Tailnet search and bounded Peek (ADR 0016).
//! - [`mcp`] — the Model Context Protocol stdio server exposing exactly three read-only
//!   index tools (`search`, `peek`, `triage`) to **Agents**, plus the explicit
//!   **Privacy boundary** notice.
//! - `eval` (behind the `eval` Cargo feature) — the synthetic and private Eval &
//!   regression harness (retrieval, Clef Decision calibration, live Agent runs,
//!   Scorecard comparison).
//! - [`query_log`] — the opt-in, local-only log of the Owner's searches and peeks (query text
//!   and result ids; ADR 0015) that future evals can be built from.
//! - [`launchd`] — macOS LaunchAgent helpers for background Catalog sync.
//! - [`systemd`] — Linux `systemd --user` timer helpers for background Catalog sync (ADR 0026).
//!
//! The `eidx` binary (`src/main.rs`) is the Owner/Agent CLI over these modules and
//! `eidx-eval` (`src/bin/eidx_eval.rs`) drives the Eval harness.

pub mod catalog;
pub mod config;
pub mod connector;
pub mod distill;
#[cfg(feature = "eval")]
pub mod eval;
pub mod interpreter;
pub mod launchd;
pub mod mcp;
pub mod peer;
pub mod query_log;
pub(crate) mod subprocess;
pub mod systemd;
pub mod watch;
