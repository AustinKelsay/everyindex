# Production handoff

## Brief
- **Audience & desired response:** Engineers and local-first Mac/Linux owners seeing Everyindex (`eidx v0.9.0`) for the first time. In ~55 seconds with zero voiceover, the viewer sees real everyday moments: find an illustration by describing it, look up a meeting by name and date, then find a slide in a recording; open the exact matched 15-second video segment with its real keyframe and OCR excerpt; give AI agents bounded read-only MCP context; keep source files untouched behind local layers; and unify folders, Mac apps, Executor connectors, Tailnet peers, and agents.
- **Visual craft & atmosphere:** Full-bleed pixel-locked twilight horizon (layered mountain silhouettes, starlight, deep sage-teal mist, frosted smoked glass surfaces, large mobile-legible typography, >=150px clear bottom safe zone above native HTML5 `<video>` controls, zero closed-caption boxes) transitioning via a 48-frame overlapping `sunrise` relight into a sunlit view of the opening lighthouse. 100% live 30fps frames with continuous living motion throughout (0 static `-loop 1` hold frames).
- **Audio direction:** Instrumental only (zero text-to-speech voiceover). Warm felt piano with subtle hammer texture, low cello harmonic bed, soft muted marimba pulse on active demo scenes, airy transition swells, beat-synced reveal chimes, and a luminous F Lydian sunrise bloom (`scripts/build_audio.mjs`), mastered to `-16.0 LUFS` (`LRA <= 5.0 LU`, `TP <= -1.5 dBTP`, final 80 ms pure silence `< -100 dBFS`).
- **Visible proof:** Real captured `eidx 0.9.0` outputs, real `960x600` Segment 2 (`#15000-30000`, `22500 ms`) teal `AURORA BILLING LEDGER 7742` keyframe (`assets/keyframe.jpg`), and real `ocean_lighthouse_art.png` Clipstral visual match (`assets/lighthouse.png`) from isolated synthetic fixtures (`assets/evidence.json`).

## Sources
Relative path | Origin and permission | In/out | Treatment or redaction
--- | --- | --- | ---
`assets/evidence.json` | Real `eidx 0.9.0` CLI + MCP capture on synthetic `evals/corpus/` (`../src/capture.mjs`) | Full | Scrubbed to `~/...` display paths; 0 real home paths, 0 private catalogs, SHA-1 verified 0 file mutations
`assets/keyframe.jpg` | Real `960x600` JPEG extracted by `eidx --json peek ~/Movies/Recordings/product_demo_clip.mp4#15000-30000 --keyframe --keyframe-max-dim 960` @ `22500 ms` | Still | Unmodified synthetic corpus Segment 2 ledger slide
`assets/lighthouse.png` | Synthetic corpus artwork `evals/corpus/photos/ocean_lighthouse_art.png` matched #1 by local Clipstral visual search | Still | Unmodified synthetic corpus photo
`timeline.json` | 7-chapter live 30fps scene schedule (`solidSec: 0`) and overlapping transition specs | 7 scenes | All on-screen text mobile-legible and clear of the bottom 150px control safe zone
`scripts/build_audio.mjs` | Original deterministic musical instrumental synthesizer (zero TTS voice) | Full runtime | Two-pass EBU R128 `loudnorm` to `-16.0 LUFS`, `LRA <= 5.0 LU`, `TP <= -1.5 dBTP`

The lighthouse in `coast.mjs` is an original illustration inspired by the synthetic search result. The file returned in the next shot is shown unmodified. The search cards and agent conversation illustrate captured results and are not recordings of a graphical interface.

## Board
Scene | Role & Motion Signature | Transition Out
--- | --- | ---
1. `intro` | A rotating beam lights the coast as the viewer asks where they saved a lighthouse picture | `breath` (`18f`, live overlap)
2. `everyday-search` | Illustrated CLI results show the matching lighthouse artwork, the time and place of the cabin meeting, and the recording containing “ledger 7742” | `iris` (`18f` from Segment 2 result card, live overlap)
3. `optical-proof` | Smooth timeline playhead glides into Segment 2 (`0:15-0:30`) and locks at `0:22.5` with pulsing amber beacon -> full `960x600` teal `AURORA BILLING LEDGER 7742` keyframe lifts with gentle push-in | `drift` (`18f` horizontal glide, live overlap)
4. `agent-exchange` | Illustrated exchange based on captured MCP results. The reply gives the timestamp first and carries the same frame forward | `breath` (`18f`, live overlap)
5. `privacy-layers` | Core `Your files` card surrounded by 3 breathing concentric shields (including optional separate catalog for financials), animated blocked-write pulse stopping at barrier, and honest ADR-0006 agent sharing boundary | `handoff` (`18f`, live overlap)
6. `connected-world` | Central `Everyindex` hub -> animated elliptical orbit ring -> dual glowing light orbs circling continuously and illuminating all 5 connected source nodes | `sunrise` (`48f` Night-to-Day horizon relight, live overlap)
7. `outro` | The same coast at dawn, with a blinking cursor beside `eidx setup` | `fadeout-day` (`18f`)

## Rebuild
- **Working directory:** `guides/video/` (relative to repo root).
- **Dependencies & versions:** Node.js `v26.15.1`, FFmpeg `9.0.2` (`libx264`, `aac`, `ebur128`, `loudnorm`), `ffprobe`, Ardia via `CHROME_BIN` (`~/.local/bin/ardia-automation`).
- **Commands (from repo root):**
  ```bash
  CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/video/render.mjs
  CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/build.mjs
  ```

## Picture-only revision

The latest edit uses the existing 55.4-second master. When the previous timed plan and WAV are present in `work/`, use `node guides/video/render.mjs --reuse-mix` to preserve it. The renderer checks the scene timing first. Each capture worker gets its own disposable Ardia profile because background tabs pause animation frames.

The guide reads the 4×2 sheet from left to right. The second search still is a bonus frame. Keep the chapter mapping in `../src/guides-data.mjs` aligned with the sheet when changing its order.

## Review and resume
- **Pass 5 Council polish:** Replaced Segment 1 (`7500 ms`) welcome slate with real `960x600` Segment 2 (`22500 ms`) teal `AURORA BILLING LEDGER 7742` keyframe, eliminated all blank-sky transitions via frame-by-frame live incoming overlap + anti-blank SHA-256 assertions, eliminated all static `-loop 1` frozen holds in favor of 100% live 30fps continuous motion, added the `ocean_lighthouse_art.png` search result, enforced >=150px bottom safe zone for desktop/mobile controls, fixed ADR-0006 privacy phrasing, and enriched the zero-TTS musical score.

### Lighthouse edit

Reviewed the title shots, all three searches, slide preview, illustrated agent reply, privacy diagram, connected sources, and six transition boundaries in the encoded export. The master is 1,662 frames at 30 fps (55.4 seconds). The seven embedded chapter ranges agree with the guide. Full decode passed and the existing mix measured −16.0 LUFS. The poster and chapter stills are tracked, while the MP4 remains a local export until release.
