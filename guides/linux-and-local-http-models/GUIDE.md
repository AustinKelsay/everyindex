# 07. Linux, Always-On Sync & Local HTTP Models

[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **Operations** · `eidx 0.9.0`

Everyindex v0.9.0 completes its cross-platform local HTTP model suite so Linux workstations and Intel or Apple Silicon Macs can plug into any loopback OpenAI-compatible, TEI, whisper.cpp, or authenticated oMLX server without touching the cloud.

## 1. Event-driven watch, macOS launchd & Linux systemd --user

![eidx watch reacts to filesystem events in seconds, eidx launchd writes a macOS LaunchAgent, and eidx systemd print outputs Linux systemd --user service and timer units.](../annotated/19-watch-launchd-systemd.png)

`eidx watch` listens for native filesystem events (FSEvents on macOS, inotify on Linux) and syncs only the changed Source about 2 seconds later, with a 300-second full fallback pass for app stores and rclone.

For unattended background Sync, run `eidx launchd install` on macOS (`com.everyindex.sync` with `WatchPaths`) or `eidx systemd install --interval-secs 300` on Linux (`everyindex-sync.{service,timer}` with `Nice=10`, `IOSchedulingClass=idle`, and non-overlapping `OnUnitInactiveSec`). Both forward your local HTTP model settings cleanly.

- **Preview first:** `eidx launchd print` and `eidx systemd print` inspect generated units without installing.
- **Linux OCR:** Install `tesseract-ocr`; customize with `--tesseract-bin` and `--tesseract-lang eng+deu` (or save in `config.toml`).

```bash
eidx watch
eidx launchd install --interval-secs 300
eidx systemd print --interval-secs 300
eidx systemd install --interval-secs 300
eidx systemd status
```

## 2. All five loopback HTTP model endpoints & authenticated oMLX

![All five loopback HTTP model URLs and ?auth=omlx live in one mode 0600 config.toml, verified offline by eidx doctor.](../annotated/20-local-http-models.png)

Every local model slot accepts a loopback HTTP(S) endpoint (`127.0.0.1`, `localhost`, or `[::1]`) via CLI flags, `EIDX_*` env vars, or `eidx config set`: `--semantic-url`, `--rerank-url`, `--visual-url`, `--speech-url`, and `--triage-url`.

On macOS running local **oMLX**, append `?auth=omlx` to a `127.0.0.1` embeddings or chat completions URL. Everyindex strips the query parameter before sending, reads the bearer token at request time from `~/.omlx/settings.json` (matching host and port), and never writes keys into `config.toml` or CLI args.

- **Embeddings:** `--semantic-url` and `--visual-url` expect 1,024-dimensional embeddings on `/v1/embeddings`.
- **Rerank & Speech:** `--rerank-url` supports `/v1/rerank` (`documents`) and TEI `/rerank` (`texts`); `--speech-url` caps WAV uploads at 64 MiB.
- **Verify:** Run `eidx doctor` to confirm every configured loopback endpoint and local OCR binary.

```bash
eidx config set semantic_url http://127.0.0.1:8080/v1/embeddings
eidx config set semantic_model Qwen/Qwen3-Embedding-0.6B
eidx config set rerank_url http://127.0.0.1:8081/v1/rerank
eidx config set visual_url http://127.0.0.1:8082/v1/embeddings
eidx config set speech_url http://127.0.0.1:8083/v1/audio/transcriptions
eidx config set triage_url 'http://127.0.0.1:8000/v1/chat/completions?auth=omlx'
eidx doctor
```

## Loopback HTTP endpoints & Linux defaults

| Config key / CLI flag | Default path & contract | Replaces |
| --- | --- | --- |
| `semantic_url` / `--semantic-url` | `/v1/embeddings` (1,024-dim dense text) | Local Ollama embeddings |
| `rerank_url` / `--rerank-url` | `/v1/rerank` (`documents`) or TEI `/rerank` (`texts`) | Apple Silicon MLX reranker |
| `visual_url` / `--visual-url` | `/v1/embeddings` (1,024-dim text + image) | Apple Silicon Clipstral MLX helper |
| `speech_url` / `--speech-url` | `/v1/audio/transcriptions` or `whisper-server` `/inference` | Local `whisper-cli` subprocess |
| `triage_url` / `--triage-url` | `/v1/chat/completions` (JSON mode) or `/v1/systemone` | Local Ollama Clef model |
| `?auth=omlx` (opt-in query param) | Reads bearer key from `~/.omlx/settings.json` on `127.0.0.1` | Zero secrets stored in `config.toml` |
