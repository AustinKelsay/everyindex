# ADR 0035 — Local Private Configuration File (`eidx config`)

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Add a single, optional, owner-only local configuration file (`config.toml`) and an `eidx config` management subcommand in pure Rust (`src/config.rs`), with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

1. **File location and opt-out.**
   - Default path: `$XDG_CONFIG_HOME/everyindex/config.toml` when `XDG_CONFIG_HOME` is set, non-empty, and absolute; otherwise `$HOME/.config/everyindex/config.toml`.
   - Override path: `--config <PATH>` or `EIDX_CONFIG=<PATH>`. An explicit path must exist when loaded by ordinary commands; the default path is optional and silently ignored when absent.
   - Bypass: `--no-config` or `EIDX_NO_CONFIG=1` disables reading the configuration file completely (used by isolated tests and scripts). `--no-config` conflicts with `--config`.

2. **Strict precedence (`CLI > env > config.toml > built-in default`).**
   - `eidx` inspects clap's `ArgMatches::value_source` for every configurable option so any explicit CLI flag (`ValueSource::CommandLine`) or environment variable (`ValueSource::EnvVariable`) always wins over `config.toml`, even when resetting a value back to the built-in default or disabling an option (`--no-semantic`, `--no-rerank`, `--no-visual`, `EIDX_SEMANTIC=0`, `EIDX_RERANK=0`, `EIDX_VISUAL=0`, `EIDX_QUERY_LOG=0`).
   - Add `--no-visual` (mirroring `--no-semantic` and `--no-rerank`) so Owners and integrations (such as Raycast when visual search is off or during Peek) can disable visual embeddings for a single invocation even when `visual = true` or `visual_url` is set in `config.toml`.

3. **Zero-dependency strict TOML subset and safety boundary.**
   - `src/config.rs` parses and serializes a strict flat TOML 1.0 subset (`key = "string"` / `'literal'` / `true` / `false`, `#` comments, blank lines) with zero external crates and zero `unsafe`.
   - Unknown keys, duplicate keys, section headers, raw control characters, and invalid types fail closed with line-numbered errors.
   - Reads are bounded (`MAX_CONFIG_BYTES = 64 KiB`) and on Unix open with `O_RDONLY | O_NOFOLLOW | O_NONBLOCK`, verifying a regular file via `fstat` and rejecting group- or world-writable permissions (`mode & 0o022 != 0`), symlinks, FIFOs, devices, and directories.
   - Writes (`eidx config set` / `unset`) acquire an adjacent `O_NOFOLLOW | O_NONBLOCK` regular-file lock, re-check target symlinks under the lock, enforce the 64 KiB cap before persisting, write atomically via a sibling temp file with mode `0600` (creating missing parent directories atomically with `DirBuilder::mode(0o700)`), call `sync_all`, and persist in place.
   - Allowed keys cover all 5 loopback HTTP model stages (`semantic_url`, `semantic_model`, `rerank_url`, `rerank_model`, `visual_url`, `visual_model`, `speech_url`, `speech_model`, `triage_url`, `triage_model`) plus common local defaults (`catalog`, `visual`, `semantic`, `rerank`, `query_log`, `ollama_url`, `clef_model`, `whisper_model`, `whisper_bin`, `tesseract_bin`, `tesseract_lang`, `rclone_bin`, `clipstral_model`, `clipstral_preset`, `clipstral_helper`, `rerank_helper`).
   - Every URL key (`ollama_url` and all five `*_url` keys) is validated with `local_model_url` (loopback only, no credentials/fragments) both on `eidx config set` and on load. Model names, `clipstral_preset`, `tesseract_lang`, and single-component binary names reject leading `-`, path traversal, and control characters.
   - Shell-command execution hooks (`clipstral_cmd`, `speech_cmd`, `EIDX_RERANK_CMD`) and peer credentials (`EIDX_PEER_TOKEN`) are intentionally excluded from `config.toml` so passive config loading cannot trigger arbitrary command execution or store secrets alongside plain preferences.
   - Path keys (including `clipstral_model`) expand a leading `~/` against `HOME` when applied to `Cli`, while preserving the stored string in `config.toml`.

4. **CLI, background Sync, MCP, Raycast, and `doctor` integration.**
   - `eidx config` runs without opening a Catalog and supports `path`, `keys`, `show`, `get <KEY>`, `set <KEY> <VALUE>`, and `unset <KEY>` (all supporting `--json`).
   - `eidx doctor` never aborts on an invalid config file; it reports a redacted `config_file` check (`not present`, `disabled`, `loaded N setting(s)`, or `invalid config file`) without exposing paths, URLs, or model names.
   - `launchd`, `systemd`, `peer service`, and `mcp setup` snapshot-pin the resolved model flags (so background jobs and GUI MCP clients stay in the exact embedding space even when shell env vars like `XDG_CONFIG_HOME` are absent), emit explicit overrides (`--query-log=false`, `--semantic`, `--rerank`) so `config.toml` cannot silently re-flip them, and forward an explicit `--config <abs_path>` or CLI `--no-config` when specified.
   - Raycast (`extensions/raycast/src/client.ts`) inherits configured `semantic_url` / `rerank_url` / `visual_url` when those preferences are enabled, and suppresses them cleanly via `EIDX_SEMANTIC=0`, `EIDX_RERANK=0`, `EIDX_QUERY_LOG=0`, and `--no-visual` when disabled or during Peek.

## Considered Options

- **Add the `toml` crate to `Cargo.toml`:** Rejected. A flat typed key-value TOML 1.0 subset is ~200 lines of safe Rust with zero transitive dependencies, exact control over error redaction, and strict unknown/duplicate-key rejection.
- **Use JSON (`config.json`):** Rejected. JSON lacks comments and is noisier to hand-edit; flat TOML is readable, supports `#` comments, and matches XDG / Rust CLI conventions while `eidx config show --json` provides machine-readable output.
- **Store settings inside the SQLite Catalog:** Rejected. `catalog` path itself is configurable, multiple Catalogs can share one local model server setup, and commands like `doctor`, `helper`, `setup`, and `config` must run without opening or creating a Catalog.

## Consequences

- Owners configure their local model servers and tool paths once (`eidx config set ...`) and every `eidx` command, background Sync job, MCP server, and Raycast search picks them up automatically.
- Existing CLI flags, environment variables, Catalog schema v8, Tailnet peer protocol, and isolated test harnesses remain completely unchanged.
