# Production handoff

## Brief
- **Audience & desired response:** Engineers and local-first Mac/Linux owners evaluating Everyindex (`eidx v0.9.0`). After watching ~66 seconds, the viewer sees concrete real CLI and MCP proof that Everyindex indexes files in place with zero mutations, locates exact video slides and keyframes in milliseconds, exposes strictly bounded read-only MCP tools, and connects Executor apps and Directory overlays offline.
- **Visible proof:** Live captured outputs from `eidx 0.9.0` running on isolated synthetic fixtures (`evals/corpus/`, offline synthetic Executor shim, isolated `financials.sqlite`, and `config.toml`), captured in `assets/evidence.json` and `assets/keyframe.jpg`. Zero mocked wrappers, zero fake clipart, zero neon-lime slideshows.
- **Audio direction:** Instrumental only (zero text-to-speech voiceover). Minimalist felt piano and velvety breathing ambient pad synced to the 6 chapter boundaries, mastered to `-16.0 LUFS` (`LRA <= 5.0 LU`, `TP <= -1.5 dBTP`, pure silence on final 80 ms `< -100 dBFS`). Concise on-screen captions paced at `<= 185 WPM` so the film communicates cleanly with sound on or muted.
- **Tone & visual references:** Calm, high-contrast editorial technical palette (Obsidian `#0b0f11`, elevated slate `#12181b`, muted sage `#7ec296`, cool slate `#84b4d4`, crisp `#edf3f0` ink). System SF Pro / SF Mono typography loaded locally offline.
- **Deliverables:**
  - Web hero / portal video: `out/everyindex-explainer.mp4` (`1920x1080`, `30/1` CFR, H.264 High, BT.709 `1/1/1`, `+faststart`, AAC 48 kHz 192 kbps stereo instrumental soundtrack mastered to `-16.0 LUFS`, embedded `FFMETADATA1` chapters, readable bottom captions). Gitignored due to size; reproducible locally in one command.
  - Tracked stills & metadata: `out/poster.png`, `out/contact-sheet.png`, `out/chapters.json`, `cut.json`, `timeline.json`.
  - Safe areas: top chrome `0..76px`, active editorial stage `96..948px` (enforced programmatically at render time), dedicated bottom caption band `960..1052px`.

## Sources
Relative path | Origin and permission | In/out | Treatment or redaction
--- | --- | --- | ---
`assets/evidence.json` | Real `eidx 0.9.0` CLI + JSON-RPC MCP capture on synthetic `evals/corpus/` & synthetic offline Executor/Directory fixtures (`../src/capture.mjs`) | Full | Scrubbed to `~/...` display paths; 0 real home paths, 0 private catalogs, 0 credentials, SHA-1 verified 0 file mutations
`assets/keyframe.jpg` | Real `512x320` JPEG extracted by `eidx --json peek ~/Movies/Recordings/product_demo_clip.mp4#0-15000 --keyframe` at `7500ms` | Still | Unmodified synthetic corpus frame
`timeline.json` | Original chapter schedule and on-screen caption splits authored for this project | 6 beats | Paced strictly `<= 185 WPM` for calm reading without voiceover
`scripts/build_audio.mjs` | Original deterministic Node felt-piano & ambient pad synthesizer (zero TTS voice) | `[0, 66.0s)` | Mastered via FFmpeg two-pass `loudnorm` to `-16.0 LUFS`, `LRA <= 5.0 LU`, `TP <= -1.5 dBTP`, silent final 80 ms

## Board
Shot | Frames `[in, out)` | Subject and change | Sound and captions | Cut motivation
--- | --- | --- | --- | ---
1. `opening-proof` | `[0, 315)` (`0.00s..10.50s`) | Obsidian headline + live `eidx status` output (`4 Sources, 25 Items, 0 copied, 0 modified, 4.3 MB`) revealing in place | Dm9 felt piano & pad entry; 2 bottom caption chunks | Establish read-only in-place guarantee before diving into query proof
2. `video-search` | `[315, 645)` (`10.50s..21.50s`) | Real `eidx search "ledger 7742" --kind video` typing + `#0-15000` match highlight + 36s multi-frame OCR segment ruler | Bbmaj7 chapter bloom; 2 bottom caption chunks | Move from index proof to one concrete real search query
3. `bounded-peek` | `[645, 990)` (`21.50s..33.00s`) | Split view: real `eidx peek --keyframe` stdout (left) + real `512x320` `keyframe.jpg` and metadata rows (right) | Fmaj9 chapter bloom; 2 bottom caption chunks | Show Stage 2 bounded inspection and why 12s slide appears in `#0-15000`
4. `mcp-agents` | `[990, 1320)` (`33.00s..44.00s`) | Real `eidx mcp serve` JSON-RPC `tools/list` & `tools/call` (left) + 3-tool safety contract card (right) | Csus2 chapter bloom; 2 bottom caption chunks | Bridge CLI workflow directly into Agent MCP safety guarantees
5. `executor-directory` | `[1320, 1680)` (`44.00s..56.00s`) | Side-by-side real `eidx executor discover` + `executor_ref` peek (left) and offline `eidx directory overlay` (`financials.sqlite`) + `directory suggest` (right) | Gm9 chapter bloom; 2 bottom caption chunks | Expand from local files to connected apps and offline Directory facts
6. `setup-cross-platform` | `[1680, 1980)` (`56.00s..66.00s`) | Real `eidx config show` (5 loopback HTTP URLs + `?auth=omlx`) + `systemd` timer excerpt (left) and calm `eidx setup` closing card (right) | Fmaj7 resolving cadence + gentle fade to silence; 2 bottom caption chunks | Close cleanly on cross-platform readiness and concrete first command

## Rebuild
- **Working directory:** `guides/video/` (relative to repo root).
- **Dependencies & versions:** Node.js `v26.15.1` (Node 22+ global WebSocket), FFmpeg `9.0.2` (`libx264`, `aac`, `ebur128`, `loudnorm`), `ffprobe`, Ardia browser via `CHROME_BIN` (`~/.local/bin/ardia-automation`, disposable profile).
- **Fonts:** System local SF Pro Display, SF Pro Text, SF Mono (no CDN fetches).
- **Commands (from repo root):**
  ```bash
  # 1. Refresh real eidx captures & video evidence (optional if assets/evidence.json is current)
  node guides/src/capture.mjs

  # 2. Render 1080p frames in Ardia, build -16.0 LUFS instrumental soundtrack, encode BT.709 1/1/1 H.264 + AAC + FFMETADATA1 chapters, poster, chapters.json, and contact-sheet.png
  CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/video/render.mjs

  # 3. Technical verification (ffprobe + full decode + loudness)
  ffprobe -v error -show_streams -show_chapters -of json guides/video/out/everyindex-explainer.mp4
  ffmpeg -v error -i guides/video/out/everyindex-explainer.mp4 -f null -
  ffmpeg -v info -i guides/video/out/everyindex-explainer.mp4 -af ebur128=peak=true -f null -
  ```

## Review and resume
- **Pass 1 & 2 visual fixes:** Resolved Scene 1 table header wrapping, Scene 3 heading spacing, explicit BT.709 `1/1/1` color signaling, and automated per-scene bounding-box safety checks.
- **Pass 3 audio revision:** Removed all synthesized TTS voiceover (`say` stems, `build_narration.mjs`, `narration.json`) per owner feedback and replaced with a deterministic minimalist felt-piano & ambient pad instrumental soundtrack (`scripts/build_audio.mjs`) mastered to `-16.0 LUFS` with `<= 185 WPM` on-screen captions.
