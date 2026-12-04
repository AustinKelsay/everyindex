# Agent-first local interface over a human GUI

We build `organize-everything` as a headless local service exposed first as an **Agent** tool interface (CLI and MCP) rather than as a desktop GUI app. The core value is giving **Agents** eyes and hands over the **Owner**'s **Sources** to find media/documents and perform tedious cleanup; building a full GUI upfront slows down the core engine while adding little value to agent workflows.

## Considered Options

- **Desktop GUI first (Distill-style app):** Rejected for v1 because visual browsing is secondary to agentic retrieval and cleanup, and a thin human preview/search UI can sit on top of the exact same **Catalog** and **Action** engine later without rework.
