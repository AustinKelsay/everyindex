# Agent-first local interface over a human GUI

We build `organize-everything` as a headless local service exposed first as an **Agent** tool interface (CLI and MCP) rather than as a desktop GUI app. The core value is giving **Agents** eyes and hands over the **Owner**'s **Sources** to find media/documents and perform tedious cleanup; building a full GUI upfront slows down the core engine while adding little value to agent workflows.

## Considered Options

- **Desktop GUI first (Distill-style app):** Rejected for v1 because visual browsing is secondary to agentic retrieval and cleanup, and a thin human preview/search UI can sit on top of the exact same **Catalog** and **Action** engine later without rework.

## Amendments / Current State

- Renamed to **Everyindex** (`eidx`) by ADR 0011, which also removed the **Action** engine mentioned above. The tool gives **Agents** read-only eyes over the **Owner**'s **Sources**; cleanup and other file changes are left to the **Agent**'s own tools.
- Shipped entry points: the `eidx` CLI (`src/main.rs`), the `eidx mcp serve` stdio MCP server (`src/mcp/`), and the `eidx-eval` harness (`src/bin/eidx_eval.rs`). The Rust core remains headless and Agent-first.
- The optional [Raycast extension](../../extensions/raycast/README.md) gives the **Owner** quick search on macOS. This independently maintained TypeScript client invokes the existing CLI for compact **Matches** and explicit, bounded **Peeks** (ADR 0004). It has no direct **Catalog** access, background Sync or service of its own. The Rust crate excludes the extension and requires no Raycast installation.
- Typeahead and Peek always disable the **Query log** (ADR 0015). Visual search and sending partial queries to registered Tailnet peers (ADR 0016) each require opt-in. The client reads stored text without requesting keyframes. Only the Owner can explicitly open or reveal a verified local file through macOS. Source management stays outside Everyindex (ADR 0011).
