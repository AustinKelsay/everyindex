# Everyindex Guides (v0.9.0)

Open the interactive searchable portal at [`index.html`](index.html), or jump directly into any of the 7 task-oriented guides below.

> Captured live with `eidx 0.9.0` on 2026-12-23 across isolated synthetic Catalogs (`evals/corpus/`, `evals/seed_scenarios.py`, loopback Tailnet peer, and offline synthetic Executor/Directory fixtures). Verified 0 source files copied and 0 modified. Clef triage probabilities carry forward the verified synthetic corpus capture from `guide/captures/session.json`.

## Walkthrough Video

[![Everyindex walkthrough poster](video/out/poster.png)](video/out/poster.png)

[Open the 55-second tour](index.html#video) to follow a search from a remembered detail to the exact slide in a recording. Each chapter links to the matching guide. Without the local MP4, the same controls step through stills from the film.

[Download film](https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-explainer.mp4) · [Download PDF](https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-guides.pdf) · [Production notes](video/production.md) · [Contact sheet](video/out/contact-sheet.png) · Render locally with `node guides/video/render.mjs`.

| Time | Chapter |
| --- | --- |
| 0:00 | [Meet Everyindex](getting-started/index.html#step-1) |
| 0:05 | [Search by a detail](searching-everything/index.html#step-1) |
| 0:14 | [Find a slide in a video](searching-everything/index.html#step-2) |
| 0:24 | [Ask your agent](agents-mcp-and-triage/index.html#step-1) |
| 0:33 | [What an agent can see](agents-mcp-and-triage/index.html#reference) |
| 0:41 | [Choose your sources](getting-started/index.html#step-2) |
| 0:51 | [Start with eidx setup](getting-started/index.html#step-1) |

## The 7 Modular Guides

| # | Guide | Category | Summary |
| --- | --- | --- | --- |
| 01 | [Getting Started & Configuration](getting-started/GUIDE.md) ([HTML](getting-started/index.html)) | Foundations | Install eidx on macOS or Linux, preview Sources with eidx setup, store defaults in config.toml, and verify zero-mutation in-place indexing. |
| 02 | [Searching Everything (Hybrid, Media & Raycast)](searching-everything/GUIDE.md) ([HTML](searching-everything/index.html)) | Retrieval | Fuse lexical FTS5, semantic embeddings, Clipstral visual search, unified Qwen3-VL reranking, Contacts/Calendar/Reminders filters, video keyframes, and Raycast. |
| 03 | [Connecting Apps with Executor](connecting-apps-with-executor/GUIDE.md) ([HTML](connecting-apps-with-executor/index.html)) | Connectors | Discover read-only Executor app queries, auto-generate mappings for Google Drive, Gmail, Linear, Plaid, Google Calendar, and GitHub, and hand off executor_ref to Agents. |
| 04 | [Documents, Archives & Reading](documents-archives-and-reading/GUIDE.md) ([HTML](documents-archives-and-reading/index.html)) | Sources | Index Office, iWork, OpenDocument, HTML/webarchive, scanned PDFs, Obsidian vaults, Mac apps, WhatsApp/Telegram/Slack/Signal exports, and Kindle/Apple Books/bookmarks. |
| 05 | [Agents, MCP & Clef Triage](agents-mcp-and-triage/GUIDE.md) ([HTML](agents-mcp-and-triage/index.html)) | Agents | Connect Codex, Claude, or Pi over stdio MCP with hard-clamped bounds, run calibrated Clef triage Decisions, and keep the Privacy boundary explicit. |
| 06 | [Tailnet Peers & Directory Integration](tailnet-and-directory/GUIDE.md) ([HTML](tailnet-and-directory/index.html)) | Federation | Federate read-only search across Macs and Linux hosts over Tailscale, serve live Directory overlays from general and isolated financials.sqlite Catalogs, and emit card suggestions offline. |
| 07 | [Linux, Always-On Sync & Local HTTP Models](linux-and-local-http-models/GUIDE.md) ([HTML](linux-and-local-http-models/index.html)) | Operations | Run background sync with watch, macOS launchd, or Linux systemd --user, configure Tesseract OCR, wire all five loopback HTTP model URLs, and opt in to authenticated oMLX. |

## Rebuilding & QA

```bash
# Rebuild HTML portal, 7 guides, annotated plates, widescreen PDF, and run Ardia desktop+mobile QA
node guides/build.mjs

# Re-capture all real eidx outputs from scratch against isolated synthetic fixtures first
node guides/build.mjs --capture
```
