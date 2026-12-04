# AGENTS.md

`organize-everything` is a local, private, agent-first **Catalog** and **Action** interface that gives **Agents** eyes and hands across an **Owner**'s local Mac folders and cloud **Sources** without hoarding copies of files.

Read `GLOSSARY.md` and relevant files in `docs/adr/` before designing features, naming interfaces, or filing issues.

## Agent skills

### Issue tracker

Issues, specs, and wayfinding maps live as local markdown files under `.scratch/`. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default labels: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single context: `GLOSSARY.md` at the root, decisions in `docs/adr/`. See `docs/agents/domain.md`.

## Repository layout

- `GLOSSARY.md` — canonical domain language (single context)
- `docs/adr/` — architectural decision records
- `docs/agents/` — Matt Pocock skill configuration (`issue-tracker.md`, `triage-labels.md`, `domain.md`)
- `.scratch/open-questions/` — wayfinder map and decision tickets for unresolved architecture questions
- `.scratch/v1-local-tracer-bullet/` — v1 specification and vertical tracer-bullet tickets

## Working rules

- Branch off `main` for every change; keep `main` clean until reviewed.
- Preserve the index-in-place boundary (ADR 0002): the **Catalog** stores locators and **Interpretations**, never duplicate copies of source **Items**.
- Route every mutating **Action** through an **Action plan**, the **Approval policy**, and the **Action journal** with undo (ADR 0005).
- Surface the **Privacy boundary** explicitly on setup and caller connection (ADR 0006): local indexing stays on-host, while connecting a non-private cloud LLM sends returned data off-host.
- Keep agent retrieval two-stage (ADR 0004): `search` returns compact **Matches**; `peek` returns bounded detail on demand.
- Follow `/tdd` when building **Connectors**, **Interpreters**, **Catalog** queries, and **Action** execution: test external behavior and safety invariants rather than internal implementation details.
