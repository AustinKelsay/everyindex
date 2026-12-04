# Wayfinder Map: Unblock v1 Implementation

## Destination

Resolve the six critical architectural and ergonomic questions required to flip the v1 tracer-bullet tickets in `.scratch/v1-local-tracer-bullet/issues/` from `needs-info` to `ready-for-agent` and start building slice `01`.

## Notes

- Domain language: `GLOSSARY.md`; settled trade-offs: `docs/adr/0001`–`0006`.
- Local hardware target: Apple Silicon Mac (128 GB unified memory, macOS 26.7.3) with `python3`, `uv`, `cargo`, `node`, `bun`, and `ffmpeg` available locally.
- Consult `/grilling` + `/domain-modeling` for `grilling` tickets, `/research` for `research` tickets, and `/prototype` for `prototype` tickets.
- Keep answers crisp and concrete; graduate any newly settled hard-to-reverse decision into `docs/adr/`.

## Decisions so far

<!-- One line per resolved ticket: - [<closed ticket title>](./issues/<file>): <one-line gist> -->

## Not yet specified

- **Background sync rhythm:** Continuous macOS FSEvents watcher vs. scheduled polling vs. on-demand sync before search (depends on runtime stack and first dogfood **Source**).
- **Web / local Firecrawl capture Connector:** How saved URLs or local web crawls enter the **Catalog** alongside files and media (likely a v1.1 spec after local + first cloud **Connector** work).
- **Optional LLM summarizer routing:** Which local or privacy-preserving LLM handles selective summarization once Clef **Decisions** filter a long message list or document set.
- **Thin human preview UI:** Whether a tiny Spotlight/QuickLook preview surface is needed once the **Agent** interface is running daily.

## Out of scope

- Full desktop GUI workspace (ruled out of v1 by ADR 0001).
- Central managed file vault copying source **Items** (ruled out by ADR 0002).
- Permanent deletion by **Agents** (ruled out by ADR 0005).
- Per-folder ACLs or inline caller redaction in v1 (ruled out by ADR 0006).
