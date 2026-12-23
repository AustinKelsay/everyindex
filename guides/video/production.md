# Production handoff

## Brief
- **Audience & desired response:** Engineers and local-first Mac/Linux owners seeing Everyindex (`eidx v0.9.0`) for the first time. In ~66 seconds with zero voiceover, the viewer immediately grasps the human benefit: ask one plain-English question across everything you already own, jump straight to the exact second inside a recording, give AI agents safe bounded context, keep files untouched behind layers, and connect all local/cloud/Tailnet sources offline.
- **Visual craft & atmosphere:** Full-bleed pixel-locked twilight horizon (layered mountain silhouettes, subtle starlight, deep sage-teal mist, frosted smoked glass cards, crisp unboxed typography, zero persistent top/bottom chrome bars or closed-caption boxes) that seamlessly relights via a 54-frame `sunrise` transition into a sunlit morning closing card.
- **Audio direction:** Instrumental only (zero text-to-speech voiceover). Minimalist felt piano, velvety breathing ambient pads, chapter harmonic blooms, and a warm F Lydian sunrise cadence (`scripts/build_audio.mjs`), mastered to `-16.0 LUFS` (`LRA <= 5.0 LU`, `TP <= -1.5 dBTP`, final 80 ms pure silence `< -100 dBFS`).
- **Visible proof:** Real captured outputs and `512x320` extracted `keyframe.jpg` from `eidx 0.9.0` running on isolated synthetic fixtures (`assets/evidence.json`, `assets/keyframe.jpg`).

## Sources
Relative path | Origin and permission | In/out | Treatment or redaction
--- | --- | --- | ---
`assets/evidence.json` | Real `eidx 0.9.0` CLI + MCP capture on synthetic `evals/corpus/` (`../src/capture.mjs`) | Full | Scrubbed to `~/...` display paths; 0 real home paths, 0 private catalogs, SHA-1 verified 0 file mutations
`assets/keyframe.jpg` | Real `512x320` JPEG extracted by `eidx --json peek ~/Movies/Recordings/product_demo_clip.mp4#0-15000 --keyframe` | Still | Unmodified synthetic corpus frame
`timeline.json` | 7-chapter scene schedule, animation frame counts, reading holds, and transition specs | 7 scenes | All on-screen lines concise and comfortably paced (`<= 185 WPM`)
`scripts/build_audio.mjs` | Original deterministic felt-piano & ambient pad synthesizer (zero TTS voice) | Full runtime | Two-pass EBU R128 `loudnorm` to `-16.0 LUFS`, `LRA <= 5.0 LU`, `TP <= -1.5 dBTP`

## Board
Scene | Role & Motion Signature | Transition Out
--- | --- | ---
1. `intro` | Centered frosted hero card over twilight horizon; animated emblem, expanding rule, staggered headline | `breath` (`20f`)
2. `branch-search` | Plain-English memory -> 4 SVG cubic bezier paths draw out to everyday sources -> converge on 1 match (`11 ms`) | `iris` (`20f` from answer card)
3. `optical-proof` | Smooth video timeline playhead scrubs to `0:12` with amber lock beacon -> real `512x320` keyframe lifts into focus | `drift` (`20f` horizontal foreground glide)
4. `agent-exchange` | Clean user-to-agent conversation bubble with compact read-only MCP trace pill & inline real keyframe thumbnail | `breath` (`20f`)
5. `privacy-layers` | Core `Your files` card surrounded by 3 concentric soft sage-mist contour layers expanding outward + dashed barrier stopping outside edits | `handoff` (`18f`)
6. `world-orbit` | Central `Everyindex` hub -> animated elliptical SVG orbit ring draws -> 5 connected source nodes settle onto glowing dots | `sunrise` (`54f` Night-to-Day horizon relight)
7. `outro` | Luminous warm morning horizon + frosted white closing card + `$ eidx setup` CTA pill | `fadeout-day` (`18f`)

## Rebuild
- **Working directory:** `guides/video/` (relative to repo root).
- **Dependencies & versions:** Node.js `v26.15.1`, FFmpeg `9.0.2` (`libx264`, `aac`, `ebur128`, `loudnorm`), `ffprobe`, Ardia via `CHROME_BIN` (`~/.local/bin/ardia-automation`).
- **Commands (from repo root):**
  ```bash
  CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/video/render.mjs
  CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/build.mjs
  ```

## Review and resume
- **Pass 4 cinema overhaul:** Replaced uniform terminal slides and boxed bottom subtitles with 7 distinct visual-grammar signature scenes (`intro`, `branch`, `optical-proof`, `agent-exchange`, `privacy-layers`, `world-orbit`, `outro`), pixel-locked Night & Day horizon backdrops, true locked-backdrop transitions (`breath`, `iris`, `drift`, `handoff`, `sunrise`), and fast animated-entrance + hold assembly.
