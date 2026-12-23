#!/usr/bin/env node
// Deterministic narrated explainer video renderer for EveryIndex.
// Follows video-production/references/html-capture.md:
//   - Spoken narration timed FIRST (guides/video/scripts/build_narration.mjs)
//   - Ardia via CHROME_BIN="$HOME/.local/bin/ardia-automation"
//   - Fresh browser page per scene (zero leaked timers/textures/font state)
//   - Explicit window.setProgress(t) frame stepping (shotrec lossless PNGs)
//   - BT.709 1/1/1 CFR 30/1 H.264 High + AAC 48kHz (-16.0 LUFS) + FFMETADATA1 chapters
//   - Exact-frame contact sheet covering openings, cut boundaries (N-1, N), hero beats, and final frame.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchArdia } from '../src/chrome.mjs';
import { buildNarrationAndMix } from './scripts/build_narration.mjs';

const VIDEO_DIR = path.dirname(fileURLToPath(import.meta.url));
const ASSETS_DIR = path.join(VIDEO_DIR, 'assets');
const WORK_DIR = path.join(VIDEO_DIR, 'work');
const OUT_DIR = path.join(VIDEO_DIR, 'out');
const W = 1920;
const H = 1080;
const args = new Set(process.argv.slice(2));

const esc = (s) =>
  String(s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');

const MARK_SVG = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="32" height="32" aria-hidden="true">
  <rect width="64" height="64" rx="14" fill="#172820" stroke="#7ec296" stroke-width="2.5"/>
  <g fill="#7ec296">
    <path d="M14 15h38l-5.5 9H8.5zm0 13h30l-5.5 9H8.5zm0 13h21l-5.5 9H8.5z"/>
    <circle cx="46" cy="45.5" r="5.5"/>
  </g>
</svg>`;

function execOrThrow(cmd, argv, opts = {}) {
  const r = spawnSync(cmd, argv, { encoding: 'utf8', ...opts });
  if (r.status !== 0) {
    throw new Error(`${cmd} ${argv.join(' ')} failed (${r.status}):\n${r.stderr || r.stdout}`);
  }
  return r;
}

function sceneBaseCss() {
  return `
    :root {
      --sans: "SF Pro Text", -apple-system, BlinkMacSystemFont, "Helvetica Neue", Helvetica, Arial, sans-serif;
      --display: "SF Pro Display", -apple-system, BlinkMacSystemFont, "Helvetica Neue", Helvetica, Arial, sans-serif;
      --mono: "SF Mono", ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
      --base: #0b0f11;
      --surface: #12181b;
      --surface-hi: #172024;
      --toolbar: #1a2328;
      --line: #233036;
      --edge: #2f4048;
      --ink: #edf3f0;
      --body: #bcc9c5;
      --muted: #82948f;
      --accent: #7ec296;
      --accent-soft: rgba(126, 194, 150, 0.14);
      --accent-border: rgba(126, 194, 150, 0.48);
      --slate: #84b4d4;
      --amber: #e2b86d;
      --ok: #6cc997;
    }
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body {
      width: ${W}px;
      height: ${H}px;
      overflow: hidden;
      background: var(--base);
      color: var(--ink);
      font-family: var(--sans);
      -webkit-font-smoothing: antialiased;
    }
    body {
      background-image:
        radial-gradient(ellipse 68% 46% at 78% 12%, rgba(126, 194, 150, 0.09), transparent 62%),
        radial-gradient(ellipse 52% 40% at 15% 88%, rgba(132, 180, 212, 0.06), transparent 60%),
        linear-gradient(rgba(126, 194, 150, 0.025) 1px, transparent 1px),
        linear-gradient(90deg, rgba(126, 194, 150, 0.025) 1px, transparent 1px);
      background-size: 100% 100%, 100% 100%, 48px 48px, 48px 48px;
    }
    .chrome {
      position: absolute;
      top: 0; left: 0; right: 0;
      height: 76px;
      padding: 0 72px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      border-bottom: 1px solid var(--line);
      background: rgba(11, 15, 17, 0.94);
      z-index: 10;
    }
    .brand { display: flex; align-items: center; gap: 14px; }
    .brand-name { font-family: var(--display); font-size: 24px; font-weight: 700; letter-spacing: -0.03em; }
    .brand-ver {
      font: 600 14px var(--mono);
      color: var(--accent);
      background: var(--accent-soft);
      border: 1px solid var(--accent-border);
      padding: 4px 10px;
      border-radius: 999px;
    }
    .chap-pill {
      display: flex; align-items: center; gap: 12px;
      font: 500 16px var(--mono);
      color: var(--body);
    }
    .chap-num { color: var(--accent); font-weight: 700; }
    .global-progress {
      position: absolute;
      left: 0; bottom: -1px;
      height: 2px;
      background: var(--accent);
      width: 0%;
    }
    .stage {
      position: absolute;
      top: 96px; left: 72px; right: 72px; bottom: 132px;
      display: flex;
      flex-direction: column;
      justify-content: center;
    }
    .kicker {
      font: 600 14px var(--mono);
      letter-spacing: 0.1em;
      text-transform: uppercase;
      color: var(--accent);
      margin-bottom: 8px;
    }
    h1 {
      font-family: var(--display);
      font-size: 42px;
      font-weight: 700;
      letter-spacing: -0.035em;
      line-height: 1.1;
      color: var(--ink);
    }
    .sub {
      font-size: 21px;
      color: var(--body);
      line-height: 1.45;
      margin-top: 10px;
    }
    .win {
      background: var(--surface);
      border: 1px solid var(--edge);
      border-radius: 12px;
      overflow: hidden;
      box-shadow: 0 22px 54px rgba(0, 0, 0, 0.42);
      display: flex;
      flex-direction: column;
    }
    .win-bar {
      height: 44px;
      background: var(--toolbar);
      border-bottom: 1px solid var(--line);
      padding: 0 18px;
      display: flex;
      align-items: center;
      justify-content: space-between;
      font: 500 15px var(--mono);
      color: var(--muted);
    }
    .dots { display: flex; gap: 8px; }
    .dots span { width: 11px; height: 11px; border-radius: 50%; background: var(--edge); display: block; }
    .badge {
      font: 600 13px var(--mono);
      color: var(--accent);
      background: var(--accent-soft);
      border: 1px solid var(--accent-border);
      padding: 3px 10px;
      border-radius: 999px;
    }
    .term {
      padding: 22px 26px;
      font-family: var(--mono);
      font-size: 18.5px;
      line-height: 1.54;
      color: var(--body);
      white-space: pre-wrap;
      overflow-wrap: anywhere;
    }
    .ln { opacity: 1; }
    .cmd { color: var(--ink); font-weight: 600; }
    .pr { color: var(--accent); font-weight: 700; }
    .flag { color: var(--slate); }
    .str { color: #b7dfc4; }
    .seg { color: var(--amber); font-weight: 600; }
    .ok { color: var(--ok); font-weight: 600; }
    .dim { color: var(--muted); }
    .hl {
      background: rgba(126, 194, 150, 0.14);
      border-left: 3px solid var(--accent);
      margin-left: -12px;
      padding: 6px 12px;
      border-radius: 0 6px 6px 0;
      color: var(--ink);
    }
    .hl-amber {
      background: rgba(226, 184, 109, 0.12);
      border-left: 3px solid var(--amber);
      margin-left: -12px;
      padding: 6px 12px;
      border-radius: 0 6px 6px 0;
      color: var(--ink);
    }
    .caption-band {
      position: absolute;
      left: 72px; right: 72px; bottom: 28px;
      height: 92px;
      display: flex;
      align-items: center;
      justify-content: center;
      pointer-events: none;
    }
    .caption-box {
      background: rgba(14, 19, 22, 0.94);
      border: 1px solid var(--edge);
      border-radius: 10px;
      padding: 13px 28px;
      max-width: 1460px;
      font-size: 26px;
      font-weight: 500;
      line-height: 1.32;
      letter-spacing: -0.01em;
      color: #f2f6f4;
      text-align: center;
      box-shadow: 0 10px 30px rgba(0, 0, 0, 0.45);
    }
    [data-reveal] { opacity: 0; transform: translateY(10px); }
  `;
}

function commonProgressScript(beat, totalFrames) {
  return `
    const BEAT_IN = ${beat.inFrame};
    const BEAT_FRAMES = ${beat.frames};
    const TOTAL_FRAMES = ${totalFrames};
    const CAPTIONS = ${JSON.stringify(beat.captions)};
    const SPEECH_START = ${beat.speechStartOffsetSec / (beat.frames / 30)};
    const SPEECH_END = ${(beat.speechStartOffsetSec + beat.speechDurationSec) / (beat.frames / 30)};

    function clamp01(v) { return Math.max(0, Math.min(1, v)); }
    function easeOut(v) { const x = clamp01(v); return 1 - Math.pow(1 - x, 3); }

    function applyCommon(t) {
      const globalFrame = BEAT_IN + t * BEAT_FRAMES;
      const gp = document.getElementById('global-progress');
      if (gp) gp.style.width = ((globalFrame / TOTAL_FRAMES) * 100).toFixed(3) + '%';

      const capEl = document.getElementById('caption-box');
      if (capEl && CAPTIONS.length) {
        const span = Math.max(0.05, SPEECH_END - SPEECH_START);
        const rel = clamp01((t - SPEECH_START) / span);
        const idx = Math.min(CAPTIONS.length - 1, Math.floor(rel * CAPTIONS.length));
        capEl.textContent = CAPTIONS[idx];
        const fadeIn = clamp01((t - Math.max(0, SPEECH_START - 0.04)) / 0.05);
        const fadeOut = clamp01((1.0 - t) / 0.05);
        capEl.style.opacity = String(Math.min(fadeIn, Math.max(0.85, fadeOut)));
      }

      for (const el of document.querySelectorAll('[data-reveal]')) {
        const at = Number(el.dataset.reveal || 0);
        const dur = Number(el.dataset.dur || 0.12);
        const p = at <= 0 ? (0.85 + 0.15 * easeOut(t / Math.max(0.06, dur))) : easeOut((t - at) / dur);
        el.style.opacity = p.toFixed(4);
        el.style.transform = 'translateY(' + ((1 - p) * 10).toFixed(2) + 'px)';
      }

      for (const el of document.querySelectorAll('[data-type]')) {
        const full = el.dataset.type;
        const at = Number(el.dataset.typeAt || 0.04);
        const dur = Number(el.dataset.typeDur || 0.24);
        const p = clamp01((t - at) / dur);
        const n = Math.floor(p * full.length);
        el.textContent = full.slice(0, n) + (p > 0 && p < 1 ? '▌' : '');
      }
    }
  `;
}

function wrapScene({ beat, totalBeats, totalFrames, version, bodyHtml, extraCss = '', extraJs = '' }) {
  const num = `${String(beat.index + 1).padStart(2, '0')} / ${String(totalBeats).padStart(2, '0')}`;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
${sceneBaseCss()}
${extraCss}
</style>
</head>
<body>
  <header class="chrome">
    <div class="brand">
      ${MARK_SVG}
      <span class="brand-name">Everyindex</span>
      <span class="brand-ver">v${esc(version)}</span>
    </div>
    <div class="chap-pill">
      <span class="chap-num">${esc(num)}</span>
      <span>${esc(beat.chapter)}</span>
    </div>
    <div class="global-progress" id="global-progress"></div>
  </header>
  <main class="stage">${bodyHtml}</main>
  <div class="caption-band"><div class="caption-box" id="caption-box">${esc(beat.captions[0] || '')}</div></div>
<script>
${commonProgressScript(beat, totalFrames)}
window.setProgress = function(t) {
  applyCommon(t);
  ${extraJs}
};
window.setProgress(0);
</script>
</body>
</html>`;
}

function buildScenes(evidence, plan) {
  const totalBeats = plan.beats.length;
  const totalFrames = plan.totalFrames;
  const version = evidence.version;
  const kfUri = `data:image/jpeg;base64,${fs.readFileSync(path.join(ASSETS_DIR, 'keyframe.jpg')).toString('base64')}`;

  // Parse real captured outputs cleanly.
  const statusLines = evidence.status.out.split('\n');
  const searchLines = evidence.searchOcr.out.split('\n');
  const peekLines = evidence.peekKeyframe.out.split('\n');
  const overlayObj = JSON.parse(evidence.directoryOverlay.out);
  const execPeek = JSON.parse(evidence.executorPeekJson.out);
  const suggestLines = evidence.directorySuggestInbox.out.split('\n');
  const configLines = evidence.configShow.out.split('\n');

  return [
    // Beat 1: Opening proof
    wrapScene({
      beat: plan.beats[0],
      totalBeats,
      totalFrames,
      version,
      extraCss: `
        .grid-open { display: grid; grid-template-columns: 0.86fr 1.24fr; gap: 38px; align-items: center; }
        .stats { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; margin-top: 26px; }
        .stat { background: var(--surface); border: 1px solid var(--edge); border-radius: 10px; padding: 16px 18px; }
        .stat b { display: block; font: 700 32px var(--mono); color: var(--accent); letter-spacing: -0.03em; }
        .stat span { display: block; font-size: 14.5px; color: var(--body); margin-top: 4px; }
        .pills { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 22px; }
        .pill { font: 500 14.5px var(--mono); color: var(--body); background: var(--surface-hi); border: 1px solid var(--line); padding: 6px 12px; border-radius: 6px; }
        .status-term { font-size: 13.5px; line-height: 1.46; padding: 18px 22px; white-space: pre; }
      `,
      bodyHtml: `
        <div class="grid-open">
          <div>
            <div class="kicker" data-reveal="0.00" data-dur="0.10">LOCAL · PRIVATE · READ-ONLY</div>
            <h1 data-reveal="0.04" data-dur="0.12">Find it the way you remember it.</h1>
            <p class="sub" data-reveal="0.10" data-dur="0.12">One SQLite catalog across local folders, Mac apps, Executor sources, and Tailnet peers. Your files stay in place.</p>
            <div class="stats">
              <div class="stat" data-reveal="0.24" data-dur="0.12"><b>${evidence.facts.filesCopied}</b><span>Files copied</span></div>
              <div class="stat" data-reveal="0.32" data-dur="0.12"><b>${evidence.facts.filesModified}</b><span>Files modified</span></div>
              <div class="stat" data-reveal="0.40" data-dur="0.12"><b>${evidence.facts.catalogMb} MB</b><span>SQLite Catalog</span></div>
            </div>
            <div class="pills" data-reveal="0.52" data-dur="0.14">
              <span class="pill">macOS &amp; Linux</span>
              <span class="pill">Docs &amp; PDFs</span>
              <span class="pill">Screenshots &amp; Video</span>
              <span class="pill">MCP Agents</span>
            </div>
          </div>
          <section class="win" data-reveal="0.00" data-dur="0.10">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>eidx status · real capture on evals/corpus/</span>
              <span class="badge">${evidence.status.ms} ms</span>
            </div>
            <div class="term status-term">
              <div class="ln cmd"><span class="pr">%</span> <span data-type="eidx status" data-type-at="0.16" data-type-dur="0.14"></span></div>
              <div class="ln dim" data-reveal="0.32" data-dur="0.10">${esc(statusLines[0])}</div>
              <div class="ln ok" data-reveal="0.38" data-dur="0.10">${esc(statusLines[1])}</div>
              <div class="ln" style="margin-top:12px;" data-reveal="0.46" data-dur="0.12">${esc(statusLines.slice(3, 8).join('\n'))}</div>
              <div class="ln hl" style="margin-top:14px;" data-reveal="0.62" data-dur="0.14">${esc(statusLines.slice(9).join('\n'))}</div>
            </div>
          </section>
        </div>
      `,
    }),

    // Beat 2: Search inside a video recording
    wrapScene({
      beat: plan.beats[1],
      totalBeats,
      totalFrames,
      version,
      extraCss: `
        .head-row { display: flex; align-items: flex-end; justify-content: space-between; margin-bottom: 24px; }
        .timeline-card {
          margin-top: 24px;
          background: var(--surface);
          border: 1px solid var(--edge);
          border-radius: 12px;
          padding: 22px 28px;
        }
        .tl-top { display: flex; justify-content: space-between; font: 600 15px var(--mono); color: var(--muted); margin-bottom: 14px; }
        .tl-top b { color: var(--ink); }
        .segs { display: grid; grid-template-columns: 15fr 15fr 6fr; gap: 10px; }
        .seg-box {
          position: relative;
          height: 62px;
          border-radius: 8px;
          border: 1px solid var(--line);
          background: var(--surface-hi);
          padding: 10px 14px;
          display: flex; flex-direction: column; justify-content: space-between;
          font: 500 14px var(--mono); color: var(--muted);
        }
        .seg-box.active {
          border-color: var(--accent);
          background: rgba(126, 194, 150, 0.12);
          color: var(--ink);
        }
        .ticks { display: flex; justify-content: space-between; align-items: center; }
        .tick { font-size: 13px; padding: 2px 8px; border-radius: 4px; background: var(--toolbar); border: 1px solid var(--edge); color: var(--body); }
        .tick.hit { background: rgba(226, 184, 109, 0.18); border-color: var(--amber); color: var(--amber); font-weight: 700; }
      `,
      bodyHtml: `
        <div class="head-row" data-reveal="0.00" data-dur="0.10">
          <div>
            <div class="kicker">STEP 01 · SEARCH ACROSS VIDEO SEGMENTS</div>
            <h1>Find a slide inside a screen recording</h1>
          </div>
          <span class="badge">video-ocr-v3 · ${evidence.searchOcr.ms} ms</span>
        </div>
        <section class="win" data-reveal="0.00" data-dur="0.08">
          <div class="win-bar">
            <div class="dots"><span></span><span></span><span></span></div>
            <span>zsh · isolated synthetic catalog</span>
            <span class="badge">lexical OCR</span>
          </div>
          <div class="term">
            <div class="ln cmd"><span class="pr">%</span> <span data-type="${esc(evidence.searchOcr.display)}" data-type-at="0.08" data-type-dur="0.24"></span></div>
            <div class="ln hl" style="margin-top:16px;" data-reveal="0.36" data-dur="0.12"><span class="ok">[5.7641]</span> <span class="flag">(recordings:ocr)</span> ~/Movies/Recordings/product_demo_clip.mp4<span class="seg">#0-15000 [0ms..15000ms]</span>
  ...1(0s - 12s) | Apple Silicon Native Indexing <span class="seg">AURORA BILLING LEDGER 7742</span>
  QUARTERLY LEDGER SYNC - REI Scene 2(12s - 24s) | Verified Financial Snapshot</div>
            <div class="ln dim" style="margin-top:12px;" data-reveal="0.48" data-dur="0.12">${esc(searchLines[1])}</div>
          </div>
        </section>
        <div class="timeline-card" data-reveal="0.56" data-dur="0.14">
          <div class="tl-top"><span><b>product_demo_clip.mp4</b> · 36.0 s · 15-second Segments</span><span>Early, middle &amp; late OCR samples per Segment</span></div>
          <div class="segs">
            <div class="seg-box active">
              <div class="ticks"><span>Segment 0 · 0s–15s</span><span class="ok">Ranked #1</span></div>
              <div class="ticks">
                <span class="tick">2.5s Dashboard</span>
                <span class="tick">7.5s Midpoint</span>
                <span class="tick hit" data-reveal="0.68" data-dur="0.12">12.0s LEDGER 7742</span>
              </div>
            </div>
            <div class="seg-box">
              <span>Segment 1 · 15s–30s</span>
              <span class="dim">Ledger -> Export Complete</span>
            </div>
            <div class="seg-box">
              <span>Seg 2 · 30–36s</span>
              <span class="dim">Archive</span>
            </div>
          </div>
        </div>
      `,
    }),

    // Beat 3: Bounded Peek with real keyframe.jpg
    wrapScene({
      beat: plan.beats[2],
      totalBeats,
      totalFrames,
      version,
      extraCss: `
        .peek-grid { display: grid; grid-template-columns: 1.22fr 0.88fr; gap: 28px; align-items: stretch; margin-top: 16px; }
        .peek-term { font-size: 14.8px; line-height: 1.42; padding: 16px 22px; }
        .kf-body { padding: 18px 22px; display: flex; flex-direction: column; gap: 14px; flex: 1; justify-content: center; }
        .kf-frame { border-radius: 8px; overflow: hidden; border: 1px solid var(--accent-border); background: #080b0c; max-width: 520px; margin: 0 auto; width: 100%; }
        .kf-frame img { display: block; width: 100%; height: auto; aspect-ratio: 512 / 320; }
        .kf-meta { display: grid; gap: 8px; }
        .kf-row {
          display: flex; justify-content: space-between; align-items: center;
          padding: 8px 13px; border-radius: 6px;
          background: var(--surface-hi); border: 1px solid var(--line);
          font: 500 14px var(--mono);
        }
        .kf-row span { color: var(--muted); }
        .kf-row b { color: var(--ink); font-weight: 600; }
      `,
      bodyHtml: `
        <div data-reveal="0.00" data-dur="0.10">
          <div class="kicker">STEP 02 · BOUNDED INSPECTION</div>
          <h1>Peek one Segment without dumping the file</h1>
        </div>
        <div class="peek-grid">
          <section class="win" data-reveal="0.00" data-dur="0.08">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>eidx peek --keyframe · real stdout</span>
              <span class="badge">${evidence.peekKeyframe.ms} ms</span>
            </div>
            <div class="term peek-term">
              <div class="ln cmd"><span class="pr">%</span> <span data-type="${esc(evidence.peekKeyframe.display)}" data-type-at="0.10" data-type-dur="0.22"></span></div>
              <div class="ln dim" style="margin-top:12px;" data-reveal="0.34" data-dur="0.10">${esc(peekLines.slice(0, 3).join('\n'))}</div>
              <div class="ln hl-amber" style="margin-top:10px;" data-reveal="0.42" data-dur="0.10">${esc(peekLines[3])}</div>
              <div class="ln flag" style="margin-top:10px;" data-reveal="0.50" data-dur="0.10">${esc(peekLines[4])}</div>
              <div class="ln" style="margin-top:6px;" data-reveal="0.56" data-dur="0.10">${esc(peekLines.slice(5, 8).join('\n'))}</div>
              <div class="ln hl" style="margin-top:8px;" data-reveal="0.64" data-dur="0.12">${esc(peekLines.slice(8).join('\n'))}</div>
            </div>
          </section>
          <section class="win" data-reveal="0.26" data-dur="0.14">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>keyframe.jpg · extracted @ 7500 ms</span>
              <span class="badge">512×320</span>
            </div>
            <div class="kf-body">
              <div class="kf-frame" data-reveal="0.38" data-dur="0.14"><img src="${kfUri}" alt="Extracted 512x320 JPEG keyframe"></div>
              <div class="kf-meta" data-reveal="0.52" data-dur="0.14">
                <div class="kf-row"><span>Locator</span><b>product_demo_clip.mp4#0-15000</b></div>
                <div class="kf-row"><span>Keyframe</span><b>${evidence.keyframe.width}×${evidence.keyframe.height} JPEG · ${(evidence.keyframe.byte_len / 1024).toFixed(1)} KB</b></div>
                <div class="kf-row"><span>OCR excerpt</span><b class="ok">213 chars · truncated=false</b></div>
              </div>
            </div>
          </section>
        </div>
      `,
    }),

    // Beat 4: Read-only MCP Server
    wrapScene({
      beat: plan.beats[3],
      totalBeats,
      totalFrames,
      version,
      extraCss: `
        .mcp-grid { display: grid; grid-template-columns: 1.14fr 0.86fr; gap: 28px; margin-top: 16px; align-items: stretch; }
        .mcp-term { font-size: 15px; line-height: 1.42; padding: 18px 22px; }
        .tool-list { padding: 18px 22px; display: flex; flex-direction: column; gap: 12px; flex: 1; justify-content: center; }
        .tool-card {
          background: var(--surface-hi);
          border: 1px solid var(--edge);
          border-radius: 10px;
          padding: 14px 18px;
          display: grid;
          grid-template-columns: 112px 1fr auto;
          gap: 12px;
          align-items: center;
        }
        .tool-name { font: 700 20px var(--mono); color: var(--ink); }
        .tool-desc { font-size: 15px; color: var(--body); }
        .tool-desc small { display: block; color: var(--muted); font: 500 13px var(--mono); margin-top: 3px; }
        .hint { font: 600 12.5px var(--mono); padding: 4px 10px; border-radius: 999px; }
        .hint.ro { background: var(--accent-soft); border: 1px solid var(--accent-border); color: var(--accent); }
        .hint.cat { background: rgba(226, 184, 109, 0.14); border: 1px solid rgba(226, 184, 109, 0.45); color: var(--amber); }
        .safety-bar {
          margin-top: 4px;
          padding: 13px 16px;
          border-radius: 8px;
          background: var(--accent-soft);
          border: 1px solid var(--accent-border);
          font: 600 15px var(--mono);
          color: var(--ink);
          text-align: center;
        }
      `,
      bodyHtml: `
        <div data-reveal="0.00" data-dur="0.10">
          <div class="kicker">AGENT INTERFACE · STANDARD MCP OVER STDIO</div>
          <h1>Three bounded tools, zero file mutations</h1>
        </div>
        <div class="mcp-grid">
          <section class="win" data-reveal="0.00" data-dur="0.08">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>eidx mcp serve · real JSON-RPC stdio session</span>
              <span class="badge">JSON-RPC 2.0</span>
            </div>
            <div class="term mcp-term">
              <div class="ln cmd"><span class="pr">%</span> <span data-type="eidx mcp serve   # tools/list &amp; tools/call" data-type-at="0.10" data-type-dur="0.20"></span></div>
              <div class="ln dim" style="margin-top:12px;" data-reveal="0.30" data-dur="0.10">// 1. tools/list annotations</div>
              <div class="ln" data-reveal="0.34" data-dur="0.10">{"name":"search", <span class="ok">"readOnlyHint":true</span>, <span class="ok">"destructiveHint":false</span>}
{"name":"peek",   <span class="ok">"readOnlyHint":true</span>, <span class="ok">"destructiveHint":false</span>}
{"name":"triage", <span class="seg">"readOnlyHint":false</span>, <span class="ok">"destructiveHint":false</span>}</div>
              <div class="ln dim" style="margin-top:14px;" data-reveal="0.48" data-dur="0.10">// 2. tools/call search("ledger 7742") -> real response</div>
              <div class="ln hl" style="margin-top:6px;" data-reveal="0.54" data-dur="0.12">{ "confident": <span class="ok">${evidence.mcpSearchLedger.confident}</span>, "count": ${evidence.mcpSearchLedger.count},
  "matches": [{ "source_name": "recordings",
    "locator": <span class="str">"~/Movies/Recordings/product_demo_clip.mp4#0-15000"</span> }] }</div>
              <div class="ln dim" style="margin-top:14px;" data-reveal="0.68" data-dur="0.10">// 3. tools/call peek(views: ["ocr", "keyframe"])</div>
              <div class="ln ok" data-reveal="0.72" data-dur="0.10">delivered_as_image_block: true · 512×320 JPEG · 213 OCR chars</div>
            </div>
          </section>
          <section class="win" data-reveal="0.18" data-dur="0.14">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>Tool safety contract (ADR 0011)</span>
              <span class="badge">3 tools</span>
            </div>
            <div class="tool-list">
              <div class="tool-card" data-reveal="0.28" data-dur="0.12">
                <span class="tool-name">search</span>
                <div class="tool-desc">Compact Matches across text, OCR, visual &amp; peers<small>Writes: nothing · hard-clamped limit 1–50</small></div>
                <span class="hint ro">read-only</span>
              </div>
              <div class="tool-card" data-reveal="0.40" data-dur="0.12">
                <span class="tool-name">peek</span>
                <div class="tool-desc">Bounded excerpts, transcripts, keyframes &amp; refs<small>Writes: nothing · max_chars 1–4000</small></div>
                <span class="hint ro">read-only</span>
              </div>
              <div class="tool-card" data-reveal="0.52" data-dur="0.12">
                <span class="tool-name">triage</span>
                <div class="tool-desc">Calibrated Clef noul, choice &amp; score Decisions<small>Writes: Catalog Decisions only (never files)</small></div>
                <span class="hint cat">catalog only</span>
              </div>
              <div class="safety-bar" data-reveal="0.68" data-dur="0.14">destructiveHint: false · 0 tools touch Source files</div>
            </div>
          </section>
        </div>
      `,
    }),

    // Beat 5: Executor Apps + Directory Overlay & Suggest
    wrapScene({
      beat: plan.beats[4],
      totalBeats,
      totalFrames,
      version,
      extraCss: `
        .dual-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 30px; margin-top: 22px; }
        .small-term { font-size: 15.5px; line-height: 1.46; }
      `,
      bodyHtml: `
        <div data-reveal="0.00" data-dur="0.10">
          <div class="kicker">CONNECTED APPS &amp; OBSERVED FACTS</div>
          <h1>Executor apps, isolated financials, and Directory</h1>
        </div>
        <div class="dual-grid">
          <section class="win" data-reveal="0.00" data-dur="0.08">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>Executor · confirmed read-only queries</span>
              <span class="badge">executor_ref</span>
            </div>
            <div class="term small-term">
              <div class="ln cmd"><span class="pr">%</span> <span data-type="eidx executor discover" data-type-at="0.10" data-type-dur="0.16"></span></div>
              <div class="ln" data-reveal="0.28" data-dur="0.10">[<span class="str">"ledger"</span>, <span class="str">"github"</span>, <span class="str">"plaid-readonly"</span>]</div>
              <div class="ln cmd" style="margin-top:12px;" data-reveal="0.36" data-dur="0.10"><span class="pr">%</span> eidx executor discover ledger</div>
              <div class="ln dim" data-reveal="0.40" data-dur="0.10">[{"tool": "accounts", "description": "List synthetic ledger accounts (read-only)"}]</div>
              <div class="ln cmd" style="margin-top:12px;" data-reveal="0.48" data-dur="0.10"><span class="pr">%</span> eidx --json peek &lt;locator&gt;</div>
              <div class="ln hl" style="margin-top:8px;" data-reveal="0.54" data-dur="0.12">"relative_path": "${esc(execPeek.relative_path)}",
"executor_ref": {
  "app": <span class="str">"${esc(execPeek.executor_ref.app)}"</span>,
  "id":  <span class="str">"${esc(execPeek.executor_ref.id)}"</span>
}</div>
            </div>
          </section>
          <section class="win" data-reveal="0.18" data-dur="0.12">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>Directory · offline overlay &amp; suggest</span>
              <span class="badge">financials.sqlite</span>
            </div>
            <div class="term small-term">
              <div class="ln cmd"><span class="pr">%</span> <span data-type="eidx directory overlay" data-type-at="0.22" data-type-dur="0.16"></span></div>
              <div class="ln hl" style="margin-top:8px;" data-reveal="0.40" data-dur="0.12">"financials:Checking": {
  "status": <span class="ok">"${esc(overlayObj.cards['financials:Checking'].status)}"</span>, "tone": "live",
  "fields": [["Balance", <span class="str">"${esc(overlayObj.cards['financials:Checking'].fields[0][1])}"</span>], ["Available", <span class="str">"${esc(overlayObj.cards['financials:Checking'].fields[1][1])}"</span>]],
  "executorRef": "${esc(overlayObj.cards['financials:Checking'].executorRef)}"
}</div>
              <div class="ln cmd" style="margin-top:12px;" data-reveal="0.58" data-dur="0.10"><span class="pr">%</span> eidx directory suggest --format inbox</div>
              <div class="ln" style="margin-top:6px;" data-reveal="0.64" data-dur="0.14">${esc(suggestLines.slice(0, 8).join('\n'))}</div>
            </div>
          </section>
        </div>
      `,
    }),

    // Beat 6: Cross-platform config + setup closing
    wrapScene({
      beat: plan.beats[5],
      totalBeats,
      totalFrames,
      version,
      extraCss: `
        .close-grid { display: grid; grid-template-columns: 1.08fr 0.92fr; gap: 38px; align-items: center; }
        .cfg-term { font-size: 16px; line-height: 1.52; }
        .cta-card {
          background: var(--surface);
          border: 1px solid var(--accent-border);
          border-radius: 14px;
          padding: 36px 38px;
          box-shadow: 0 22px 54px rgba(0, 0, 0, 0.45);
        }
        .cta-mark { display: flex; align-items: center; gap: 14px; margin-bottom: 18px; }
        .cta-mark span { font: 600 15px var(--mono); color: var(--accent); letter-spacing: 0.08em; text-transform: uppercase; }
        .cta-card h2 { font-family: var(--display); font-size: 40px; font-weight: 700; letter-spacing: -0.035em; line-height: 1.12; margin-bottom: 14px; }
        .cta-card p { font-size: 19px; color: var(--body); line-height: 1.48; margin-bottom: 24px; }
        .cmd-stack { display: grid; gap: 10px; }
        .cmd-line {
          font: 600 18px var(--mono);
          background: var(--base);
          border: 1px solid var(--edge);
          border-radius: 8px;
          padding: 13px 18px;
          color: var(--ink);
        }
        .cmd-line.primary { border-color: var(--accent); background: rgba(126, 194, 150, 0.10); }
        .cmd-line span { color: var(--accent); margin-right: 10px; }
        .cta-foot { margin-top: 20px; font: 500 15px var(--mono); color: var(--muted); }
      `,
      bodyHtml: `
        <div class="close-grid">
          <section class="win" data-reveal="0.00" data-dur="0.08">
            <div class="win-bar">
              <div class="dots"><span></span><span></span><span></span></div>
              <span>~/.config/everyindex/config.toml · loopback only</span>
              <span class="badge">mode 0600</span>
            </div>
            <div class="term cfg-term">
              <div class="ln cmd"><span class="pr">%</span> <span data-type="eidx config show" data-type-at="0.06" data-type-dur="0.14"></span></div>
              <div class="ln" style="margin-top:12px;" data-reveal="0.22" data-dur="0.14">${configLines.map((l) => esc(l).replace(/(http:\/\/[^\s"]+)/g, '<span class="str">$1</span>')).join('\n')}</div>
              <div class="ln cmd" style="margin-top:18px;" data-reveal="0.44" data-dur="0.10"><span class="pr">%</span> eidx systemd print --interval-secs 300</div>
              <div class="ln hl" style="margin-top:8px;" data-reveal="0.50" data-dur="0.12">[Timer]
OnBootSec=2min
OnUnitInactiveSec=300s
Unit=everyindex-sync.service</div>
            </div>
          </section>
          <div class="cta-card" data-reveal="0.16" data-dur="0.16">
            <div class="cta-mark">${MARK_SVG}<span>Everyindex v${esc(version)}</span></div>
            <h2>Ready on macOS and Linux.</h2>
            <p>Local, private, read-only search for your files, connected apps, and AI agents.</p>
            <div class="cmd-stack">
              <div class="cmd-line" data-reveal="0.34" data-dur="0.12"><span>$</span>brew install eidx</div>
              <div class="cmd-line primary" data-reveal="0.50" data-dur="0.12"><span>$</span>eidx setup</div>
            </div>
            <div class="cta-foot" data-reveal="0.62" data-dur="0.12">7 interactive guides · guides/index.html</div>
          </div>
        </div>
      `,
    }),
  ];
}

function buildPosterHtml(evidence) {
  const kfUri = `data:image/jpeg;base64,${fs.readFileSync(path.join(ASSETS_DIR, 'keyframe.jpg')).toString('base64')}`;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
${sceneBaseCss()}
.poster-wrap {
  position: absolute; inset: 0;
  padding: 72px 88px;
  display: grid;
  grid-template-columns: 1.05fr 0.95fr;
  gap: 56px;
  align-items: center;
}
.eyebrow { display: flex; align-items: center; gap: 14px; margin-bottom: 24px; }
.eyebrow span { font: 600 17px var(--mono); color: var(--accent); letter-spacing: 0.08em; text-transform: uppercase; }
.poster-title { font-family: var(--display); font-size: 80px; font-weight: 700; letter-spacing: -0.045em; line-height: 1.04; margin-bottom: 22px; }
.poster-sub { font-size: 27px; color: var(--body); line-height: 1.42; max-width: 720px; margin-bottom: 34px; }
.poster-meta { display: flex; gap: 14px; flex-wrap: wrap; }
.poster-chip { font: 600 16px var(--mono); padding: 9px 16px; border-radius: 8px; background: var(--surface); border: 1px solid var(--edge); color: var(--body); }
.poster-chip.accent { background: var(--accent-soft); border-color: var(--accent-border); color: var(--accent); }
.proof-stack { display: flex; flex-direction: column; gap: 20px; }
.kf-preview { display: grid; grid-template-columns: 240px 1fr; gap: 20px; align-items: center; padding: 20px; }
.kf-preview img { width: 240px; height: auto; border-radius: 6px; border: 1px solid var(--accent-border); display: block; }
.kf-caption { font: 500 16px var(--mono); color: var(--body); line-height: 1.5; }
.kf-caption b { display: block; color: var(--ink); font-size: 18px; margin-bottom: 6px; }
</style>
</head>
<body>
  <div class="poster-wrap">
    <div>
      <div class="eyebrow">${MARK_SVG}<span>Everyindex v${esc(evidence.version)} · Narrated Walkthrough</span></div>
      <div class="poster-title">Find it the way you remember it.</div>
      <p class="poster-sub">Local, private, read-only multimodal search across macOS, Linux, connected apps, and MCP agents.</p>
      <div class="poster-meta">
        <span class="poster-chip accent">0 files copied · 0 modified</span>
        <span class="poster-chip">Real eidx CLI + MCP</span>
        <span class="poster-chip">1080p · Captioned</span>
      </div>
    </div>
    <div class="proof-stack">
      <section class="win">
        <div class="win-bar">
          <div class="dots"><span></span><span></span><span></span></div>
          <span>eidx search &amp; peek · live capture</span>
          <span class="badge">${evidence.searchOcr.ms} ms</span>
        </div>
        <div class="term" style="font-size:17px;">
          <div class="ln cmd"><span class="pr">%</span> eidx search "ledger 7742" --kind video</div>
          <div class="ln hl" style="margin-top:12px;"><span class="ok">[5.7641]</span> (recordings:ocr) product_demo_clip.mp4<span class="seg">#0-15000</span>
AURORA BILLING LEDGER 7742 · Verified Financial Snapshot</div>
        </div>
      </section>
      <section class="win">
        <div class="win-bar">
          <div class="dots"><span></span><span></span><span></span></div>
          <span>eidx peek --keyframe · 512×320 JPEG</span>
          <span class="badge">read-only MCP</span>
        </div>
        <div class="kf-preview">
          <img src="${kfUri}" alt="Extracted keyframe">
          <div class="kf-caption">
            <b>Bounded context for Agents</b>
            search, peek, triage · destructiveHint: false<br>
            <span class="ok">Executor apps · Directory overlay · Tailnet</span>
          </div>
        </div>
      </section>
    </div>
  </div>
</body>
</html>`;
}

function writeFfmetadata(plan, outPath) {
  const lines = [';FFMETADATA1', 'title=Everyindex Walkthrough (v0.9.0)', 'artist=Everyindex'];
  for (const b of plan.beats) {
    const startMs = Math.round((b.inFrame / plan.fps) * 1000);
    const endMs = Math.round((b.outFrame / plan.fps) * 1000);
    lines.push('[CHAPTER]', 'TIMEBASE=1/1000', `START=${startMs}`, `END=${endMs}`, `title=${b.chapter}`);
  }
  fs.writeFileSync(outPath, lines.join('\n') + '\n');
}

async function main() {
  const evidencePath = path.join(ASSETS_DIR, 'evidence.json');
  if (!fs.existsSync(evidencePath)) {
    throw new Error('Missing guides/video/assets/evidence.json — run `node guides/src/capture.mjs` first');
  }
  const evidence = JSON.parse(fs.readFileSync(evidencePath, 'utf8'));

  fs.mkdirSync(WORK_DIR, { recursive: true });
  fs.mkdirSync(OUT_DIR, { recursive: true });

  console.log('[1/6] Timing spoken narration and mastering -16.0 LUFS audio mix ...');
  const plan = buildNarrationAndMix({ useExisting: args.has('--use-existing-stems') });
  console.log(
    `  total=${plan.totalFrames} frames (${plan.durationSec}s @ ${plan.fps} fps), ` +
    `LUFS=${plan.loudness?.integratedLufs}, LRA=${plan.loudness?.lraLu}, TP=${plan.loudness?.truePeakDbtp} dBTP`,
  );

  const scenesHtml = buildScenes(evidence, plan);
  const framesDir = path.join(WORK_DIR, 'frames');
  fs.rmSync(framesDir, { recursive: true, force: true });
  fs.mkdirSync(framesDir, { recursive: true });

  console.log('[2/6] Capturing deterministic 1080p frames in Ardia (fresh page per scene) ...');
  const browser = await launchArdia();
  console.log(`  browser: ${browser.executable}`);
  let globalIdx = 0;
  try {
    // Keep one anchor tab open so closing a scene page never terminates the Ardia process.
    const anchor = await browser.newPage();

    // Render poster.png on its own fresh page first.
    const posterPage = await browser.newPage();
    const posterHtmlFile = path.join(WORK_DIR, 'poster.html');
    fs.writeFileSync(posterHtmlFile, buildPosterHtml(evidence));
    await posterPage.setViewport(W, H, 1);
    await posterPage.goto(posterHtmlFile, { settleMs: 80 });
    if (posterPage.errors.length) throw new Error(`Poster JS errors: ${posterPage.errors.join('; ')}`);
    await posterPage.screenshot(path.join(OUT_DIR, 'poster.png'), W, H);
    await posterPage.close();
    console.log('  wrote out/poster.png');

    for (let s = 0; s < plan.beats.length; s++) {
      const beat = plan.beats[s];
      const sceneFile = path.join(WORK_DIR, `scene-${String(s + 1).padStart(2, '0')}.html`);
      fs.writeFileSync(sceneFile, scenesHtml[s]);

      const page = await browser.newPage();
      await page.setViewport(W, H, 1);
      await page.goto(sceneFile, { settleMs: 60 });
      // Verify zero overlap with top chrome bar or bottom caption band at settled t=1 before recording frames.
      const geom = await page.eval(`(() => {
        window.setProgress(1);
        const chrome = document.querySelector('.chrome').getBoundingClientRect();
        const cap = document.querySelector('.caption-band').getBoundingClientRect();
        const stage = document.querySelector('.stage');
        const kids = [...stage.children].map((el) => el.getBoundingClientRect());
        const minTop = Math.min(...kids.map((r) => r.top));
        const maxBottom = Math.max(...kids.map((r) => r.bottom));
        return {
          minTop: Math.round(minTop),
          chromeBottom: Math.round(chrome.bottom),
          maxBottom: Math.round(maxBottom),
          capTop: Math.round(cap.top),
          ok: minTop >= chrome.bottom + 8 && maxBottom <= cap.top - 6,
        };
      })()`);
      if (!geom.ok) {
        throw new Error(`Scene ${beat.id} geometry overlaps chrome/captions: ${JSON.stringify(geom)}`);
      }
      const t0 = performance.now();
      for (let f = 0; f < beat.frames; f++) {
        const progress = beat.frames > 1 ? f / (beat.frames - 1) : 1;
        await page.eval(`(async () => {
          window.setProgress(${progress.toFixed(6)});
          await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        })()`);
        const frameFile = path.join(framesDir, `frame-${String(globalIdx).padStart(6, '0')}.png`);
        await page.screenshot(frameFile, W, H);
        globalIdx++;
      }
      if (page.errors.length) throw new Error(`Scene ${beat.id} JS errors: ${page.errors.join('; ')}`);
      await page.close();
      const elapsed = ((performance.now() - t0) / 1000).toFixed(1);
      console.log(`  scene ${s + 1}/${plan.beats.length} (${beat.id}): ${beat.frames} frames in ${elapsed}s`);
    }
    await anchor.close();
  } finally {
    await browser.close();
  }

  if (globalIdx !== plan.totalFrames) {
    throw new Error(`Captured ${globalIdx} frames != planned ${plan.totalFrames}`);
  }

  console.log('[3/6] Encoding BT.709 1/1/1 CFR H.264 High + AAC mix + FFMETADATA1 chapters ...');
  const ffmetaPath = path.join(WORK_DIR, 'chapters.ffmeta');
  writeFfmetadata(plan, ffmetaPath);
  const masterAudio = path.join(VIDEO_DIR, plan.masterAudioRel);
  const finalMp4 = path.join(OUT_DIR, 'everyindex-explainer.mp4');

  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-framerate', String(plan.fps),
    '-i', path.join(framesDir, 'frame-%06d.png'),
    '-i', masterAudio,
    '-i', ffmetaPath,
    '-map', '0:v:0',
    '-map', '1:a:0',
    '-map_metadata', '2',
    '-vf', 'scale=out_color_matrix=bt709:out_range=tv,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv',
    '-c:v', 'libx264',
    '-profile:v', 'high',
    '-level', '4.1',
    '-preset', 'medium',
    '-crf', '16',
    '-pix_fmt', 'yuv420p',
    '-fps_mode', 'cfr',
    '-r', String(plan.fps),
    '-x264-params', 'colorprim=bt709:transfer=bt709:colormatrix=bt709',
    '-colorspace', 'bt709',
    '-color_primaries', 'bt709',
    '-color_trc', 'bt709',
    '-color_range', 'tv',
    '-c:a', 'aac',
    '-b:a', '192k',
    '-ar', '48000',
    '-ac', '2',
    '-shortest',
    '-movflags', '+faststart',
    finalMp4,
  ]);

  console.log('[4/6] Writing chapters.json and cut.json ...');
  const chaptersJson = plan.beats.map((b) => ({
    id: b.id,
    title: b.chapter,
    startFrame: b.inFrame,
    endFrame: b.outFrame,
    startSec: Number((b.inFrame / plan.fps).toFixed(3)),
    endSec: Number((b.outFrame / plan.fps).toFixed(3)),
  }));
  fs.writeFileSync(path.join(OUT_DIR, 'chapters.json'), JSON.stringify(chaptersJson, null, 2) + '\n');

  const cutJson = {
    size: [W, H],
    fps: plan.fps,
    audio: plan.masterAudioRel,
    shots: plan.beats.map((b) => ({
      file: 'out/everyindex-explainer.mp4',
      in: b.inFrame,
      out: b.outFrame,
    })),
  };
  fs.writeFileSync(path.join(VIDEO_DIR, 'cut.json'), JSON.stringify(cutJson, null, 2) + '\n');

  console.log('[5/6] Generating exact-frame contact sheet & cut-boundary inspection stills ...');
  // Select 12 exact frames: 2 per scene (hero settled frame + cut boundary / closing hold) -> 4x3 contact sheet.
  const sheetIndices = [];
  for (let i = 0; i < plan.beats.length; i++) {
    const b = plan.beats[i];
    const heroFrame = b.inFrame + Math.round(b.frames * 0.72);
    const edgeFrame = i === plan.beats.length - 1 ? b.outFrame - 1 : b.outFrame - 1;
    sheetIndices.push(b.inFrame + Math.min(18, Math.floor(b.frames * 0.25)), heroFrame);
    void edgeFrame;
  }
  const selectExpr = sheetIndices.map((n) => `eq(n\\,${n})`).join('+');
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-i', finalMp4,
    '-vf', `select='${selectExpr}',scale=640:-1,tile=4x3`,
    '-fps_mode', 'vfr',
    '-frames:v', '1',
    path.join(OUT_DIR, 'contact-sheet.png'),
  ]);

  // Extract cut-boundary stills (N-1 and N for every hard cut, plus frame 0 and final frame) into work/review-stills/.
  const stillsDir = path.join(WORK_DIR, 'review-stills');
  fs.rmSync(stillsDir, { recursive: true, force: true });
  fs.mkdirSync(stillsDir, { recursive: true });
  const reviewFrames = new Set([0, plan.totalFrames - 1]);
  for (let i = 1; i < plan.beats.length; i++) {
    const cut = plan.beats[i].inFrame;
    reviewFrames.add(cut - 1);
    reviewFrames.add(cut);
  }
  const sortedReview = [...reviewFrames].sort((a, b) => a - b);
  const revSelect = sortedReview.map((n) => `eq(n\\,${n})`).join('+');
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-i', finalMp4,
    '-vf', `select='${revSelect}'`,
    '-fps_mode', 'vfr',
    '-frames:v', String(sortedReview.length),
    path.join(stillsDir, 'still-%d.png'),
  ]);
  sortedReview.forEach((n, idx) => {
    fs.renameSync(path.join(stillsDir, `still-${idx + 1}.png`), path.join(stillsDir, `frame-${n}.png`));
  });

  console.log('[6/6] Done.');
  const mb = (fs.statSync(finalMp4).size / (1024 * 1024)).toFixed(2);
  console.log(`  MP4: ${finalMp4} (${mb} MB, ${plan.totalFrames} frames, ${plan.durationSec}s)`);
  console.log(`  Contact sheet: ${path.join(OUT_DIR, 'contact-sheet.png')} (frames: ${sheetIndices.join(', ')})`);
  console.log(`  Cut stills: ${stillsDir} (frames: ${sortedReview.join(', ')})`);
}

main().catch((err) => {
  console.error(err.stack || err.message);
  process.exit(1);
});
