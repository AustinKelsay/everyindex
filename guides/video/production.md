# Production handoff

## Brief
- **Audience & desired response:** Engineers and local-first Mac/Linux owners evaluating Everyindex (`eidx v0.9.0`). After watching ~71 seconds, the viewer sees concrete real CLI and MCP proof that Everyindex indexes files in place with zero mutations, locates exact video slides and keyframes in milliseconds, exposes strictly bounded read-only MCP tools, and connects Executor apps and Directory overlays offline.
- **Visible proof:** Live captured outputs from `eidx 0.9.0` running on isolated synthetic fixtures (`evals/corpus/`, offline synthetic Executor shim, isolated `financials.sqlite`, and `config.toml`), captured in `assets/evidence.json` and `assets/keyframe.jpg`. Zero mocked wrappers, zero fake clipart, zero neon-lime slideshows.
- **Tone & visual references:** Calm, high-contrast editorial technical palette (Obsidian `#0b0f11`, elevated slate `#12181b`, muted sage `#7ec296`, cool slate `#84b4d4`, crisp `#edf3f0` ink). System SF Pro / SF Mono typography loaded locally offline.
- **Deliverables:**
  - Web hero / portal video: `out/everyindex-explainer.mp4` (`1920x1080`, `30/1` CFR, H.264 High, BT.709 `1/1/1`, `+faststart`, AAC 48 kHz 192 kbps stereo mastered to `-16.0 LUFS`, `LRA <= 5 LU`, `TP <= -1.5 dBTP`, embedded `FFMETADATA1` chapters, burned-in readable bottom captions). Gitignored due to size; reproducible locally in one command.
  - Tracked stills & metadata: `out/poster.png`, `out/contact-sheet.png`, `out/chapters.json`, `cut.json`, `narration.json`.
  - Safe areas: top chrome `0..76px`, active editorial stage `96..948px` (enforced programmatically at render time), dedicated bottom caption band `960..1052px`.

## Sources
Relative path | Origin and permission | In/out | Treatment or redaction
--- | --- | --- | ---
`assets/evidence.json` | Real `eidx 0.9.0` CLI + JSON-RPC MCP capture on synthetic `evals/corpus/` & synthetic offline Executor/Directory fixtures (`../src/capture.mjs`) | Full | Scrubbed to `~/...` display paths; 0 real home paths, 0 private catalogs, 0 credentials, SHA-1 verified 0 file mutations
`assets/keyframe.jpg` | Real `512x320` JPEG extracted by `eidx --json peek ~/Movies/Recordings/product_demo_clip.mp4#0-15000 --keyframe` at `7500ms` | Still | Unmodified synthetic corpus frame
`narration.json` | Original spoken narration script & caption splits authored for this project | 6 beats | Local macOS `say -v Daniel -r 200` converted to 48 kHz stereo WAV stems under `assets/narration/`; swappable with mic/Kokoro WAVs via `--use-existing-stems`
`work/ambient-bed.wav` | Procedurally synthesized low-passed warm A2/E3/B3 pad via FFmpeg `aevalsrc` | `[0, 71.2333s)` | Sidechain-ducked beneath narration (~20 dB under speech) and mastered to `-16.0 LUFS`

