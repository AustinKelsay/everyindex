# Security Policy

## Scope & Threat Model

**Everyindex** runs locally on the **Owner**'s machine with strictly read-only access to registered **Sources** (ADR 0011). All indexing, OCR, visual embedding, speech transcription, and Clef **Decision** evaluation happen on-host.

Key security and privacy boundaries:
- **Source read-only invariant:** Connectors and CLI/MCP surfaces never mutate Source files.
- **MCP `image_path` boundary:** Visual similarity queries over MCP accept only indexed locators, `item:<id>` references, or regular files strictly inside registered **Sources** (opened with symlink and non-regular-file guards).
- **Explicit Privacy boundary (ADR 0006):** If an Owner connects a cloud-hosted **Agent** to `eidx mcp serve`, returned **Matches**, **Peek** excerpts/keyframes, and **Decisions** are sent to that Agent. Everyindex displays an explicit notice on `eidx mcp setup`, `eidx mcp serve`, MCP `initialize`, and private-mode `eidx-eval` runs.
- **Supply-chain pinning:** The disposable Python Clipstral helper pins both its Python dependency graph (`helpers/clipstral/uv.lock`, invoked with `--frozen`) and its default HuggingFace model commit SHA.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report suspected vulnerabilities privately via GitHub Security Advisories for `AustinKelsay/everyindex` (or contact the repository maintainer directly) with:
- A clear description of the issue and affected component (`catalog`, `connector`, `interpreter`, `mcp`, `cli`, or `helpers/clipstral`).
- Minimal reproduction steps using synthetic files only.
- Impact assessment (e.g., Source read-only violation, path traversal outside registered Sources, command injection, or unintended data disclosure).

We aim to acknowledge reports within 72 hours and publish a fix promptly once verified.
