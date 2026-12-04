# Organize Everything

A local, private, agent-first **Catalog** and **Action** layer for everything outside coding sessions: documents, photos, screenshots, videos, and screen recordings spread across your Mac, iCloud, and Google.

Instead of copying your files into another app, `organize-everything` keeps a lightweight local **Catalog** of *where* your **Items** live and *what's inside* them—giving **Agents** (and optionally a thin human UI later) eyes to search/inspect and safe, reversible hands to organize.

## High-Level Model

- **Connectors** — Unified read/write boundary over **Sources** (local Mac folders, iCloud Drive/Photos, Google Drive/Photos).
- **Interpreters** — Specialized local models that make **Items** and video **Segments** understandable:
  - **Clipstral** for visual & short video clip search
  - **OCR & speech-to-text** for exact words on screen, in PDFs, and spoken aloud
  - **Decision models** (e.g. Clef / Jev) for fast, calibrated `yes/no`, `choice`, and `score` triage without prose generation
  - **Optional LLM** only when an actual summary is needed
- **Search & Peek** — Two-stage retrieval designed for **Agents**: compact **Matches** first, then targeted **Peek** inspection without flooding context.
- **Actions** — Configurable **Approval policy** plus an **Action journal** with quick undo for moving, renaming, tagging, or transferring **Items** safely.

## Repo Guide (Matt Pocock Workflow)

- [`GLOSSARY.md`](./GLOSSARY.md) — Canonical domain vocabulary
- [`docs/adr/`](./docs/adr/) — Architectural Decision Records for settled trade-offs
- [`docs/agents/`](./docs/agents/) — Issue tracker, triage labels, and domain doc rules for agent skills
- [`.scratch/open-questions/map.md`](./.scratch/open-questions/map.md) — Wayfinder map of the critical open decisions to resolve before or alongside v1 implementation
- [`.scratch/v1-local-tracer-bullet/spec.md`](./.scratch/v1-local-tracer-bullet/spec.md) — v1 specification
- [`.scratch/v1-local-tracer-bullet/issues/`](./.scratch/v1-local-tracer-bullet/issues/) — Vertical tracer-bullet tickets with dependency edges

## Privacy Boundary

The **Catalog** and local **Interpreters** run on your Mac. The only way indexed data leaves your machine is if you connect a non-private cloud LLM to the agent interface—so prefer local models or privacy-preserving providers.
