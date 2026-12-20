# ADR 0033 — Cross-platform local HTTP triage / Decision Interpreter (`--triage-url`)

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Allow the Owner to select a local loopback HTTP `DecisionInterpreter` (`--triage-url` / `EIDX_TRIAGE_URL`, optional `--triage-model` / `EIDX_TRIAGE_MODEL`) on any platform (Linux, Intel Mac, Apple Silicon). Everyindex reuses `local_http::Endpoint`, `ureq`, `serde_json`, `DecisionQuestion`, `DecisionResult`, and `validate_decision_results` with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

```sh
export EIDX_TRIAGE_URL=http://127.0.0.1:8084
export EIDX_TRIAGE_MODEL=qwen2.5-vl-7b
eidx doctor
eidx triage --all --question is_clutter --instructions "Is this throwaway clutter?"
```

1. **Precedence and config propagation.**
   - `--triage-url` / `EIDX_TRIAGE_URL` takes precedence over `--ollama-url` / `--clef-model` (`OllamaClefInterpreter`) in `eidx triage`, `eidx triage --messages`, and `eidx mcp serve`.
   - Setting `--triage-url` marks the `ollama_clef` `doctor` check as unused (`ok`) and skips probing Ollama altogether when `--semantic-url` is also set or semantic search is off, so non-Ollama hosts get clean `eidx doctor` reports.
   - `eidx mcp setup` forwards `--triage-url` (and `--triage-model=<model>` when set) and omits `--clef-model` when `--triage-url` is active. Background Sync (`launchd` / `systemd`) does not run triage and omits `--triage-url` / `--triage-model`. Raycast strips Sync/triage-only `EIDX_TRIAGE_*` / `EIDX_CLEF_MODEL` env vars during read-only `search` and `peek`.

2. **Privacy boundary and transport hardening.**
   - `--triage-url` is validated through `local_model_url`: HTTP(S) only, loopback-pinned (`127.0.0.1`, `[::1]`, or `localhost`) without DNS, proxies or redirects disabled, credentials, fragments, and control characters rejected. `--triage-model` rejects control characters.
   - Validated before opening the Catalog on every command except `eidx doctor`, which reports bad or unreachable configurations in redacted checks without echoing URLs, model IDs, or response bodies.
   - Image attachments (`DecisionImage::Path` or `Bytes`) are bounded to 4 MiB per image (`MAX_DECISION_IMAGE_BYTES`), 8 images max (`MAX_DECISION_IMAGES`), and 16 MiB total (`MAX_DECISION_TOTAL_IMAGE_BYTES`), opened with `O_NONBLOCK` + regular-file verification, magic-byte sniffed and matched against safe image MIME types (`image/jpeg`, `image/png`, `image/webp`, `image/gif`), and never leak host paths.
   - Server validation errors redact untrusted model strings so response bodies never leak into CLI stderr or MCP tool outputs.
   - `eidx doctor` probes `--triage-url` with a tiny synthetic text-only `Noul` question under a 2-second deadline (`PROBE_TIMEOUT`) and verifies a strictly valid `DecisionResult` without opening any Catalog.

3. **OpenAI `/v1/chat/completions` & loopback `/v1/systemone` wire contracts.**
   - A bare origin or root path selects `/v1/chat/completions` (compatible with `llama-server`, `vLLM`, `LM Studio`, `mlx_lm.server`, `mlx-vlm`, Ollama `/v1/chat/completions`, and `LocalAI`). Non-root paths are used verbatim.
   - When the path ends with `/v1/systemone` or `/systemone`, the adapter sends the structured System One payload (`state`, `images`, `questions`, optional `model`) over the hardened loopback transport and parses `answers` via the existing System One validator.
   - On all other routes (default `/v1/chat/completions`), the adapter sends deterministic JSON-mode chat completions (`temperature: 0.0`, `response_format: {"type": "json_object"}`, optional `model`), using plain string `content` for text-only inputs and OpenAI `text` + `image_url` (`data:<mime>;base64,...`) parts when images are attached.
   - Bounds evaluation timeouts to 120 seconds and HTTP response bodies to 2 MiB. Parses strict JSON responses (allowing a single outer markdown JSON fence) and validates every returned answer through `DecisionResult::validate_against` and `validate_decision_results`, rejecting prose, out-of-range scores/probabilities, missing or duplicate keys, and contradictory outcomes.

4. **Model identity and Decision persistence.**
   - `HttpDecisionInterpreter::model_id()` returns `"http_triage:<model>"` (or `"http_triage:default"` when `--triage-model` is omitted), cleanly isolated from Ollama Clef model IDs (`"clef-flash"`, `"clef"`) inside the existing `decisions` unique index `(item_id, COALESCE(segment_id, -1), question_key, schema_version, model_name)`.

## Considered Options

- **Require Ollama `/v1/systemone` for all triage:** Rejected. Locks Linux and non-Ollama users out of triage even when they already run local OpenAI-compatible servers (`llama-server`, `vLLM`, `LM Studio`, `mlx_lm.server`) for the other four ML stages.
- **Unvalidated free-text LLM output:** Rejected. Violates ADR 0003's typed, non-generative Decision contract (`Noul`, `Choice`, `Score`) with strict probabilities and zero prose leakage.

## Consequences

- Completes 5-of-5 cross-platform loopback HTTP model parity across every local ML stage in Everyindex: text embeddings (`--semantic-url`), text reranking (`--rerank-url`), visual search (`--visual-url`), speech-to-text (`--speech-url`), and calibrated triage (`--triage-url`).
- Every persisted HTTP Decision is clearly attributed to `http_triage:<model>` so owners can compare or filter Decisions alongside Ollama Clef runs without overwriting them.
