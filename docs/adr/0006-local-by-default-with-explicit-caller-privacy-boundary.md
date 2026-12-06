# Local by default with an explicit caller Privacy boundary

All **Catalog** storage and local **Interpreters** run exclusively on the **Owner**'s machine, and v1 intentionally avoids building complex per-folder ACLs or redaction/fencing layers inside the tool. Instead, setup and caller-connection surfaces make the **Privacy boundary** explicit: data stays on-host unless the **Owner** connects a non-private cloud LLM as an **Agent**, and the tool actively steers the **Owner** toward local or privacy-preserving providers.

## Considered Options

- **Per-folder sensitivity labels and built-in caller redaction in v1:** Rejected for now to keep v1 simple; the **Owner** intends to pair this tool only with local models or trusted private cloud providers, and per-**Source** scoping can be added later if mixed-trust **Agents** become necessary.

## Amendments / Current State

- The **Privacy boundary** notice is shipped in three places: MCP `initialize` instructions, `oe mcp setup` output (text and `--json`), and on stderr when `oe mcp serve` starts.
