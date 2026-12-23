# 01. Getting Started & Configuration

[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **Foundations** · `eidx 0.9.0`

Everyindex builds one lightweight local SQLite Catalog of where your Items live and what is inside them. Source files are indexed in place and are never copied, moved, renamed, or modified.

## 1. Install, preview setup, and inspect config.toml

![eidx setup --dry-run previews all Source kinds with all writes unchecked, while eidx config stores loopback model settings in mode 0600 config.toml.](../annotated/01-setup-and-config.png)

Install prebuilt binaries for Apple Silicon macOS or glibc Linux (`x86_64` / `arm64`) with `install.sh`, or install on macOS via Homebrew (`brew install eidx`).

Run `eidx setup --dry-run` to inspect local readiness without creating a Catalog or modifying files. Save repeatable defaults once in `~/.config/everyindex/config.toml` (mode `0600`) with `eidx config set`. Precedence is strictly **CLI flag > EIDX_* env var > config.toml > built-in default**.

- **Zero surprises:** Every Source, background Sync, peer service, and MCP choice starts unchecked in `eidx setup`.
- **Safe config:** `eidx config` enforces loopback-only URLs and rejects shell hooks or peer tokens.
- **Override:** Pass `--config <PATH>` (`EIDX_CONFIG`) or `--no-config` (`EIDX_NO_CONFIG=1`) for isolated runs.

```bash
curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash
eidx setup --dry-run
eidx setup
eidx config path
eidx config show
```

## 2. Register Sources and verify in-place Sync

![eidx source add registers 4 Sources in place, first sync indexes 25 Items, idle sync skips all 25 in 18 ms with 0 copied and 0 modified.](../annotated/02-sources-and-sync.png)

`eidx source add` registers a folder or app Store as a **Source**. Running `eidx sync` executes local Interpreters incrementally and caches completed stages in `interpreter_runs` so idle Sync passes skip unchanged Items in milliseconds.

In this isolated synthetic capture, SHA-1 + mtime checks before and after Sync confirmed **0 files copied and 0 files modified** across all registered Source folders.

- **First sync:** 25 Items across 4 Sources in 9.2 s.
- **Idle sync:** 25 skipped, updated=0 in 18 ms.
- **In-place proof:** 0 copied, 0 modified. One 4.3 MB SQLite Catalog.

> **Exclude noisy trees:** Everyindex skips `node_modules`, `__pycache__`, `CACHEDIR.TAG` caches (like Cargo `target/`), and `.eidxignore` automatically. Add per-Source globs with `eidx source exclude <NAME> --add "dist/"`.

```bash
eidx source add ~/Desktop/Screens --name screens
eidx source add ~/Documents/Notes --name notes
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

## 3. Check readiness with doctor and status

![eidx doctor verifies the cached unified Qwen3-VL reranker, and eidx status reports 4 Sources and 25 active Items with zero stale entries.](../annotated/03-doctor-and-status.png)

`eidx doctor` verifies local tools (`ffmpeg`, `pdftotext`, OCR, helper scripts), cached models (`rerank_model`), config status, and permissions without touching any Source.

`eidx status` prints read-only Catalog totals and a per-Source breakdown of Items, Segments, Interpretations, Embeddings, Decisions, and last Sync time.

- **Unified reranker:** On Apple Silicon, `Qwen3-VL-Reranker-2B` (1.8 GB) replaces the earlier three-model stack.
- **Offline search:** Search never downloads model weights; run `eidx fetch-rerank-model` up front or let Sync cache it.

```bash
eidx doctor
eidx fetch-rerank-model
eidx status
```

## 4. Remove Sources, compact SQLite, and install completions

![eidx source remove drops Catalog rows while leaving files on disk, eidx compact reclaims 24.0 KB, and eidx completions prints shell completion scripts.](../annotated/04-maintenance.png)

`eidx source remove <NAME>` clears a Source and its Interpretations from the Catalog while leaving every original file on disk untouched.

`eidx compact` runs FTS5 optimize, SQLite VACUUM, and WAL truncate to reclaim disk space, and `eidx completions <shell>` outputs shell completions for zsh, bash, fish, elvish, or PowerShell.

- **Removed safely:** 14 throwaway Items cleared; original scratch files verified intact on disk.
- **Compacted:** Reclaimed 24.0 KB (4.3 MB to 4.3 MB).

```bash
eidx source remove scratch
eidx compact
eidx completions zsh > ~/.zfunc/_eidx
```

## Core lifecycle commands

| Command | Purpose | Writes |
| --- | --- | --- |
| `eidx setup --dry-run` | Preview local readiness and Source kinds | Nothing |
| `eidx config set <KEY> <VAL>` | Save validated defaults (loopback URLs only) | `config.toml` (mode 0600) |
| `eidx source add <PATH> --name <N>` | Register a local folder or app Source in place | Catalog metadata only |
| `eidx sync` | Incremental local indexing across registered Sources | Catalog SQLite only |
| `eidx doctor` / `eidx status` | Inspect dependencies, models, and per-Source totals | Nothing |
| `eidx source remove <N>` / `compact` | Drop a Source from index or reclaim SQLite space | Catalog SQLite only |
