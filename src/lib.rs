//! # organize-everything
//!
//! A local, private, agent-first indexing and organization interface across an
//! **Owner**'s local folders and cloud **Sources**. Nothing is copied into a vault:
//! the **Catalog** stores **Item** locators, **Segment** timestamps, and
//! **Interpretations** only, and every change goes through approval-gated,
//! reversible **Actions**. Terminology follows `GLOSSARY.md`.
//!
//! ## Module map
//!
//! - [`connector`] — the read/write boundary for each **Source** (local folders,
//!   Apple iCloud Drive and Photos, `rclone` clouds); lists, reads, and mutates
//!   **Items** in place.
//! - [`interpreter`] — local **Interpreters** (PDF text, OCR, speech-to-text,
//!   Clipstral visual embeddings, video Segment slicing, **Decision models**) that
//!   produce **Interpretations** for Items and Segments.
//! - [`catalog`] — the SQLite + FTS5 + sqlite-vec **Catalog**: Source sync, hybrid
//!   search returning compact **Matches**, bounded **Peeks**, and **Decision**
//!   triage behind the single [`catalog::Catalog`] Interface.
//! - [`action`] — **Action plans**, the **Approval policy**, safe execution, and the
//!   append-only **Action journal** used for undo.
//! - [`mcp`] — the Model Context Protocol stdio server exposing the Catalog and
//!   Action plans to **Agents**, plus the explicit **Privacy boundary** notice.
//! - [`eval`] — the synthetic and private Eval & regression harness (retrieval,
//!   Clef Decision calibration, live Agent runs, Scorecard comparison).
//! - [`launchd`] — macOS LaunchAgent helpers for background Catalog sync.
//!
//! The `oe` binary (`src/main.rs`) is the Owner/Agent CLI over these modules and
//! `oe-eval` (`src/bin/oe_eval.rs`) drives the Eval harness.

pub mod action;
pub mod catalog;
pub mod connector;
pub mod eval;
pub mod interpreter;
pub mod launchd;
pub mod mcp;
