# Domain Docs

How contributors and engineering agents should use Everyindex's domain documentation.

## Before exploring, read these

- **`GLOSSARY.md`** at the repo root — canonical terms (`Catalog`, `Source`, `Item`, `Segment`, `Interpretation`, `Match`, `Peek`, `Decision`, `Privacy boundary`) and terms to avoid.
- **`docs/adr/README.md`** — one-line index of all architectural decisions (`0001`–`0038`). Read the ADRs that touch the area you are editing; each ADR's `## Amendments / Current State` section records how the shipped code evolved.

## File structure

```
/
├── GLOSSARY.md
├── docs/
│   ├── architecture.md
│   └── adr/
│       ├── 0001-agent-first-local-interface-over-human-gui.md
│       ├── 0002-index-in-place-catalog-not-file-store.md
│       └── 0011-everyindex-read-only-multimodal-index.md
└── src/
```

## Use the glossary's vocabulary

When naming a domain concept (in an issue title, refactor proposal, doc comment, or test name), use the term defined in `GLOSSARY.md` and avoid retired synonyms (for example, use `Match` rather than `Hit`, and do not reintroduce retired `Action plan` / `Approval policy` terminology).

## Flag ADR conflicts

If a proposal contradicts an accepted ADR, surface it explicitly rather than silently overriding it:

> _Contradicts ADR-0011 (read-only Sources), but worth reopening because…_