## Board
Shot | Frames `[in, out)` | Subject and change | Voice, sound and captions | Cut motivation
--- | --- | --- | --- | ---
1. `opening-proof` | `[0, 349)` (`0.00s..11.63s`) | Obsidian headline + live `eidx status` output (`4 Sources, 25 Items, 0 copied, 0 modified, 4.3 MB`) revealing in place | Beat 1 narration + ducked pad; 2 bottom caption chunks | Establish read-only in-place guarantee before diving into query proof
2. `video-search` | `[349, 714)` (`11.63s..23.80s`) | Real `eidx search "ledger 7742" --kind video` typing + `#0-15000` match highlight + 36s multi-frame OCR segment ruler | Beat 2 narration + ducked pad; 2 bottom caption chunks | Move from index proof to one concrete real search query
3. `bounded-peek` | `[714, 1150)` (`23.80s..38.33s`) | Split view: real `eidx peek --keyframe` stdout (left) + real `512x320` `keyframe.jpg` and metadata rows (right) | Beat 3 narration + ducked pad; 2 bottom caption chunks | Show Stage 2 bounded inspection and why 12s slide appears in `#0-15000`
4. `mcp-agents` | `[1150, 1492)` (`38.33s..49.73s`) | Real `eidx mcp serve` JSON-RPC `tools/list` & `tools/call` (left) + 3-tool safety contract card (right) | Beat 4 narration + ducked pad; 2 bottom caption chunks | Bridge CLI workflow directly into Agent MCP safety guarantees
5. `executor-directory` | `[1492, 1859)` (`49.73s..61.97s`) | Side-by-side real `eidx executor discover` + `executor_ref` peek (left) and offline `eidx directory overlay` (`financials.sqlite`) + `directory suggest` (right) | Beat 5 narration + ducked pad; 2 bottom caption chunks | Expand from local files to connected apps and offline Directory facts
6. `setup-cross-platform` | `[1859, 2137)` (`61.97s..71.23s`) | Real `eidx config show` (5 loopback HTTP URLs + `?auth=omlx`) + `systemd` timer excerpt (left) and calm `eidx setup` closing card (right) | Beat 6 narration + gentle bed fade-out; 2 bottom caption chunks | Close cleanly on cross-platform readiness and concrete first command

## Rebuild
- **Working directory:** `guides/video/` (relative to repo root).
- **Dependencies & versions:** Node.js `v26.15.1` (Node 22+ global WebSocket), FFmpeg `9.0.2` (`libx264`, `aac`, `ebur128`, `loudnorm`), `ffprobe`, macOS `say` (voice `Daniel`), Ardia browser via `CHROME_BIN` (`~/.local/bin/ardia-automation`, disposable profile).
- **Fonts:** System local SF Pro Display, SF Pro Text, SF Mono (no CDN fetches).
- **Commands (from repo root):**
  ```bash
  # 1. Refresh real eidx captures & video evidence (optional if assets/evidence.json is current)
  node guides/src/capture.mjs

  # 2. Generate spoken narration stems + -16.0 LUFS master mix (or add --use-existing-stems after dropping custom WAVs into guides/video/assets/narration/)
  node guides/video/scripts/build_narration.mjs

  # 3. Render 1080p frames in Ardia, encode BT.709 1/1/1 H.264 + AAC + FFMETADATA1 chapters, poster, chapters.json, and contact-sheet.png
  CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/video/render.mjs --use-existing-stems

  # 4. Technical verification (ffprobe + full decode + loudness)
  ffprobe -v error -show_streams -show_chapters -of json guides/video/out/everyindex-explainer.mp4
  ffmpeg -v error -i guides/video/out/everyindex-explainer.mp4 -f null -
  ffmpeg -v info -i guides/video/out/everyindex-explainer.mp4 -af ebur128=peak=true -f null -
  ```

## Review and resume
- **Pass 1 perceptual review findings (fixed at source in Pass 2):**
  - `frame-348` (Scene 1): `eidx status` table header wrapped `DECISIONS LAST SYNC` onto a second line; tightened `status-term` to `13.5px` + `white-space: pre` and widened terminal column to `1.24fr`.
  - `frame-1149` (Scene 3): `.peek-grid` height pushed scene heading into the top chrome bar; tightened Scene 3 vertical spacing (`kf-frame` max-width `520px`, `peek-term` `14.8px`) and added a hard automated bounding-box assertion in `render.mjs` verifying `minTop >= chrome.bottom + 8 && maxBottom <= captionBand.top - 6` on every scene.
  - `frame-1491` (Scene 4): tighter vertical padding added generous breathing room below top chrome.
  - Color signaling: added `setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv` and `-x264-params colorprim=bt709:transfer=bt709:colormatrix=bt709` so `ffprobe` explicitly signals BT.709 `1/1/1` on `color_space`, `color_primaries`, and `color_transfer`.
- **Voice swap resume step:** To swap in a human mic recording or Kokoro take, place 6 WAV files (`01-opening-proof.wav` .. `06-setup-cross-platform.wav`) in `guides/video/assets/narration/` and run `node guides/video/render.mjs --use-existing-stems`.
