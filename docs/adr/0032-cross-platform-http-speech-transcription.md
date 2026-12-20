# ADR 0032 — Cross-platform local HTTP speech-to-text (`--speech-url`)

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Allow the Owner to select a local loopback HTTP speech-to-text Interpreter (`--speech-url` / `EIDX_SPEECH_URL`, optional `--speech-model` / `EIDX_SPEECH_MODEL`) on any platform (Linux, Intel Mac, Apple Silicon). Everyindex reuses the existing `local_http::Endpoint`, `ureq`, `serde_json`, `getrandom`, and `ffmpeg` 16 kHz mono WAV extraction with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

```sh
export EIDX_SPEECH_URL=http://127.0.0.1:8083
export EIDX_SPEECH_MODEL=whisper-1
eidx doctor
eidx sync
eidx search "quarterly forecast"
```

1. **Precedence and config propagation.**
   - `--speech-url` / `EIDX_SPEECH_URL` takes precedence over `--speech-cmd` / `EIDX_SPEECH_CMD`, then `--whisper-model` / `EIDX_WHISPER_MODEL` (`whisper-cli`).
   - Setting `--speech-url` marks the `whisper_cli` `doctor` check as unused (`ok`) so Linux and macOS hosts using a persistent server do not get missing-CLI warnings.
   - Generated `launchd` and `systemd` background Sync configurations forward `--speech-url` (and `--speech-model` when set) and omit `--speech-cmd`, `--whisper-model`, and `--whisper-bin` when `--speech-url` is active.

2. **Privacy boundary and transport hardening.**
   - `--speech-url` is validated through `local_model_url`: HTTP(S) only, loopback-pinned (`127.0.0.1`, `[::1]`, or `localhost`) without DNS, proxies or redirects disabled, credentials, fragments, and control characters rejected. `--speech-model` rejects control characters.
   - Validated before opening the Catalog on every command except `eidx doctor`, which reports bad or unreachable configurations in redacted checks without echoing URLs, model IDs, or response bodies.
   - Reads WAV input once via an `O_NONBLOCK` regular-file descriptor check with a hard 64 MiB cap (`MAX_SPEECH_AUDIO_BYTES`, roughly 34 minutes of 16 kHz mono 16-bit PCM WAV), never transmitting real host paths or original filenames (always sending `filename="audio.wav"`).
   - `eidx doctor` sends a synthetic 1,000 ms silent 16 kHz mono PCM WAV (32 KiB) in memory with a 2-second deadline and verifies a valid OpenAI/Whisper JSON response without creating temp files or opening any Catalog. Using 1,000 ms satisfies `whisper.cpp` `whisper-server`'s 1-second minimum input length as well as VAD-enabled OpenAI-compatible servers.

3. **OpenAI-compatible `multipart/form-data` wire contract (`/v1/audio/transcriptions`).**
   - A bare origin or root path selects `/v1/audio/transcriptions`; non-root paths are used verbatim (supporting servers such as `whisper.cpp` `whisper-server` at `/inference`, `faster-whisper-server`, `speaches`, and `mlx-audio`).
   - Sends `multipart/form-data` with a random per-request hex boundary containing `file` (`filename="audio.wav"`, `Content-Type: audio/wav`), `response_format=verbose_json`, and optional `model` (omitted when `--speech-model` is unset).
   - Bounds transcription timeouts to `SPEECH_TIMEOUT` (600 s) and HTTP response bodies to 8 MiB.
   - Accepts OpenAI `verbose_json` `{"segments": [{"start": 0.0, "end": 4.2, "text": "..."}]}` (fractional seconds converted to milliseconds, rejecting negative, non-finite, or out-of-range timestamps), millisecond `{"spans": [...]}` / `{"segments": [{"start_ms": ..., "end_ms": ...}]}`, `whisper.cpp` `{"transcription": [{"offsets": {"from": ..., "to": ...}, "text": "..."}]}`, bare arrays, and simple `{"text": "..."}` JSON responses (mapped to a single `[0, 0]` span when non-empty, including when `segments`/`spans`/`transcription` is empty alongside a non-empty `text`). Invalid responses fail per-Item without retrying under alternate formats.

4. **Interpreter versioning & backfill.**
   - `HttpSpeechInterpreter` uses identity `name = "http_speech"` and `version = "v1:<model>"` (or `"v1:default"` when `--speech-model` is omitted), distinct from `"whisper_cli"` and `"local_speech_cmd"`. Changing `--speech-model` or switching backends triggers automatic speech backfill on the next `eidx sync`.

## Considered Options

- **Send raw host paths over JSON:** Rejected. Leaks host paths, fails across containers/namespaces, and diverges from the universal OpenAI `/v1/audio/transcriptions` multipart convention.
- **Add a third-party HTTP multipart crate:** Rejected. Formatting a 3-field `multipart/form-data` body with a random boundary via `getrandom` is ~30 lines of audited Rust with zero new dependencies.

## Consequences

- Completes the cross-platform loopback HTTP model suite across all four ML stages: text embeddings (`--semantic-url`), text reranking (`--rerank-url`), visual search (`--visual-url`), and speech-to-text (`--speech-url`).
- Audio and video transcription on Linux and macOS can reuse a warm on-host Whisper server instead of reloading multi-GB weights per file.
