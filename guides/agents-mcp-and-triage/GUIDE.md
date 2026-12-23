# 05. Agents, MCP & Clef Triage

[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **Agents** · `eidx 0.9.0`

`eidx mcp serve` gives any MCP-compatible Agent bounded eyes over your Catalog through exactly three default tools (`search`, `peek`, `triage`), with hard server-side output clamps and zero file-mutating capability.

## 1. Connect Codex, Claude, or Pi with explicit Privacy boundaries

![eidx mcp setup prints the Privacy boundary notice and client JSON, while eidx mcp serve exposes exactly search, peek, and triage with zero destructive tools.](../annotated/15-mcp-and-privacy.png)

Run `eidx mcp setup` to print the ADR 0006 **Privacy boundary** warning and a copy-paste JSON block pointing at your installed `eidx` binary.

Over stdio JSON-RPC, `search` and `peek` carry `readOnlyHint: true` and `destructiveHint: false`. `triage` carries `readOnlyHint: false` solely because it can persist Decisions in the SQLite Catalog when `persist: true`. Opting into `--query-log` adds a fourth `mark` tool that appends result IDs only (never content or paths) to `query_log.jsonl`.

- **Hard clamps:** `search` clamps `limit` to 1–50 and snippets to 1–400 chars; `peek` clamps `max_chars` to 1–4000 and keyframes to 64–1024 px.
- **Privacy notice:** Indexing stays 100% local, but a cloud LLM Agent sees whatever tool results return. Prefer local or privacy-preserving models.

> **Keep financials isolated:** Exclude sensitive financial Sources by storing them in a dedicated Catalog (e.g. `financials.sqlite`) separate from the general Catalog served to `eidx mcp serve`.

```bash
eidx mcp setup
eidx --visual mcp serve
# Optional opt-in query log for local hill climbs:
# eidx --query-log mcp serve
```

## 2. Run calibrated Clef Decisions without touching files

![Clef evaluates screenshots with calibrated probabilities, 1 of 12 clear the synthetic 0.80 bar, and eidx search --decision filters stored Decisions.](../annotated/16-clef-triage.png)

`eidx triage` asks a local **Decision model** (Ollama `clef-flash` 9B default, `clef` 27B, or any loopback `--triage-url` chat/System One server) a typed question: `noul` (yes/no), `choice` (one of your options), or `score` (numeric range).

Each **Decision** stores its outcome, probability distribution, and calibrated confidence inside the Catalog so `eidx search --decision key=outcome --min-confidence 0.85` filters Matches cleanly while leaving every Source file untouched.

- **Clutter triage:** 1 of 12 synthetic screenshots cleared the 0.80 demo threshold (eval suite grades at 0.85 with 0% keeper false positives).
- **Keeper safety:** Tax Summary 2025 returned `no` at `0.99` confidence.
- **Bucket choice:** Hotel receipt landed in `receipt` at `0.96` probability.

```bash
eidx --clef-model clef triage --source screens --all \
  --question is_throwaway_clutter --kind noul \
  --expect yes --min-confidence 0.80 \
  --instructions "Is this temporary throwaway clutter safe to ignore?"
eidx --clef-model clef triage --no-persist --locator ~/"Desktop/Screens/Receipt Scan 2026-10-14.png" \
  --question bucket --kind choice \
  --option receipt --option reference --option debug --option personal \
  --instructions "Which bucket does this Item belong in?"
eidx search --decision is_throwaway_clutter=yes --min-confidence 0.80
```

## MCP server tool contract

| Tool | Annotations | Hard bounds & writes |
| --- | --- | --- |
| `search` | `readOnlyHint: true`, `destructiveHint: false` | `limit` 1–50, `max_snippet_chars` 1–400 · writes nothing |
| `peek` | `readOnlyHint: true`, `destructiveHint: false` | `max_chars` 1–4000, `keyframe_max_dim` 64–1024 · writes nothing |
| `triage` | `readOnlyHint: false`, `destructiveHint: false` | `limit` 1–100 · persists Decisions in Catalog only when `persist: true` |
| `mark` (opt-in `--query-log`) | Only listed when query log enabled | Appends rank + Item/Segment IDs to `query_log.jsonl` (mode 0600) |
