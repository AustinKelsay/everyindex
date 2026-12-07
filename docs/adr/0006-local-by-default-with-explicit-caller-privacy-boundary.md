# Local by default with an explicit caller Privacy boundary

All **Catalog** storage and local **Interpreters** run exclusively on the **Owner**'s machine, and v1 intentionally avoids building complex per-folder ACLs or redaction/fencing layers inside the tool. Instead, setup and caller-connection surfaces make the **Privacy boundary** explicit: data stays on-host unless the **Owner** connects a non-private cloud LLM as an **Agent**, and the tool actively steers the **Owner** toward local or privacy-preserving providers.

## Considered Options

- **Per-folder sensitivity labels and built-in caller redaction in v1:** Rejected for now to keep v1 simple; the **Owner** intends to pair this tool only with local models or trusted private cloud providers, and per-**Source** scoping can be added later if mixed-trust **Agents** become necessary.

## Amendments / Current State

- The **Privacy boundary** notice (`PRIVACY_BOUNDARY_NOTICE` in `src/mcp/mod.rs`) is shipped in four places: MCP `initialize` instructions, `eidx mcp setup` output (text and `--json`), stderr when `eidx mcp serve` starts, and `eidx-eval` before private-mode **Agent** sessions.
- Since ADR 0011 the notice also states that Everyindex is read-only: **Items** are never modified. The data that can leave the host through a cloud **Agent** is what `search`, `peek`, and `triage` return (**Matches**, excerpts, keyframes, transcripts, and **Decisions**).
