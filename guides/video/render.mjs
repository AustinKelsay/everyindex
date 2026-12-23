#!/usr/bin/env node
/**
 * Everyindex Product Film Renderer (guides/video/render.mjs)
 *
 * Design note
 *   Main idea:      Find anything you already have (files, recordings, apps, AI agents)
 *                   in one private, read-only local index that never touches your files.
 *   User situation: Searching naturally across Calendar meetings, text-free photos, and
 *                   screen recordings without remembering which folder or timestamp held it.
 *   Motion craft:   100% live 30fps progressive multi-stage scenes (zero frozen -loop 1 holds),
 *                   real EveryIndex product proofs (Quick Search bar, real ocean_lighthouse_art.png
 *                   visual match, real 960x600 Segment 2 Aurora Billing Ledger 7742 slide, real
 *                   read-only MCP exchange), overlapping live incoming transitions with focal
 *                   continuity (never compositing a blank t=0 frame), mobile-legible typography
 *                   with >=150px clear bottom safe zone above native <video> controls, and a
 *                   pixel-locked Night-to-Day "First Light" sunrise into the closing card.
 *   Sound mood:     Warm felt piano, soft cello bass, subtle muted marimba pulse, beat-synced
 *                   reveal chimes, airy transition swells, and F Lydian sunrise bloom
 *                   (-16.0 LUFS, instrumental only, zero TTS voiceover).
 */
import crypto from 'node:crypto';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchArdia } from '../src/chrome.mjs';
import { buildTimelineAndAudio } from './scripts/build_audio.mjs';

const VIDEO_DIR = path.dirname(fileURLToPath(import.meta.url));
const ASSETS_DIR = path.join(VIDEO_DIR, 'assets');
const WORK_DIR = path.join(VIDEO_DIR, 'work');
const OUT_DIR = path.join(VIDEO_DIR, 'out');
const W = 1920;
const H = 1080;

const esc = (s) =>
  String(s ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');

function richText(s) {
  return esc(s).replace(/&lt;strong&gt;(.*?)&lt;\/strong&gt;/g, '<strong>$1</strong>');
}

function sha256File(p) {
  return crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');
}

function execOrThrow(cmd, argv, opts = {}) {
  const r = spawnSync(cmd, argv, { encoding: 'utf8', ...opts });
  if (r.status !== 0) {
    throw new Error(`${cmd} ${argv.join(' ')} failed (${r.status}):\n${r.stderr || r.stdout}`);
  }
  return r;
}

const BT709_VF =
  'scale=1920:1080:flags=lanczos:out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=1:1,' +
  'setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv';

const LOSSLESS_ARGS = [
  '-r', '30', '-c:v', 'libx264', '-preset', 'ultrafast', '-crf', '0', '-pix_fmt', 'yuv420p',
  '-x264-params', 'sar=1:1:colorprim=bt709:transfer=bt709:colormatrix=bt709',
  '-color_primaries', 'bt709', '-color_trc', 'bt709', '-colorspace', 'bt709', '-color_range', 'tv',
];

const MARK_SVG_DARK = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="58" height="58" aria-hidden="true">
  <rect width="64" height="64" rx="16" fill="#14231d" stroke="#8fd4a4" stroke-width="2.2"/>
  <g fill="#8fd4a4">
    <path d="M14 15h38l-5.5 9H8.5zm0 13h30l-5.5 9H8.5zm0 13h21l-5.5 9H8.5z"/>
    <circle cx="46" cy="45.5" r="5.5"/>
  </g>
</svg>`;

const MARK_SVG_LIGHT = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="58" height="58" aria-hidden="true">
  <rect width="64" height="64" rx="16" fill="#172820" stroke="#3c6e4e" stroke-width="2.2"/>
  <g fill="#9ed8b0">
    <path d="M14 15h38l-5.5 9H8.5zm0 13h30l-5.5 9H8.5zm0 13h21l-5.5 9H8.5z"/>
    <circle cx="46" cy="45.5" r="5.5"/>
  </g>
</svg>`;

// =========================================================================
// 1. Pixel-Locked Atmospheric Twilight & Morning Horizon Backdrops
//    Identical ridge silhouettes so `sunrise` relights seamlessly with zero shift.
// =========================================================================
const RIDGE_BACK =
  'M0,742 C240,688 460,672 720,708 C980,744 1210,674 1480,686 C1680,694 1810,722 1920,708 L1920,1080 L0,1080 Z';
const RIDGE_MID =
  'M0,816 C280,776 520,836 840,794 C1140,754 1410,814 1660,780 C1790,762 1865,774 1920,784 L1920,1080 L0,1080 Z';
const RIDGE_FORE =
  'M0,906 C340,864 670,928 1030,886 C1380,846 1640,896 1920,868 L1920,1080 L0,1080 Z';

function deterministicStars() {
  let seed = 918273645;
  const rand = () => {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed / 4294967296;
  };
  let out = '';
  for (let i = 0; i < 72; i++) {
    const x = (rand() * 1900 + 10).toFixed(1);
    const y = (rand() * 540 + 14).toFixed(1);
    const r = (0.7 + rand() * 1.5).toFixed(2);
    const op = (0.16 + rand() * 0.44).toFixed(2);
    out += `<circle cx="${x}" cy="${y}" r="${r}" fill="#e9f4ed" opacity="${op}"/>`;
  }
  return out;
}

const STARS_SVG = deterministicStars();

function backdropHtml(mode = 'night') {
  if (mode === 'day') {
    return `<!doctype html><html><head><meta charset="utf-8"><style>
      *{margin:0;padding:0;box-sizing:border-box;}
      html,body{width:1920px;height:1080px;overflow:hidden;background:#dceae6;}
      svg{display:block;width:1920px;height:1080px;}
    </style></head><body>
      <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1920 1080" width="1920" height="1080">
        <defs>
          <linearGradient id="skyDay" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="#c9dfeb"/>
            <stop offset="46%" stop-color="#e4efe9"/>
            <stop offset="78%" stop-color="#f5f2e4"/>
            <stop offset="100%" stop-color="#ece8d8"/>
          </linearGradient>
          <radialGradient id="sunHalo" cx="50%" cy="68%" r="55%">
            <stop offset="0%" stop-color="#fff6d9" stop-opacity="0.92"/>
            <stop offset="40%" stop-color="#f7e7bf" stop-opacity="0.45"/>
            <stop offset="100%" stop-color="#f7e7bf" stop-opacity="0"/>
          </radialGradient>
          <linearGradient id="dBack" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="#a8c3b4"/>
            <stop offset="100%" stop-color="#87a998"/>
          </linearGradient>
          <linearGradient id="dMid" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="#7fa48e"/>
            <stop offset="100%" stop-color="#5d846d"/>
          </linearGradient>
          <linearGradient id="dFore" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="#5a8068"/>
            <stop offset="100%" stop-color="#3c5d49"/>
          </linearGradient>
          <linearGradient id="dMist" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stop-color="#f6f4e8" stop-opacity="0"/>
            <stop offset="50%" stop-color="#f6f4e8" stop-opacity="0.34"/>
            <stop offset="100%" stop-color="#f6f4e8" stop-opacity="0"/>
          </linearGradient>
        </defs>
        <rect width="1920" height="1080" fill="url(#skyDay)"/>
        <rect width="1920" height="1080" fill="url(#sunHalo)"/>
        <path d="${RIDGE_BACK}" fill="url(#dBack)"/>
        <rect x="0" y="690" width="1920" height="160" fill="url(#dMist)"/>
        <path d="${RIDGE_MID}" fill="url(#dMid)"/>
        <path d="${RIDGE_FORE}" fill="url(#dFore)"/>
      </svg>
    </body></html>`;
  }
  return `<!doctype html><html><head><meta charset="utf-8"><style>
    *{margin:0;padding:0;box-sizing:border-box;}
    html,body{width:1920px;height:1080px;overflow:hidden;background:#081014;}
    svg{display:block;width:1920px;height:1080px;}
  </style></head><body>
    <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1920 1080" width="1920" height="1080">
      <defs>
        <linearGradient id="skyNight" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="#070e12"/>
          <stop offset="42%" stop-color="#0c181d"/>
          <stop offset="74%" stop-color="#14272a"/>
          <stop offset="100%" stop-color="#0a1416"/>
        </linearGradient>
        <radialGradient id="auroraGlow" cx="50%" cy="66%" r="58%">
          <stop offset="0%" stop-color="#6cb88c" stop-opacity="0.24"/>
          <stop offset="48%" stop-color="#3c7d6b" stop-opacity="0.11"/>
          <stop offset="100%" stop-color="#14272a" stop-opacity="0"/>
        </radialGradient>
        <radialGradient id="upperMist" cx="76%" cy="18%" r="42%">
          <stop offset="0%" stop-color="#6fa6c7" stop-opacity="0.11"/>
          <stop offset="100%" stop-color="#070e12" stop-opacity="0"/>
        </radialGradient>
        <linearGradient id="nBack" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="#132626"/>
          <stop offset="100%" stop-color="#0b1718"/>
        </linearGradient>
        <linearGradient id="nMid" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="#0e1e1e"/>
          <stop offset="100%" stop-color="#081213"/>
        </linearGradient>
        <linearGradient id="nFore" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="#091515"/>
          <stop offset="100%" stop-color="#050b0c"/>
        </linearGradient>
        <linearGradient id="nMist" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stop-color="#8fd4a4" stop-opacity="0"/>
          <stop offset="50%" stop-color="#8fd4a4" stop-opacity="0.09"/>
          <stop offset="100%" stop-color="#8fd4a4" stop-opacity="0"/>
        </linearGradient>
      </defs>
      <rect width="1920" height="1080" fill="url(#skyNight)"/>
      <rect width="1920" height="1080" fill="url(#upperMist)"/>
      <rect width="1920" height="1080" fill="url(#auroraGlow)"/>
      ${STARS_SVG}
      <path d="${RIDGE_BACK}" fill="url(#nBack)"/>
      <rect x="0" y="695" width="1920" height="150" fill="url(#nMist)"/>
      <path d="${RIDGE_MID}" fill="url(#nMid)"/>
      <path d="${RIDGE_FORE}" fill="url(#nFore)"/>
    </svg>
  </body></html>`;
}

// =========================================================================
// 2. Shared Scene Shell & Motion Helpers
//    Bottom padding 150px keeps all takeaways clear of native <video controls>.
// =========================================================================
const MOTION_HELPERS_JS = `
  function clamp(x, a, b) { return Math.max(a, Math.min(b, x)); }
  function subT(t, a, b) { return clamp((t - a) / Math.max(1e-5, b - a), 0, 1); }
  function easeOutCubic(x) { const c = clamp(x, 0, 1); return 1 - Math.pow(1 - c, 3); }
  function easeOutQuart(x) { const c = clamp(x, 0, 1); return 1 - Math.pow(1 - c, 4); }
  function easeInOutCubic(x) { const c = clamp(x, 0, 1); return c < 0.5 ? 4*c*c*c : 1 - Math.pow(-2*c + 2, 3)/2; }
  function show(id, e, dy = 18) {
    const el = document.getElementById(id);
    if (!el) return;
    el.style.opacity = clamp(e, 0, 1).toFixed(4);
    el.style.transform = 'translateY(' + ((1 - clamp(e, 0, 1)) * dy).toFixed(2) + 'px)';
  }
  function fadeEl(id, e) {
    const el = document.getElementById(id);
    if (el) el.style.opacity = clamp(e, 0, 1).toFixed(4);
  }
  function drawPath(id, e) {
    const el = document.getElementById(id);
    if (!el) return;
    const len = el.getTotalLength();
    el.style.strokeDasharray = len.toFixed(2);
    el.style.strokeDashoffset = ((1 - clamp(e, 0, 1)) * len).toFixed(2);
  }
  function typed(str, p) {
    const n = Math.round(clamp(p, 0, 1) * str.length);
    return str.slice(0, n);
  }
`;

function sceneShell({ bgUri, day = false, extraCss = '', body = '', script = '' }) {
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><style>
    :root {
      --sans: "SF Pro Display", "Avenir Next", -apple-system, BlinkMacSystemFont, "Helvetica Neue", sans-serif;
      --body-sans: "SF Pro Text", "Avenir Next", -apple-system, BlinkMacSystemFont, "Helvetica Neue", sans-serif;
      --mono: "SF Mono", ui-monospace, SFMono-Regular, Menlo, Monaco, monospace;
      --ink: ${day ? '#152019' : '#f4f8f5'};
      --soft: ${day ? '#3f5247' : '#c0d1c7'};
      --muted: ${day ? '#556b5e' : '#8ea59a'};
      --accent: ${day ? '#2f6342' : '#8fd4a4'};
      --accent-hi: ${day ? '#214d32' : '#b8ebd0'};
      --amber: #f0c975;
      --card-bg: ${day ? 'rgba(255, 255, 255, 0.92)' : 'rgba(15, 24, 24, 0.88)'};
      --card-hi: ${day ? 'rgba(255, 255, 255, 0.97)' : 'rgba(20, 33, 31, 0.94)'};
      --border: ${day ? 'rgba(42, 74, 54, 0.20)' : 'rgba(210, 236, 220, 0.22)'};
      --border-hi: ${day ? 'rgba(54, 104, 72, 0.48)' : 'rgba(143, 212, 164, 0.56)'};
      --shadow: ${day ? '0 30px 76px rgba(24, 48, 34, 0.16)' : '0 28px 76px rgba(0, 0, 0, 0.52)'};
    }
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body {
      width: ${W}px; height: ${H}px; overflow: hidden;
      font-family: var(--sans);
      background: url("${bgUri}") center/cover no-repeat;
      color: var(--ink);
      -webkit-font-smoothing: antialiased;
    }
    body {
      display: flex; flex-direction: column;
      align-items: center; justify-content: flex-start;
      padding: 46px 76px 150px;
    }
    .sc {
      width: 100%; height: 100%;
      display: flex; flex-direction: column;
      align-items: center; justify-content: space-between;
      gap: 20px;
    }
    .sc.centered { justify-content: center; gap: 26px; }
    .hdr { text-align: center; max-width: 1520px; flex: none; }
    .ey {
      font-family: var(--mono);
      font-size: 18px; font-weight: 700;
      letter-spacing: 0.19em; text-transform: uppercase;
      color: var(--accent); margin-bottom: 8px;
    }
    .h1 {
      font-size: 58px; font-weight: 700;
      letter-spacing: -0.032em; line-height: 1.07;
      color: var(--ink);
    }
    .glass {
      background: var(--card-bg);
      border: 1.5px solid var(--border);
      border-radius: 26px;
      box-shadow: var(--shadow);
      backdrop-filter: blur(22px);
    }
    .foot {
      position: relative; z-index: 4; flex: none;
      font-family: var(--body-sans);
      font-size: 26px; font-weight: 500;
      color: ${day ? '#25382d' : '#e6f2ea'};
      text-align: center; max-width: 1520px; line-height: 1.3;
      text-shadow: ${day ? 'none' : '0 2px 14px rgba(0, 0, 0, 0.55)'};
    }
    .foot strong { color: var(--accent-hi); font-weight: 700; }
    .rule {
      width: 64px; height: 2.5px;
      background: rgba(143, 212, 164, 0.65);
      transform-origin: center center;
    }
    ${extraCss}
  </style></head><body>
    ${body}
    <script>
      ${MOTION_HELPERS_JS}
      window.setProgress = function(t) {
        ${script}
      };
      window.setProgress(1);
    </script>
  </body></html>`;
}

// =========================================================================
// 3. The 7 Continuous-Motion Signature Scenes
//    Every scene starts visibly at t=0 (never blank sky!) and sustains rich
//    continuous 30fps living motion through t=1.
// =========================================================================
function buildSceneHtmls(evidence, plan, bgNightUri, bgDayUri) {
  const kfPath = path.join(ASSETS_DIR, 'keyframe.jpg');
  const lhPath = path.join(ASSETS_DIR, 'lighthouse.png');
  const kfUri = `data:image/jpeg;base64,${fs.readFileSync(kfPath).toString('base64')}`;
  const lhUri = `data:image/png;base64,${fs.readFileSync(lhPath).toString('base64')}`;
  const searchMs = evidence.searchOcr?.ms ?? 11;
  const calMs = evidence.calendarSearch?.ms ?? 12;
  const kfW = evidence.keyframe?.width ?? 960;
  const kfH = evidence.keyframe?.height ?? 600;
  const kfKb = ((evidence.keyframe?.byte_len ?? 36841) / 1024).toFixed(1);
  const kfSec = ((evidence.keyframe?.timestamp_ms ?? 22500) / 1000).toFixed(1);

  // -----------------------------------------------------------------------
  // Scene 1: Intro — Floating Frosted Glass Hero Card + Luminous Edge Sweep
  // -----------------------------------------------------------------------
  const intro = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .hero-card {
        position: relative; overflow: hidden;
        width: 1180px; padding: 66px 80px 58px;
        text-align: center;
        display: flex; flex-direction: column; align-items: center; gap: 22px;
        border-color: rgba(143, 212, 164, 0.34);
      }
      .sheen {
        position: absolute; top: 0; left: -30%; width: 45%; height: 3px;
        background: linear-gradient(90deg, transparent, #b8ebd0, #f0c975, transparent);
        opacity: 0.9; pointer-events: none;
      }
      .mark-wrap { display: flex; flex-direction: column; align-items: center; gap: 14px; }
      .brand-kicker {
        font-family: var(--mono); font-size: 18px; font-weight: 700;
        letter-spacing: 0.24em; color: var(--accent); text-transform: uppercase;
      }
      .hero-title {
        font-size: 68px; font-weight: 700; letter-spacing: -0.036em; line-height: 1.05;
        color: #f8fbf9; text-wrap: balance;
      }
      .hero-sub {
        font-family: var(--body-sans); font-size: 28px; font-weight: 400;
        color: var(--soft); line-height: 1.4; max-width: 820px; text-wrap: balance;
      }
      .hero-foot {
        margin-top: 6px;
        font-family: var(--mono); font-size: 18px; font-weight: 600; color: var(--accent-hi);
        letter-spacing: 0.08em;
      }
    `,
    body: `
      <div class="sc centered">
        <div class="glass hero-card" id="card">
          <div class="sheen" id="sheen"></div>
          <div class="mark-wrap" id="mark">
            ${MARK_SVG_DARK}
            <div class="brand-kicker">EVERYINDEX</div>
          </div>
          <div class="rule" id="rule"></div>
          <div class="hero-title" id="title">Find anything you already have.</div>
          <div class="hero-sub" id="sub">Files, recordings, apps, and AI agents — one private local index.</div>
          <div class="hero-foot" id="meta">macOS &amp; Linux · Read-only · Indexed locally</div>
        </div>
      </div>
    `,
    script: `
      // Start visibly at t=0 (never blank sky) and continue living elevation + edge sheen through t=1.
      const cE = 0.30 + 0.70 * easeOutQuart(subT(t, 0.00, 0.26));
      const driftScale = 0.985 + 0.015 * easeOutCubic(subT(t, 0.00, 0.35)) + 0.012 * t;
      const card = document.getElementById('card');
      card.style.opacity = cE.toFixed(4);
      card.style.transform = 'translateY(' + ((1 - cE) * 18 - t * 6).toFixed(2) + 'px) scale(' + driftScale.toFixed(4) + ')';
      show('mark', 0.35 + 0.65 * easeOutCubic(subT(t, 0.00, 0.24)), 10);
      const rE = 0.25 + 0.75 * easeOutCubic(subT(t, 0.06, 0.32));
      document.getElementById('rule').style.transform = 'scaleX(' + rE.toFixed(4) + ')';
      document.getElementById('rule').style.opacity = rE.toFixed(4);
      show('title', 0.25 + 0.75 * easeOutQuart(subT(t, 0.10, 0.42)), 14);
      show('sub', easeOutCubic(subT(t, 0.24, 0.56)), 12);
      show('meta', easeOutCubic(subT(t, 0.38, 0.70)), 10);
      const sheenX = -40 + t * 175;
      document.getElementById('sheen').style.left = sheenX.toFixed(2) + '%';
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 2: Everyday Quick Search — Real Product UI + 3 Everyday User Queries
  //          Beat 1: Calendar meeting ("meetings with Sarah last week")
  //          Beat 2: Text-free photo visual match (REAL ocean_lighthouse_art.png)
  //          Beat 3: Screen recording match ("ledger 7742" -> Segment 2 -> iris!)
  // -----------------------------------------------------------------------
  const everydaySearch = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .qs-wrap {
        width: 1460px; display: flex; flex-direction: column; gap: 20px; align-items: center;
      }
      .qs-window {
        width: 100%; border-radius: 26px; overflow: hidden;
        border-color: rgba(143, 212, 164, 0.38); background: rgba(13, 21, 21, 0.94);
      }
      .qs-bar {
        display: flex; align-items: center; gap: 18px;
        padding: 26px 36px; border-bottom: 1.5px solid var(--border);
        background: rgba(20, 33, 31, 0.76);
      }
      .qs-icon {
        width: 42px; height: 42px; border-radius: 12px; flex: none;
        background: rgba(143, 212, 164, 0.16); border: 1.5px solid var(--border-hi);
        display: grid; place-items: center; color: var(--accent-hi);
      }
      .qs-query {
        flex: 1; font-size: 34px; font-weight: 600; letter-spacing: -0.02em; color: #f8fcf9;
        white-space: nowrap; overflow: hidden;
      }
      .caret {
        display: inline-block; width: 3px; height: 34px; margin-left: 3px;
        background: var(--amber); vertical-align: -5px; border-radius: 2px;
      }
      .qs-ms {
        font-family: var(--mono); font-size: 18px; font-weight: 700;
        color: var(--amber); background: rgba(240, 201, 117, 0.14);
        border: 1px solid rgba(240, 201, 117, 0.42);
        padding: 8px 16px; border-radius: 999px; flex: none;
      }
      .qs-body {
        position: relative; height: 368px; padding: 26px 34px;
      }
      .beat-panel {
        position: absolute; inset: 26px 34px;
        display: grid; gap: 26px; align-items: center;
        opacity: 0; pointer-events: none;
      }
      .beat-panel.two-col { grid-template-columns: 1fr 410px; }
      .beat-panel.single { grid-template-columns: 1fr; }
      .res-card {
        padding: 30px 34px; border-radius: 22px;
        background: rgba(143, 212, 164, 0.10);
        border: 2px solid rgba(143, 212, 164, 0.48);
        display: flex; flex-direction: column; gap: 14px;
        position: relative; overflow: hidden;
      }
      .res-card.amber {
        background: rgba(240, 201, 117, 0.10);
        border-color: rgba(240, 201, 117, 0.62);
      }
      .res-sweep {
        position: absolute; inset: 0;
        background: linear-gradient(105deg, transparent 35%, rgba(184, 235, 208, 0.16) 50%, transparent 65%);
        transform: translateX(-100%);
      }
      .res-kicker {
        font-family: var(--mono); font-size: 17px; font-weight: 700;
        letter-spacing: 0.12em; text-transform: uppercase; color: var(--accent);
      }
      .res-card.amber .res-kicker { color: var(--amber); }
      .res-title {
        font-size: 38px; font-weight: 700; letter-spacing: -0.025em; color: #f8fcf9; line-height: 1.15;
      }
      .res-sub {
        font-family: var(--body-sans); font-size: 24px; color: var(--soft); line-height: 1.38;
      }
      .res-pills { display: flex; flex-wrap: wrap; gap: 12px; margin-top: 6px; }
      .pill {
        font-family: var(--mono); font-size: 17px; font-weight: 600;
        padding: 8px 16px; border-radius: 999px;
        background: rgba(15, 24, 24, 0.85); border: 1px solid var(--border-hi); color: var(--accent-hi);
      }
      .pill.amber { border-color: rgba(240, 201, 117, 0.56); color: var(--amber); }
      .media-preview {
        border-radius: 20px; overflow: hidden;
        border: 2px solid rgba(143, 212, 164, 0.52);
        box-shadow: 0 18px 46px rgba(0, 0, 0, 0.45);
        background: #0a1014;
      }
      .media-preview img { display: block; width: 100%; height: 256px; object-fit: cover; }
      .media-cap {
        padding: 12px 16px; font-family: var(--mono); font-size: 16px; font-weight: 600;
        color: var(--accent-hi); background: rgba(15, 24, 24, 0.96);
        display: flex; justify-content: space-between;
      }
      .beat-dots {
        display: flex; gap: 12px; align-items: center; justify-content: center;
      }
      .bdot {
        height: 10px; border-radius: 999px; width: 32px;
        background: rgba(143, 212, 164, 0.24);
      }
      .bdot.on { width: 64px; background: var(--accent); }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">ONE LOCAL SEARCH</div>
          <div class="h1">Ask the way you remember it</div>
        </div>
        <div class="qs-wrap" id="qs-wrap">
          <div class="glass qs-window">
            <div class="qs-bar">
              <div class="qs-icon">
                <svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"><circle cx="11" cy="11" r="7"/><path d="M20 20l-3.8-3.8"/></svg>
              </div>
              <div class="qs-query"><span id="qtxt"></span><span class="caret" id="caret"></span></div>
              <div class="qs-ms" id="qms">Calendar · ${calMs} ms</div>
            </div>
            <div class="qs-body">
              <div class="beat-panel two-col" id="beat0">
                <div class="res-card">
                  <div class="res-sweep" id="sw0"></div>
                  <div class="res-kicker">Calendar · Live Contact Match</div>
                  <div class="res-title">Cabin plans · Red Bridge Café</div>
                  <div class="res-sub">Matched attendee Sarah Chen in Calendar — natural date parsed offline.</div>
                  <div class="res-pills">
                    <span class="pill">Calendar · events</span>
                    <span class="pill">Person: Sarah Chen</span>
                    <span class="pill">${calMs} ms local</span>
                  </div>
                </div>
                <div class="res-card" style="background:rgba(255,255,255,0.04);border-color:var(--border);">
                  <div class="res-kicker">Bounded Peek · 123 chars</div>
                  <div class="res-title" style="font-size:28px;">2026-12-17 · 10:00 UTC</div>
                  <div class="res-sub" style="font-size:21px;">Location: Red Bridge Café · Attendee: trips@example.org</div>
                  <div class="res-pills"><span class="pill">Organizer: host@example.org</span></div>
                </div>
              </div>

              <div class="beat-panel two-col" id="beat1">
                <div class="res-card">
                  <div class="res-sweep" id="sw1"></div>
                  <div class="res-kicker">Clipstral Visual Match · Hybrid Ranking</div>
                  <div class="res-title">ocean_lighthouse_art.png</div>
                  <div class="res-sub">Found by describing the scene with local MLX visual embeddings and hybrid ranking.</div>
                  <div class="res-pills">
                    <span class="pill">~/Pictures/Art</span>
                    <span class="pill">Visual search</span>
                    <span class="pill">100% local</span>
                  </div>
                </div>
                <div class="media-preview">
                  <img src="${lhUri}" alt="Matched lighthouse image">
                  <div class="media-cap"><span>ocean_lighthouse_art.png</span><span>Rank #1</span></div>
                </div>
              </div>

              <div class="beat-panel two-col" id="beat2">
                <div class="res-card amber">
                  <div class="res-sweep" id="sw2"></div>
                  <div class="res-kicker">Screen Recording · Segment 2 Matched</div>
                  <div class="res-title">product_demo_clip.mp4</div>
                  <div class="res-sub">Aurora Billing Ledger 7742 matched inside Segment 2 (0:15 – 0:30) by local video OCR.</div>
                  <div class="res-pills">
                    <span class="pill amber">Matched in ${searchMs} ms</span>
                    <span class="pill amber">0:15 – 0:30 window</span>
                    <span class="pill">Open segment &rarr;</span>
                  </div>
                </div>
                <div class="media-preview" style="border-color:rgba(240,201,117,0.68);">
                  <img src="${kfUri}" alt="Real Segment 2 ledger slide">
                  <div class="media-cap" style="color:var(--amber);"><span>Segment 2 · 0:22.5</span><span>${kfW}×${kfH}</span></div>
                </div>
              </div>
            </div>
          </div>
          <div class="beat-dots">
            <div class="bdot" id="d0"></div>
            <div class="bdot" id="d1"></div>
            <div class="bdot" id="d2"></div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('Meetings, text-free photos, and recordings — <strong>one search</strong>, completely offline.')}</div>
      </div>
    `,
    script: `
      show('hdr', 0.35 + 0.65 * easeOutCubic(subT(t, 0.00, 0.12)), 10);
      const wE = 0.32 + 0.68 * easeOutQuart(subT(t, 0.00, 0.14));
      const wrap = document.getElementById('qs-wrap');
      wrap.style.opacity = wE.toFixed(4);
      wrap.style.transform = 'translateY(' + ((1 - wE) * 16).toFixed(2) + 'px) scale(' + (0.985 + 0.015 * wE + 0.008 * t).toFixed(4) + ')';
      show('foot', 0.25 + 0.75 * easeOutCubic(subT(t, 0.04, 0.18)), 8);

      const beats = [
        { a: 0.00, b: 0.33, q: 'meetings with Sarah last week', ms: 'Calendar · ${calMs} ms' },
        { a: 0.33, b: 0.66, q: 'red and white striped lighthouse over dark ocean waves', ms: 'Visual · Local MLX' },
        { a: 0.66, b: 1.00, q: 'ledger 7742', ms: 'Video OCR · ${searchMs} ms' },
      ];
      let activeIdx = 0;
      if (t >= 0.66) activeIdx = 2;
      else if (t >= 0.33) activeIdx = 1;

      const cur = beats[activeIdx];
      const localT = clamp((t - cur.a) / (cur.b - cur.a), 0, 1);
      document.getElementById('qtxt').textContent = typed(cur.q, subT(localT, 0.02, 0.34));
      document.getElementById('qms').textContent = cur.ms;
      document.getElementById('caret').style.opacity = (0.35 + 0.65 * (0.5 + 0.5 * Math.sin(t * Math.PI * 18))).toFixed(3);

      for (let i = 0; i < 3; i++) {
        const bp = document.getElementById('beat' + i);
        const dot = document.getElementById('d' + i);
        dot.className = i === activeIdx ? 'bdot on' : 'bdot';
        if (i === activeIdx) {
          const enter = i === 0 ? (0.35 + 0.65 * easeOutQuart(subT(localT, 0.00, 0.32))) : easeOutQuart(subT(localT, 0.10, 0.36));
          const exit = i === 2 ? 1.0 : (1 - easeInOutCubic(subT(localT, 0.88, 1.00)));
          const op = enter * exit;
          bp.style.opacity = op.toFixed(4);
          bp.style.transform = 'translateY(' + ((1 - enter) * 16).toFixed(2) + 'px)';
          const sw = document.getElementById('sw' + i);
          if (sw) sw.style.transform = 'translateX(' + (-100 + subT(localT, 0.25, 0.78) * 220).toFixed(1) + '%)';
        } else {
          bp.style.opacity = '0';
        }
      }
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 3: Inside Your Recordings — Real 960x600 Teal Ledger 7742 Keyframe
  //          Honest Segment 2 (0:15-0:30) playhead lock at 0:22.5!
  // -----------------------------------------------------------------------
  const opticalProof = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .opt-stage {
        width: 1520px; display: flex; flex-direction: column; gap: 22px; align-items: center;
      }
      .scrub-card {
        width: 100%; padding: 24px 32px 26px; border-radius: 24px;
      }
      .scrub-head {
        display: flex; justify-content: space-between; align-items: center;
        margin-bottom: 16px;
      }
      .scrub-file {
        display: flex; align-items: center; gap: 14px;
        font-size: 26px; font-weight: 700; color: var(--ink);
      }
      .file-dot { width: 12px; height: 12px; border-radius: 50%; background: var(--accent); box-shadow: 0 0 14px var(--accent); }
      .scrub-time {
        font-family: var(--mono); font-size: 20px; font-weight: 700;
        color: var(--amber);
        background: rgba(240, 201, 117, 0.15); border: 1.5px solid rgba(240, 201, 117, 0.48);
        padding: 7px 16px; border-radius: 999px;
      }
      .track-wrap { position: relative; height: 82px; padding-top: 12px; }
      .track-segs { display: grid; grid-template-columns: 15fr 15fr 6fr; gap: 12px; height: 60px; }
      .tseg {
        border-radius: 14px; background: rgba(255,255,255,0.04); border: 1.5px solid var(--border);
        padding: 10px 18px; display: flex; flex-direction: column; justify-content: space-between;
        font-family: var(--mono); font-size: 16px; color: var(--muted);
      }
      .tseg.hit {
        background: rgba(143, 212, 164, 0.14); border-color: var(--border-hi); color: var(--ink);
      }
      .tseg b { color: var(--accent-hi); font-weight: 700; }
      .playhead {
        position: absolute; top: 2px; bottom: 0; left: 2%;
        width: 4px; background: var(--amber);
        box-shadow: 0 0 20px rgba(240, 201, 117, 0.9);
        border-radius: 3px; z-index: 5;
      }
      .playhead-knob {
        position: absolute; top: -7px; left: -7px;
        width: 18px; height: 18px; border-radius: 50%;
        background: var(--amber); border: 2.5px solid #101918;
      }
      .beacon {
        position: absolute; top: 42px; left: 62.5%;
        width: 44px; height: 44px; margin-left: -22px; margin-top: -22px;
        border-radius: 50%; border: 2.5px solid var(--amber);
        opacity: 0; pointer-events: none; z-index: 4;
      }
      .proof-row {
        width: 100%; display: grid; grid-template-columns: 700px 1fr; gap: 28px; align-items: stretch;
      }
      .kf-card {
        padding: 18px; border-radius: 24px; border-color: var(--border-hi);
        display: flex; flex-direction: column; gap: 12px;
      }
      .kf-img-wrap {
        border-radius: 14px; overflow: hidden;
        border: 2px solid rgba(143, 212, 164, 0.45);
        background: #080d0e;
      }
      .kf-img-wrap img {
        display: block; width: 100%; aspect-ratio: 960 / 600; height: auto; object-fit: contain;
        transform-origin: center top;
      }
      .kf-bar {
        display: flex; justify-content: space-between; align-items: center;
        font-family: var(--mono); font-size: 16.5px; color: var(--muted); padding: 0 6px;
      }
      .kf-bar b { color: var(--accent-hi); }
      .match-card {
        padding: 32px 34px; border-radius: 24px;
        display: flex; flex-direction: column; justify-content: center; gap: 18px;
      }
      .m-kicker {
        font-family: var(--mono); font-size: 17px; font-weight: 700;
        letter-spacing: 0.14em; text-transform: uppercase; color: var(--amber);
      }
      .m-quote {
        font-size: 38px; font-weight: 700; letter-spacing: -0.025em; line-height: 1.16;
        color: var(--ink);
      }
      .m-detail {
        font-family: var(--body-sans); font-size: 24px; color: var(--soft); line-height: 1.44;
      }
      .m-chips { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 4px; }
      .m-chip {
        font-family: var(--mono); font-size: 17px; font-weight: 600;
        padding: 8px 15px; border-radius: 999px;
        background: rgba(143, 212, 164, 0.13); border: 1px solid rgba(143, 212, 164, 0.42);
        color: var(--accent-hi);
      }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">INSIDE YOUR RECORDINGS</div>
          <div class="h1">Open the exact segment you need</div>
        </div>
        <div class="opt-stage">
          <div class="glass scrub-card" id="scrub">
            <div class="scrub-head">
              <div class="scrub-file"><span class="file-dot"></span><span>product_demo_clip.mp4</span></div>
              <div class="scrub-time" id="time-pill">0:00 / 0:36</div>
            </div>
            <div class="track-wrap">
              <div class="track-segs">
                <div class="tseg"><span>0:00 – 0:15 · Segment 1</span><span>Intro &amp; transition</span></div>
                <div class="tseg hit" id="seg-hit"><span>0:15 – 0:30 · Segment 2</span><b>Ledger 7742 matched</b></div>
                <div class="tseg"><span>0:30 – 0:36</span><span>Archive</span></div>
              </div>
              <div class="beacon" id="beacon"></div>
              <div class="playhead" id="playhead"><div class="playhead-knob"></div></div>
            </div>
          </div>
          <div class="proof-row">
            <div class="glass kf-card" id="kf-card">
              <div class="kf-img-wrap"><img id="kf-img" src="${kfUri}" alt="Real Segment 2 ledger keyframe"></div>
              <div class="kf-bar"><span>Real eidx peek keyframe (#15000-30000)</span><b>${kfW} × ${kfH} · ${kfKb} KB @ ${kfSec}s</b></div>
            </div>
            <div class="glass match-card" id="match-card">
              <div class="m-kicker">Matched slide inside Segment 2</div>
              <div class="m-quote">Aurora Billing Ledger 7742</div>
              <div class="m-detail">Local video OCR indexes text inside each 15-second window and returns one bounded excerpt and preview frame.</div>
              <div class="m-chips">
                <span class="m-chip">Matched in ${searchMs} ms</span>
                <span class="m-chip">0:15 – 0:30 window</span>
                <span class="m-chip">File untouched</span>
              </div>
            </div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('No scrubbing through recordings. Jump straight to the <strong>matched segment</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', 0.35 + 0.65 * easeOutCubic(subT(t, 0.00, 0.14)), 10);
      show('scrub', 0.35 + 0.65 * easeOutQuart(subT(t, 0.00, 0.16)), 12);
      // Continuous playhead scrub from 0:04 (11%) to Segment 2 midpoint 0:22.5 (62.5% of 36s)
      const scP = easeInOutCubic(subT(t, 0.05, 0.42));
      const pct = 11.0 + scP * 51.5;
      const secs = (4.0 + scP * 18.5).toFixed(1);
      document.getElementById('playhead').style.left = pct.toFixed(2) + '%';
      document.getElementById('time-pill').textContent = '0:' + secs.padStart(4, '0') + ' / 0:36';
      // Living beacon ring pulse cycles once on lock, then breathes softly through the read phase
      const lockPhase = subT(t, 0.38, 1.00);
      const pulse = (lockPhase * 2.2) % 1;
      const beacon = document.getElementById('beacon');
      beacon.style.opacity = (lockPhase > 0 ? Math.sin(pulse * Math.PI) * 0.85 : 0).toFixed(4);
      beacon.style.transform = 'scale(' + (0.75 + pulse * 1.5).toFixed(3) + ')';
      // Lift real 960x600 teal Ledger keyframe cleanly without cropping the top title bar
      const kE = easeOutQuart(subT(t, 0.32, 0.56));
      const kf = document.getElementById('kf-card');
      kf.style.opacity = kE.toFixed(4);
      kf.style.transform = 'translateY(' + ((1 - kE) * 20 - 4 * subT(t, 0.56, 1.00)).toFixed(2) + 'px) scale(' + (0.95 + 0.05 * kE).toFixed(4) + ')';
      const zoom = 1.0 + 0.015 * subT(t, 0.42, 1.00);
      document.getElementById('kf-img').style.transform = 'scale(' + zoom.toFixed(4) + ')';
      show('match-card', easeOutQuart(subT(t, 0.42, 0.66)), 16);
      // Subtle highlight glow pulse on Segment 2 block
      const glow = 0.14 + 0.08 * (0.5 + 0.5 * Math.sin(t * Math.PI * 5));
      document.getElementById('seg-hit').style.background = 'rgba(143, 212, 164, ' + glow.toFixed(3) + ')';
      show('foot', easeOutCubic(subT(t, 0.50, 0.72)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 4: Agent Exchange — User Prompt -> Live MCP Trace -> Streaming Reply
  //          Carries the EXACT SAME real teal Ledger 7742 slide forward!
  // -----------------------------------------------------------------------
  const agentExchange = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .chat-board {
        width: 1360px; padding: 36px 46px; border-radius: 28px;
        display: flex; flex-direction: column; gap: 22px;
      }
      .msg-row { display: flex; flex-direction: column; gap: 8px; }
      .msg-row.you { align-items: flex-end; }
      .msg-row.agent { align-items: flex-start; }
      .who {
        font-family: var(--mono); font-size: 16px; font-weight: 700;
        letter-spacing: 0.14em; text-transform: uppercase; color: var(--muted);
        padding: 0 6px;
      }
      .bubble {
        max-width: 960px; padding: 20px 28px; border-radius: 22px;
        font-family: var(--body-sans); font-size: 28px; line-height: 1.35; font-weight: 500;
      }
      .bubble.you {
        background: rgba(143, 212, 164, 0.16);
        border: 1.5px solid rgba(143, 212, 164, 0.48);
        color: #f6fbf7; border-bottom-right-radius: 6px;
      }
      .tool-trace {
        position: relative; overflow: hidden; align-self: center;
        display: inline-flex; align-items: center; gap: 14px;
        padding: 12px 24px; border-radius: 999px;
        background: rgba(11, 18, 19, 0.90);
        border: 1.5px solid var(--border-hi);
        font-family: var(--mono); font-size: 18px; font-weight: 600; color: var(--accent-hi);
      }
      .trace-beam {
        position: absolute; inset: 0;
        background: linear-gradient(90deg, transparent, rgba(143, 212, 164, 0.25), transparent);
        width: 45%;
      }
      .trace-dot { width: 10px; height: 10px; border-radius: 50%; background: var(--accent); box-shadow: 0 0 10px var(--accent); }
      .bubble.agent {
        width: 100%; max-width: 1220px;
        background: rgba(255, 255, 255, 0.055);
        border: 1.5px solid var(--border-hi);
        border-bottom-left-radius: 6px;
        display: grid; grid-template-columns: 310px 1fr; gap: 28px; align-items: center;
      }
      .mini-kf {
        width: 310px; border-radius: 14px; overflow: hidden;
        border: 2px solid rgba(143, 212, 164, 0.52);
      }
      .mini-kf img { display: block; width: 100%; height: auto; aspect-ratio: 960 / 600; }
      .ag-copy b { display: block; font-size: 29px; color: #f7fbf8; margin-bottom: 8px; line-height: 1.22; }
      .ag-copy span { display: block; font-size: 23px; color: var(--soft); line-height: 1.38; }
      .ag-meta {
        margin-top: 12px; font-family: var(--mono); font-size: 17px; font-weight: 600; color: var(--amber);
      }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">FOR YOUR AI AGENTS</div>
          <div class="h1">Give your agent eyes, not your drive</div>
        </div>
        <div class="glass chat-board" id="board">
          <div class="msg-row you" id="m-you">
            <div class="who">You</div>
            <div class="bubble you">Find the billing ledger slide from the demo recording.</div>
          </div>
          <div class="tool-trace" id="trace">
            <div class="trace-beam" id="tbeam"></div>
            <span class="trace-dot" id="tdot"></span>
            <span>Everyindex MCP · search &rarr; peek · Segment 2 · read-only</span>
          </div>
          <div class="msg-row agent" id="m-agent">
            <div class="who">Your agent</div>
            <div class="bubble agent">
              <div class="mini-kf"><img src="${kfUri}" alt="Inline Segment 2 ledger keyframe"></div>
              <div class="ag-copy">
                <b id="ag-h">Matched Segment 2 (0:15 – 0:30) of product_demo_clip.mp4</b>
                <span id="ag-s"></span>
                <div class="ag-meta" id="ag-m">1 bounded OCR excerpt · 1 preview frame · 0 files modified</div>
              </div>
            </div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('Your agent receives bounded excerpts and frames — never <strong>full drive access</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', 0.35 + 0.65 * easeOutCubic(subT(t, 0.00, 0.14)), 10);
      show('board', 0.35 + 0.65 * easeOutQuart(subT(t, 0.00, 0.16)), 12);
      show('m-you', 0.30 + 0.70 * easeOutQuart(subT(t, 0.02, 0.24)), 14);
      show('trace', 0.35 + 0.65 * easeOutCubic(subT(t, 0.06, 0.28)), 8);
      // Continuous glowing beam sweeping across the read-only MCP trace pill
      const beamP = ((t * 1.9) % 1) * 160 - 45;
      document.getElementById('tbeam').style.left = beamP.toFixed(1) + '%';
      document.getElementById('tdot').style.opacity = (0.55 + 0.45 * Math.sin(t * Math.PI * 10)).toFixed(3);
      // Carry the teal Ledger thumbnail visibly across the Scene 3 -> Scene 4 drift handoff, then stream reply text
      show('m-agent', 0.68 + 0.32 * easeOutQuart(subT(t, 0.00, 0.20)), 10);
      const replyFull = 'The slide shows Aurora Billing Ledger 7742 · Verified Financial Snapshot (peeked at 0:22.5).';
      document.getElementById('ag-s').textContent = typed(replyFull, subT(t, 0.28, 0.76));
      fadeEl('ag-m', easeOutCubic(subT(t, 0.66, 0.86)));
      show('foot', easeOutCubic(subT(t, 0.45, 0.68)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 5: Privacy Layers — Honest ADR-0006 Boundary + Live Blocked-Write Pulses
  // -----------------------------------------------------------------------
  const CORE_W = 440, CORE_H = 148, SIDE = 42, TOP = 64, BOT = 22, GAP = 122, OUT_W = 500;
  const layList = [
    'Never copied, moved, or edited',
    'Indexed locally in SQLite',
    'Optional separate catalog for financials',
  ];
  const nL = layList.length;
  const stackW = CORE_W + 2 * SIDE * nL;
  const stackH = CORE_H + (TOP + BOT) * nL;
  const totalW = stackW + GAP + OUT_W;
  const x0 = SIDE * nL, y0 = TOP * nL;
  const cx = x0 + CORE_W / 2, cyL = y0 + CORE_H / 2;
  const strokeA = [0.68, 0.50, 0.36];
  const fillA = [0.16, 0.11, 0.08];

  const layerEls = layList
    .map((label, k) => {
      const i = k + 1;
      const left = x0 - SIDE * i;
      const top = y0 - TOP * i;
      const w = CORE_W + 2 * SIDE * i;
      const h = CORE_H + (TOP + BOT) * i;
      const rad = 32 + 12 * i;
      return `
        <div class="ly" id="ly${k}" style="left:${left}px;top:${top}px;width:${w}px;height:${h}px;border-radius:${rad}px;border-color:rgba(143,212,164,${strokeA[k]});background:rgba(143,212,164,${fillA[k]});z-index:${10 - i};transform-origin:${cx - left}px ${cyL - top}px;"></div>
        <div class="lb" id="lb${k}" style="left:${left}px;top:${top}px;width:${w}px;height:${TOP}px;z-index:20;">${esc(label)}</div>`;
    })
    .join('');

  const chkSvg = '<svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5 L10 17.5 L19 7"/></svg>';
  const xSvg = '<svg viewBox="0 0 24 24" width="24" height="24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round"><path d="M6.5 6.5 L17.5 17.5 M17.5 6.5 L6.5 17.5"/></svg>';
  const barrierY = (stackH / 2).toFixed(1);

  const privacyLayers = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .ly-stage { position: relative; width: ${totalW}px; height: ${stackH}px; }
      .ly-stage > svg { position: absolute; inset: 0; z-index: 15; pointer-events: none; overflow: visible; }
      .ly { position: absolute; border: 2px solid; backdrop-filter: blur(8px); }
      .lb {
        position: absolute; display: flex; align-items: center; justify-content: center;
        font-family: var(--body-sans); font-size: 21px; font-weight: 600; color: #dcf0e2;
      }
      .core-box {
        position: absolute; left: ${x0}px; top: ${y0}px; width: ${CORE_W}px; height: ${CORE_H}px;
        z-index: 25; border-radius: 22px; border-color: var(--border-hi);
        display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center;
        padding: 0 24px; background: var(--card-hi);
      }
      .core-box b { font-size: 38px; font-weight: 700; color: var(--ink); }
      .core-box span { font-family: var(--body-sans); font-size: 21px; color: var(--soft); margin-top: 6px; }
      .out-card {
        position: absolute; left: ${stackW + GAP}px; top: ${(stackH / 2 - 202).toFixed(1)}px;
        width: ${OUT_W}px; padding: 26px 32px; border-radius: 24px; z-index: 25;
        display: flex; flex-direction: column; gap: 15px;
      }
      .out-note {
        font-family: var(--body-sans); font-size: 18px; line-height: 1.35;
        color: var(--amber); padding-top: 8px; border-top: 1px solid var(--border);
      }
      .out-title { font-size: 30px; font-weight: 700; color: var(--ink); }
      .og { display: flex; flex-direction: column; gap: 10px; }
      .oh {
        font-family: var(--mono); font-size: 15px; font-weight: 700;
        letter-spacing: 0.14em; text-transform: uppercase; color: var(--muted);
      }
      .ol { display: flex; align-items: center; gap: 12px; font-family: var(--body-sans); font-size: 22px; font-weight: 500; }
      .ol.ok { color: #dcf3e4; }
      .ol.ok svg { color: var(--accent); flex-shrink: 0; }
      .ol.no { color: #f0c8c2; }
      .ol.no svg { color: #e88477; flex-shrink: 0; }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">READ-ONLY BY DESIGN</div>
          <div class="h1">Your files stay untouched behind layers</div>
        </div>
        <div class="ly-stage">
          ${layerEls}
          <div class="glass core-box" id="core">
            <b>Your files</b>
            <span>Stay right where they live</span>
          </div>
          <svg width="${totalW}" height="${stackH}" viewBox="0 0 ${totalW} ${stackH}">
            <path id="barline" d="M${stackW + GAP},${barrierY} L${stackW + 6},${barrierY}" stroke="rgba(232,132,119,0.82)" stroke-width="3.2" stroke-dasharray="10 10" stroke-linecap="round" fill="none"/>
            <line id="barstop" x1="${stackW + 4}" y1="${Number(barrierY) - 24}" x2="${stackW + 4}" y2="${Number(barrierY) + 24}" stroke="#e88477" stroke-width="4.2" stroke-linecap="round" opacity="0"/>
            <circle id="barpulse" cx="${stackW + GAP}" cy="${barrierY}" r="6" fill="#e88477" opacity="0"/>
          </svg>
          <div class="glass out-card" id="out">
            <div class="out-title">Connected Agents</div>
            <div class="og">
              <div class="oh">MCP returns bounded results</div>
              <div class="ol ok">${chkSvg}<span>Short search excerpts</span></div>
              <div class="ol ok">${chkSvg}<span>Bounded preview frames</span></div>
            </div>
            <div class="og">
              <div class="oh">Blocked</div>
              <div class="ol no">${xSvg}<span>Edit, move, or delete files</span></div>
            </div>
            <div class="out-note">Cloud agents receive returned tool results — prefer local or private models.</div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('Indexing stays local. <strong>Your files stay untouched</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', 0.35 + 0.65 * easeOutCubic(subT(t, 0.00, 0.14)), 10);
      show('core', 0.35 + 0.65 * easeOutQuart(subT(t, 0.00, 0.18)), 12);
      const lw = [[0.10,0.28],[0.20,0.38],[0.30,0.48]];
      for (let i = 0; i < 3; i++) {
        const e = easeOutQuart(subT(t, lw[i][0], lw[i][1]));
        const breathe = 1.0 + 0.010 * Math.sin((t * 4.5 - i * 0.7) * Math.PI);
        const ly = document.getElementById('ly' + i);
        ly.style.opacity = e.toFixed(4);
        ly.style.transform = 'scale(' + ((0.90 + 0.10 * e) * (t > lw[i][1] ? breathe : 1)).toFixed(4) + ')';
        fadeEl('lb' + i, easeOutCubic(subT(t, lw[i][0] + 0.04, lw[i][1] + 0.04)));
      }
      show('out', easeOutQuart(subT(t, 0.44, 0.62)), 14);
      const barE = easeInOutCubic(subT(t, 0.52, 0.68));
      const bl = document.getElementById('barline');
      bl.style.opacity = barE.toFixed(4);
      bl.style.strokeDashoffset = (t * 140).toFixed(1);
      fadeEl('barstop', easeOutCubic(subT(t, 0.62, 0.74)));
      // Blocked write packet travels toward the barrier and stops cleanly at the red bar
      const bp = document.getElementById('barpulse');
      const pCycle = ((t - 0.60) * 2.2) % 1;
      if (t > 0.60 && pCycle >= 0) {
        const x = ${stackW + GAP} - pCycle * ${GAP - 10};
        bp.setAttribute('cx', x.toFixed(1));
        bp.setAttribute('opacity', (Math.sin(pCycle * Math.PI) * 0.92).toFixed(3));
      } else {
        bp.setAttribute('opacity', '0');
      }
      show('foot', easeOutCubic(subT(t, 0.58, 0.76)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 6: Connected World — Living Elliptical Orbit + Traveling Light Orb
  // -----------------------------------------------------------------------
  const OW = 1720, OH = 520, ocx = OW / 2, ocy = OH / 2, rx = 640, ry = 186;
  const orbitNodes = [
    { deg: -146, label: 'Local folders', note: 'Docs, PDFs, photos, video' },
    { deg: -34, label: 'Mac apps', note: 'Notes, Mail, Messages, Memos' },
    { deg: 18, label: 'Connected apps', note: 'Gmail, Drive, Linear, Plaid' },
    { deg: 90, label: 'Your devices', note: 'Search across Tailnet peers' },
    { deg: 162, label: 'AI agents', note: 'Codex, Claude, Raycast, MCP' },
  ];
  const nodeSpots = orbitNodes.map((n) => {
    const a = (n.deg * Math.PI) / 180;
    return [Number((ocx + Math.cos(a) * rx).toFixed(1)), Number((ocy + Math.sin(a) * ry).toFixed(1))];
  });
  const iw = 368, ih = 102;

  const connectedWorld = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .orb-stage { position: relative; width: ${OW}px; height: ${OH}px; }
      .orb-stage svg { position: absolute; inset: 0; z-index: 1; overflow: visible; }
      .orb-ctr {
        position: absolute; left: ${ocx - 196}px; top: ${ocy - 82}px; width: 392px; height: 164px;
        z-index: 3; border-radius: 24px; border-color: var(--border-hi); background: var(--card-hi);
        display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center;
      }
      .orb-ctr b { font-size: 42px; font-weight: 700; color: var(--ink); letter-spacing: -0.025em; }
      .orb-ctr span { font-family: var(--body-sans); font-size: 21px; color: var(--accent-hi); margin-top: 6px; }
      .orb-it {
        position: absolute; width: ${iw}px; height: ${ih}px; z-index: 3;
        border-radius: 20px; padding: 0 22px;
        display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center;
      }
      .orb-it b { font-size: 28px; font-weight: 700; color: var(--ink); line-height: 1.15; }
      .orb-it span { font-family: var(--body-sans); font-size: 19px; color: var(--soft); margin-top: 4px; }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">EVERYTHING CONNECTED</div>
          <div class="h1">Every place your work lives, in one index</div>
        </div>
        <div class="orb-stage">
          <svg width="${OW}" height="${OH}" viewBox="0 0 ${OW} ${OH}">
            <defs>
              <radialGradient id="orbGlow" cx="50%" cy="50%" r="50%">
                <stop offset="0%" stop-color="#f0c975" stop-opacity="1"/>
                <stop offset="45%" stop-color="#8fd4a4" stop-opacity="0.7"/>
                <stop offset="100%" stop-color="#8fd4a4" stop-opacity="0"/>
              </radialGradient>
            </defs>
            <path id="oring" d="M${ocx - rx},${ocy} A${rx},${ry} 0 1 1 ${ocx + rx},${ocy} A${rx},${ry} 0 1 1 ${ocx - rx},${ocy}" fill="none" stroke="var(--accent)" stroke-opacity="0.68" stroke-width="3" stroke-linecap="round"/>
            ${nodeSpots.map(([x, y], i) => `<circle id="odot${i}" cx="${x}" cy="${y}" r="8" fill="#e8f8ed" stroke="var(--accent)" stroke-width="2.6" opacity="0"/>`).join('')}
            <circle id="pulseA" cx="${ocx}" cy="${ocy}" r="22" fill="url(#orbGlow)" opacity="0"/>
            <circle id="pulseB" cx="${ocx}" cy="${ocy}" r="16" fill="url(#orbGlow)" opacity="0"/>
          </svg>
          <div class="glass orb-ctr" id="octr">
            <b>Everyindex</b>
            <span>One private local catalog</span>
          </div>
          ${orbitNodes
            .map(
              (n, i) => `
            <div class="glass orb-it" id="oit${i}" style="left:${(nodeSpots[i][0] - iw / 2).toFixed(1)}px;top:${(nodeSpots[i][1] - ih / 2).toFixed(1)}px;">
              <b>${esc(n.label)}</b>
              <span>${esc(n.note)}</span>
            </div>`,
            )
            .join('')}
        </div>
        <div class="foot" id="foot">${richText('Works on macOS and Linux, even when you are <strong>offline</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', 0.35 + 0.65 * easeOutCubic(subT(t, 0.00, 0.14)), 10);
      const cE = 0.35 + 0.65 * easeOutQuart(subT(t, 0.00, 0.18));
      const ctr = document.getElementById('octr');
      ctr.style.opacity = cE.toFixed(4);
      ctr.style.transform = 'scale(' + (0.93 + 0.07 * cE + 0.012 * Math.sin(t * Math.PI * 3)).toFixed(4) + ')';
      drawPath('oring', easeInOutCubic(subT(t, 0.06, 0.36)));
      const nw = [[0.14,0.32],[0.22,0.40],[0.30,0.48],[0.38,0.56],[0.46,0.64]];
      const nodeDegs = [-146, -34, 18, 90, 162];
      // Continuous orbiting light pulses around the ellipse illuminating each node as they pass
      const ring = document.getElementById('oring');
      const rLen = ring.getTotalLength();
      const orbAlpha = easeOutCubic(subT(t, 0.32, 0.44));
      const pA = ring.getPointAtLength(((t * 1.15) % 1) * rLen);
      const pB = ring.getPointAtLength((((t * 1.15) + 0.5) % 1) * rLen);
      const elA = document.getElementById('pulseA');
      const elB = document.getElementById('pulseB');
      elA.setAttribute('cx', pA.x.toFixed(1)); elA.setAttribute('cy', pA.y.toFixed(1)); elA.setAttribute('opacity', (orbAlpha * 0.95).toFixed(3));
      elB.setAttribute('cx', pB.x.toFixed(1)); elB.setAttribute('cy', pB.y.toFixed(1)); elB.setAttribute('opacity', (orbAlpha * 0.72).toFixed(3));

      const curAngleDeg = Math.atan2((pA.y - ${ocy}) / ${ry}, (pA.x - ${ocx}) / ${rx}) * 180 / Math.PI;
      for (let i = 0; i < 5; i++) {
        fadeEl('odot' + i, easeOutCubic(subT(t, nw[i][0], nw[i][0] + 0.10)));
        const e = easeOutQuart(subT(t, nw[i][0] + 0.02, nw[i][1]));
        const card = document.getElementById('oit' + i);
        let dAng = Math.abs(curAngleDeg - nodeDegs[i]);
        if (dAng > 180) dAng = 360 - dAng;
        const glow = orbAlpha * Math.max(0, 1 - dAng / 48);
        card.style.opacity = e.toFixed(4);
        card.style.transform = 'translateY(' + ((1 - e) * 12).toFixed(2) + 'px) scale(' + (1 + glow * 0.04).toFixed(4) + ')';
        card.style.borderColor = glow > 0.15 ? 'rgba(240, 201, 117, ' + (0.35 + glow * 0.55).toFixed(3) + ')' : 'rgba(210, 236, 220, 0.22)';
      }
      show('foot', easeOutCubic(subT(t, 0.52, 0.70)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 7: Outro — Sunlit First-Light Closing Card (Day Horizon)
  // -----------------------------------------------------------------------
  const outro = sceneShell({
    bgUri: bgDayUri,
    day: true,
    extraCss: `
      .outro-card {
        width: 1180px; padding: 64px 76px 58px;
        text-align: center;
        display: flex; flex-direction: column; align-items: center; gap: 20px;
        box-shadow: 0 14px 34px rgba(24, 48, 34, 0.12);
      }
      .o-brand {
        font-family: var(--mono); font-size: 17px; font-weight: 700;
        letter-spacing: 0.22em; color: #2f6342; text-transform: uppercase;
      }
      .o-title {
        font-size: 62px; font-weight: 700; letter-spacing: -0.035em; line-height: 1.06;
        color: #122017; text-wrap: balance;
      }
      .o-sub {
        font-family: var(--body-sans); font-size: 27px; color: #364c40;
        line-height: 1.4; max-width: 740px; text-wrap: balance;
      }
      .cta-pill {
        margin-top: 12px;
        display: inline-flex; align-items: center;
        font-family: var(--mono); font-size: 25px; font-weight: 600;
        color: #f4faf6; background: #16261d;
        padding: 16px 38px; border-radius: 999px;
        box-shadow: 0 16px 40px rgba(20, 42, 29, 0.24);
      }
      .cta-pill span.p { color: #8fd4a4; margin-right: 12px; }
      .cta-cur {
        display: inline-block; width: 3px; height: 24px; margin-left: 8px;
        background: #8fd4a4; border-radius: 2px;
      }
    `,
    body: `
      <div class="sc centered">
        <div class="glass outro-card" id="ocard">
          ${MARK_SVG_LIGHT}
          <div class="o-brand">EVERYINDEX</div>
          <div class="o-title" id="otitle">Find it the way you remember it.</div>
          <div class="o-sub" id="osub">Local, private, read-only search for macOS, Linux, and your AI agents.</div>
          <div class="cta-pill" id="octa"><span class="p">$</span><span>eidx setup</span><span class="cta-cur" id="ocur"></span></div>
        </div>
      </div>
    `,
    script: `
      // Visibly present right from t=0 so the 48f sunrise inhales the real closing card smoothly!
      const cE = 0.40 + 0.60 * easeOutQuart(subT(t, 0.00, 0.30));
      const oc = document.getElementById('ocard');
      oc.style.opacity = cE.toFixed(4);
      oc.style.transform = 'translateY(' + ((1 - cE) * 18 - t * 6).toFixed(2) + 'px) scale(' + (0.98 + 0.02 * cE + 0.010 * t).toFixed(4) + ')';
      show('otitle', 0.45 + 0.55 * easeOutQuart(subT(t, 0.04, 0.34)), 10);
      show('osub', 0.30 + 0.70 * easeOutCubic(subT(t, 0.10, 0.44)), 10);
      show('octa', 0.25 + 0.75 * easeOutQuart(subT(t, 0.16, 0.50)), 8);
      document.getElementById('ocur').style.opacity = (0.3 + 0.7 * (0.5 + 0.5 * Math.sin(t * Math.PI * 12))).toFixed(3);
    `,
  });

  // Clean matching editorial poster (floating hero card on locked twilight horizon)
  const poster = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .poster-card {
        width: 1200px; padding: 70px 84px 64px;
        text-align: center;
        display: flex; flex-direction: column; align-items: center; gap: 22px;
        border-color: rgba(143, 212, 164, 0.34);
      }
      .p-ey {
        font-family: var(--mono); font-size: 18px; font-weight: 700;
        letter-spacing: 0.22em; color: var(--accent); text-transform: uppercase;
      }
      .p-title {
        font-size: 68px; font-weight: 700; letter-spacing: -0.04em; line-height: 1.06;
        color: #f8fbf9; text-wrap: balance;
      }
      .p-sub {
        font-family: var(--body-sans); font-size: 28px; color: var(--soft);
        line-height: 1.4; max-width: 780px; text-wrap: balance;
      }
      .p-chips { display: flex; gap: 14px; margin-top: 10px; }
      .p-chip {
        font-family: var(--mono); font-size: 17px; font-weight: 600;
        padding: 10px 20px; border-radius: 999px;
        background: rgba(143, 212, 164, 0.13); border: 1px solid rgba(143, 212, 164, 0.40);
        color: var(--accent-hi);
      }
    `,
    body: `
      <div class="sc centered">
        <div class="glass poster-card">
          ${MARK_SVG_DARK}
          <div class="p-ey">EVERYINDEX V${esc(evidence.version)} · PRODUCT FILM</div>
          <div class="p-title">Find anything you already have.</div>
          <div class="p-sub">Files, recordings, apps, and AI agents — one private local index.</div>
          <div class="p-chips">
            <span class="p-chip">Read-only · 0 files modified</span>
            <span class="p-chip">7 chapters · ${Math.round(plan.durationSec)}s</span>
            <span class="p-chip">macOS &amp; Linux</span>
          </div>
        </div>
      </div>
    `,
    script: '',
  });

  return {
    scenes: {
      intro,
      'everyday-search': everydaySearch,
      'optical-proof': opticalProof,
      'agent-exchange': agentExchange,
      'privacy-layers': privacyLayers,
      'connected-world': connectedWorld,
      outro,
    },
    poster,
  };
}

// =========================================================================
// 4. Locked-Backdrop Live Overlapping Transition Compositor
//    Composites outgoing settled fgA directly over incoming LIVE advancing
//    entrance frames (fgB updated per frame) with zero dead DOM and zero blank sky!
// =========================================================================
function buildCompositorHtml(bgNightUri, bgDayUri) {
  return `<!doctype html><html><head><meta charset="utf-8"><style>
    * { box-sizing: border-box; margin: 0; padding: 0; }
    html, body { width: 1920px; height: 1080px; overflow: hidden; background: #070e12; position: relative; }
    .layer { position: absolute; inset: 0; width: 1920px; height: 1080px; }
    #skyNight { background: url("${bgNightUri}") center/cover no-repeat; opacity: 1; }
    #skyDay   { background: url("${bgDayUri}") center/cover no-repeat; opacity: 0; }
    #sunGlow  {
      background: radial-gradient(ellipse 92% 72% at 50% 76%, rgba(255, 224, 158, 0.48) 0%, rgba(242, 208, 138, 0.18) 46%, transparent 76%);
      mix-blend-mode: screen; opacity: 0; pointer-events: none;
    }
    #sageMist {
      background: radial-gradient(ellipse 68% 48% at 50% 52%, rgba(143, 212, 164, 0.22) 0%, rgba(143, 212, 164, 0.06) 54%, transparent 78%);
      mix-blend-mode: screen; opacity: 0; pointer-events: none;
    }
    img.plate { position: absolute; inset: 0; width: 1920px; height: 1080px; display: block; opacity: 0; pointer-events: none; }
    canvas.layer { opacity: 0; }
  </style></head><body>
    <div id="skyNight" class="layer"></div>
    <div id="skyDay" class="layer"></div>
    <div id="sunGlow" class="layer"></div>
    <div id="sageMist" class="layer"></div>
    <img id="imgA" class="plate" alt="">
    <img id="imgB" class="plate" alt="">
    <canvas id="fgA" class="layer" width="1920" height="1080"></canvas>
    <canvas id="fgB" class="layer" width="1920" height="1080"></canvas>
  <script>
    function clamp(x, a, b) { return Math.max(a, Math.min(b, x)); }
    function sub(t, a, b) { return clamp((t - a) / Math.max(1e-5, b - a), 0, 1); }
    function sine(x) { return 0.5 - 0.5 * Math.cos(Math.PI * clamp(x, 0, 1)); }
    function easeOut(x) { return 1 - Math.pow(1 - clamp(x, 0, 1), 3); }

    const SKY = { night: null, day: null };
    const scratch = document.createElement('canvas');
    scratch.width = 1920; scratch.height = 1080;
    const scratchCtx = scratch.getContext('2d', { willReadFrequently: true });

    function pixelsOf(el) {
      scratchCtx.clearRect(0, 0, 1920, 1080);
      scratchCtx.drawImage(el, 0, 0, 1920, 1080);
      return scratchCtx.getImageData(0, 0, 1920, 1080);
    }
    window.__initSkies = async function() {
      for (const [k, u] of [['night', '${bgNightUri}'], ['day', '${bgDayUri}']]) {
        const im = new Image(); im.src = u; await im.decode();
        SKY[k] = pixelsOf(im);
      }
    };
    function buildFg(canvasId, imgEl, skyKey) {
      const d = pixelsOf(imgEl), s = SKY[skyKey].data, o = d.data;
      const gain = skyKey === 'day' ? 12 : 24;
      let nonZero = 0;
      for (let i = 0; i < o.length; i += 4) {
        const dr = Math.abs(o[i] - s[i]);
        const dg = Math.abs(o[i + 1] - s[i + 1]);
        const db = Math.abs(o[i + 2] - s[i + 2]);
        const diff = dr > dg ? (dr > db ? dr : db) : (dg > db ? dg : db);
        const a = diff <= 2 ? 0 : diff * gain;
        o[i + 3] = a > 255 ? 255 : a;
        if (diff > 6) nonZero++;
      }
      document.getElementById(canvasId).getContext('2d').putImageData(d, 0, 0);
      return nonZero;
    }
    window.__loadA = async function(aUri, skyA) {
      const el = document.getElementById('imgA');
      el.src = aUri;
      await el.decode();
      return buildFg('fgA', el, skyA || 'night');
    };
    window.__loadB = async function(bUri, skyB) {
      const el = document.getElementById('imgB');
      el.src = bUri;
      await el.decode();
      return buildFg('fgB', el, skyB || 'night');
    };
    window.__render = function(kind, k, total, opts) {
      opts = opts || {};
      // At k = total - 1, p = 1.0 so incoming fgB hands off seamlessly to frame total of next scene.
      const p = total > 1 ? (k + 1) / total : 1;
      const ids = ['fgA','fgB','skyDay','sunGlow','sageMist'];
      ids.forEach((id) => {
        const el = document.getElementById(id);
        el.style.opacity = '0';
        el.style.transform = '';
        el.style.clipPath = '';
      });
      document.getElementById('skyNight').style.opacity = '1';

      if (kind === 'breath') {
        // Overlapping breath: fgA exhales 0.00..0.58 while live fgB inhales 0.24..1.00 (never blank sky!)
        const outE = 1 - sine(sub(p, 0.00, 0.58));
        const inE  = sine(sub(p, 0.24, 1.00));
        const mist = Math.sin(p * Math.PI) * 0.62;
        document.getElementById('fgA').style.opacity = outE.toFixed(4);
        document.getElementById('fgB').style.opacity = inE.toFixed(4);
        document.getElementById('sageMist').style.opacity = mist.toFixed(4);
      } else if (kind === 'iris') {
        // Iris opens from the matched result card focal point directly onto live fgB
        const ox = opts.x ?? 960, oy = opts.y ?? 540;
        const maxR = Math.hypot(Math.max(ox, 1920 - ox), Math.max(oy, 1080 - oy)) + 40;
        const outE = 1 - sine(sub(p, 0.05, 0.62));
        const inP  = easeOut(sub(p, 0.14, 1.00));
        document.getElementById('fgA').style.opacity = outE.toFixed(4);
        const fgB = document.getElementById('fgB');
        fgB.style.opacity = (inP > 0 ? 1 : 0).toFixed(4);
        fgB.style.clipPath = 'circle(' + (inP * maxR).toFixed(1) + 'px at ' + ox + 'px ' + oy + 'px)';
      } else if (kind === 'drift') {
        // Smooth horizontal foreground glide carrying the teal Ledger card into the agent reply
        const outP = sine(sub(p, 0.00, 0.60));
        const inP  = easeOut(sub(p, 0.22, 1.00));
        const fgA = document.getElementById('fgA');
        const fgB = document.getElementById('fgB');
        fgA.style.opacity = (1 - outP).toFixed(4);
        fgA.style.transform = 'translateX(' + (-outP * 58).toFixed(2) + 'px)';
        fgB.style.opacity = inP.toFixed(4);
        fgB.style.transform = 'translateX(' + ((1 - inP) * 58).toFixed(2) + 'px)';
      } else if (kind === 'handoff') {
        const outE = 1 - sine(sub(p, 0.00, 0.58));
        const inE  = sine(sub(p, 0.24, 1.00));
        const fgA = document.getElementById('fgA');
        const fgB = document.getElementById('fgB');
        fgA.style.opacity = outE.toFixed(4);
        fgA.style.transform = 'translateY(' + (-(1 - outE) * 20).toFixed(2) + 'px)';
        fgB.style.opacity = inE.toFixed(4);
        fgB.style.transform = 'translateY(' + ((1 - inE) * 20).toFixed(2) + 'px)';
      } else if (kind === 'sunrise') {
        // Relight pixel-locked horizon night->day while live daylight outro inhales visibly before midpoint
        const fgOut = 1 - sine(sub(p, 0.00, 0.36));
        const dayE  = sine(sub(p, 0.14, 0.74));
        const sunE  = Math.sin(sub(p, 0.16, 0.86) * Math.PI);
        const fgIn  = easeOut(sub(p, 0.34, 1.00));
        document.getElementById('fgA').style.opacity = fgOut.toFixed(4);
        document.getElementById('skyDay').style.opacity = dayE.toFixed(4);
        document.getElementById('sunGlow').style.opacity = (sunE * 0.85).toFixed(4);
        const fgB = document.getElementById('fgB');
        fgB.style.opacity = fgIn.toFixed(4);
        fgB.style.transform = 'translateY(' + ((1 - fgIn) * 20).toFixed(2) + 'px)';
      } else if (kind === 'fadeout-day') {
        document.getElementById('skyNight').style.opacity = '0';
        document.getElementById('skyDay').style.opacity = '1';
        const outE = 1 - sine(p);
        document.getElementById('fgA').style.opacity = outE.toFixed(4);
      }
    };
  </script></body></html>`;
}

function pngUri(filePath) {
  return `data:image/png;base64,${fs.readFileSync(filePath).toString('base64')}`;
}

function chapterRanges(plan) {
  return plan.scenes.map((s, i) => {
    const startFrame = s.bodyStartFrame;
    const endFrame = i + 1 < plan.scenes.length ? plan.scenes[i + 1].bodyStartFrame : plan.totalFrames;
    return {
      scene: s,
      startFrame,
      endFrame,
      startSec: Number((startFrame / plan.fps).toFixed(3)),
      endSec: Number((endFrame / plan.fps).toFixed(3)),
    };
  });
}

function writeFfmetadata(plan, outPath) {
  const lines = [';FFMETADATA1', `title=${plan.title}`, 'artist=Everyindex'];
  for (const ch of chapterRanges(plan)) {
    const startMs = Math.round((ch.startFrame / plan.fps) * 1000);
    const endMs = Math.round((ch.endFrame / plan.fps) * 1000);
    lines.push('[CHAPTER]', 'TIMEBASE=1/1000', `START=${startMs}`, `END=${endMs}`, `title=${ch.scene.chapter}`);
  }
  fs.writeFileSync(outPath, lines.join('\n') + '\n');
}

async function main() {
  const evidencePath = path.join(ASSETS_DIR, 'evidence.json');
  if (!fs.existsSync(evidencePath)) {
    throw new Error('Missing guides/video/assets/evidence.json — run `node guides/src/capture.mjs` first');
  }
  const evidence = JSON.parse(fs.readFileSync(evidencePath, 'utf8'));
  if (evidence.keyframe?.timestamp_ms !== 22500) {
    throw new Error(`Expected Segment 2 ledger keyframe @ 22500ms in evidence.json, got ${evidence.keyframe?.timestamp_ms}`);
  }

  fs.rmSync(WORK_DIR, { recursive: true, force: true });
  fs.mkdirSync(WORK_DIR, { recursive: true });
  fs.mkdirSync(OUT_DIR, { recursive: true });
  const segDir = path.join(WORK_DIR, 'segs');
  fs.mkdirSync(segDir, { recursive: true });

  console.log('[1/6] Building 7-chapter live-motion timeline and -16.0 LUFS musical soundtrack ...');
  const plan = buildTimelineAndAudio();
  console.log(
    `  total=${plan.totalFrames} frames (${plan.durationSec}s @ ${plan.fps} fps, staticHolds=0), ` +
    `LUFS=${plan.loudness.integratedLufs}, LRA=${plan.loudness.lraLu}, TP=${plan.loudness.truePeakDbtp} dBTP`,
  );

  console.log('[2/6] Rendering locked horizons, poster, 100% live 30fps scenes & overlapping transitions in Ardia ...');
  const browser = await launchArdia();
  console.log(`  browser: ${browser.executable}`);

  const segFiles = [];
  const frameDirs = {};
  const settledPngs = {};
  const midAnimPngs = {};
  const midTransPngs = {};

  try {
    const anchor = await browser.newPage();

    // Pre-render exact pixel-locked Night & Day horizon PNGs once.
    const bgNightPath = path.join(WORK_DIR, 'bg-night.png');
    const bgDayPath = path.join(WORK_DIR, 'bg-day.png');
    for (const [mode, outP] of [['night', bgNightPath], ['day', bgDayPath]]) {
      const p = await browser.newPage();
      const htmlF = path.join(WORK_DIR, `bg-${mode}.html`);
      fs.writeFileSync(htmlF, backdropHtml(mode));
      await p.setViewport(W, H, 1);
      await p.goto(htmlF, { settleMs: 60 });
      await p.screenshot(outP, W, H);
      await p.close();
    }
    const bgNightSha = sha256File(bgNightPath);
    const bgDaySha = sha256File(bgDayPath);
    const bgNightUri = pngUri(bgNightPath);
    const bgDayUri = pngUri(bgDayPath);

    const built = buildSceneHtmls(evidence, plan, bgNightUri, bgDayUri);

    // Render poster.png
    {
      const p = await browser.newPage();
      const pf = path.join(WORK_DIR, 'poster.html');
      fs.writeFileSync(pf, built.poster);
      await p.setViewport(W, H, 1);
      await p.goto(pf, { settleMs: 80 });
      if (p.errors.length) throw new Error(`Poster JS errors: ${p.errors.join('; ')}`);
      await p.screenshot(path.join(OUT_DIR, 'poster.png'), W, H);
      await p.close();
      console.log('  wrote out/poster.png');
    }

    // Render ALL live frames of every scene (100% live 30fps motion, zero static holds).
    const sceneBodyMp4 = {};
    for (const s of plan.scenes) {
      const html = built.scenes[s.id];
      const sceneFile = path.join(WORK_DIR, `scene-${s.id}.html`);
      fs.writeFileSync(sceneFile, html);

      const frameDir = path.join(WORK_DIR, `frames-${s.id}`);
      fs.mkdirSync(frameDir, { recursive: true });
      frameDirs[s.id] = frameDir;

      const page = await browser.newPage();
      await page.setViewport(W, H, 1);
      await page.goto(sceneFile, { settleMs: 70 });

      // Safe-margin geometry QA (enforces >=140px bottom safe zone clear of native <video> controls!)
      for (const probeT of [0.5, 1.0]) {
        const geom = await page.eval(`(() => {
          window.setProgress(${probeT});
          const sc = document.querySelector('.sc');
          const kids = [...sc.children].map((el) => el.getBoundingClientRect());
          const minTop = Math.min(...kids.map((r) => r.top));
          const maxBottom = Math.max(...kids.map((r) => r.bottom));
          const minLeft = Math.min(...kids.map((r) => r.left));
          const maxRight = Math.max(...kids.map((r) => r.right));
          return {
            minTop: Math.round(minTop), maxBottom: Math.round(maxBottom),
            minLeft: Math.round(minLeft), maxRight: Math.round(maxRight),
            ok: minTop >= 28 && maxBottom <= 940 && minLeft >= 24 && maxRight <= 1896,
          };
        })()`);
        if (!geom.ok) {
          throw new Error(`Scene ${s.id} geometry out of safe bounds at t=${probeT}: ${JSON.stringify(geom)}`);
        }
      }

      const t0 = performance.now();
      for (let f = 0; f < s.animFrames; f++) {
        const prog = s.animFrames > 1 ? f / (s.animFrames - 1) : 1;
        await page.eval(`(async () => {
          window.setProgress(${prog.toFixed(6)});
          await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
        })()`);
        const fp = path.join(frameDir, `f-${String(f).padStart(4, '0')}.png`);
        await page.screenshot(fp, W, H);
      }
      if (page.errors.length) throw new Error(`Scene ${s.id} JS errors: ${page.errors.join('; ')}`);
      await page.close();

      // Anti-blank check on f-0000.png
      const f0Sha = sha256File(path.join(frameDir, 'f-0000.png'));
      const bareSha = s.sky === 'day' ? bgDaySha : bgNightSha;
      if (f0Sha === bareSha) {
        throw new Error(`Scene ${s.id} f-0000.png is byte-identical to bare ${s.sky} backdrop!`);
      }

      midAnimPngs[s.id] = path.join(frameDir, `f-${String(Math.floor(s.animFrames * 0.55)).padStart(4, '0')}.png`);
      settledPngs[s.id] = path.join(frameDir, `f-${String(s.animFrames - 1).padStart(4, '0')}.png`);

      // Encode ONLY the standalone frames starting AFTER the overlapping incoming transition!
      const bodyMp4 = path.join(segDir, `${String(s.index).padStart(2, '0')}-${s.id}-body.mp4`);
      execOrThrow('ffmpeg', [
        '-y', '-v', 'error',
        '-framerate', String(plan.fps),
        '-start_number', String(s.leadInFrames),
        '-i', path.join(frameDir, 'f-%04d.png'),
        '-frames:v', String(s.standaloneAnimFrames),
        '-vf', BT709_VF,
        ...LOSSLESS_ARGS,
        bodyMp4,
      ]);
      sceneBodyMp4[s.id] = bodyMp4;
      const elapsed = ((performance.now() - t0) / 1000).toFixed(1);
      console.log(`  scene ${s.index + 1}/${plan.scenes.length} (${s.id}): ${s.animFrames} live frames (${s.leadInFrames} overlapped in trans + ${s.standaloneAnimFrames} body) (${elapsed}s)`);
    }

    // Render all overlapping locked-backdrop transitions + closing daylight fade in one compositor page.
    const compFile = path.join(WORK_DIR, 'compositor.html');
    fs.writeFileSync(compFile, buildCompositorHtml(bgNightUri, bgDayUri));
    const compPage = await browser.newPage();
    await compPage.setViewport(W, H, 1);
    await compPage.goto(compFile, { settleMs: 80 });
    await compPage.eval('window.__initSkies()');

    for (let i = 0; i < plan.scenes.length; i++) {
      const cur = plan.scenes[i];
      segFiles.push(sceneBodyMp4[cur.id]);

      if (cur.fadeOutFrames > 0) {
        const fDir = path.join(WORK_DIR, `fadeout-${cur.id}`);
        fs.mkdirSync(fDir, { recursive: true });
        await compPage.eval(`window.__loadA(${JSON.stringify(pngUri(settledPngs[cur.id]))}, ${JSON.stringify(cur.sky)})`);
        for (let k = 0; k < cur.fadeOutFrames; k++) {
          await compPage.eval(`(async () => { window.__render('fadeout-day', ${k}, ${cur.fadeOutFrames}); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
          await compPage.screenshot(path.join(fDir, `t-${String(k).padStart(4, '0')}.png`), W, H);
        }
        const fMp4 = path.join(segDir, `${String(i).padStart(2, '0')}-${cur.id}-fadeout.mp4`);
        execOrThrow('ffmpeg', ['-y', '-v', 'error', '-framerate', String(plan.fps), '-i', path.join(fDir, 't-%04d.png'), '-vf', BT709_VF, ...LOSSLESS_ARGS, fMp4]);
        segFiles.push(fMp4);
      }

      if (cur.trans && cur.transFrames > 0 && i + 1 < plan.scenes.length) {
        const nxt = plan.scenes[i + 1];
        const tDir = path.join(WORK_DIR, `trans-${cur.id}-to-${nxt.id}`);
        fs.mkdirSync(tDir, { recursive: true });
        const fgAPx = await compPage.eval(`window.__loadA(${JSON.stringify(pngUri(settledPngs[cur.id]))}, ${JSON.stringify(cur.sky)})`);
        if (fgAPx < 5000) throw new Error(`Transition ${cur.id}->${nxt.id}: outgoing fgA nearly empty (${fgAPx} px)`);
        const optsJson = JSON.stringify(cur.transOrigin || {});
        for (let k = 0; k < cur.transFrames; k++) {
          // Composite against the incoming scene's ACTUAL advancing live frame f-0000..f-(T-1)!
          const bFramePath = path.join(frameDirs[nxt.id], `f-${String(k).padStart(4, '0')}.png`);
          const fgBPx = await compPage.eval(`window.__loadB(${JSON.stringify(pngUri(bFramePath))}, ${JSON.stringify(nxt.sky)})`);
          if (fgBPx < 5000) {
            throw new Error(`Transition ${cur.id}->${nxt.id} frame ${k}: incoming fgB nearly empty (${fgBPx} px)`);
          }
          await compPage.eval(`(async () => { window.__render(${JSON.stringify(cur.trans)}, ${k}, ${cur.transFrames}, ${optsJson}); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
          await compPage.screenshot(path.join(tDir, `t-${String(k).padStart(4, '0')}.png`), W, H);
        }
        const midIdx = Math.floor(cur.transFrames * 0.5);
        const midPath = path.join(tDir, `t-${String(midIdx).padStart(4, '0')}.png`);
        const tailPath = path.join(tDir, `t-${String(cur.transFrames - 1).padStart(4, '0')}.png`);
        const midSha = sha256File(midPath);
        const tailSha = sha256File(tailPath);
        if (midSha === bgNightSha || midSha === bgDaySha) {
          throw new Error(`Transition ${cur.id}->${nxt.id} midpoint frame equals bare backdrop!`);
        }
        if (tailSha === bgNightSha || tailSha === bgDaySha) {
          throw new Error(`Transition ${cur.id}->${nxt.id} tail frame equals bare backdrop!`);
        }
        midTransPngs[`${cur.id}->${nxt.id}`] = midPath;
        const tMp4 = path.join(segDir, `${String(i).padStart(2, '0')}-trans-${cur.trans}.mp4`);
        execOrThrow('ffmpeg', ['-y', '-v', 'error', '-framerate', String(plan.fps), '-i', path.join(tDir, 't-%04d.png'), '-vf', BT709_VF, ...LOSSLESS_ARGS, tMp4]);
        segFiles.push(tMp4);
        console.log(`  transition ${cur.id} -> ${nxt.id} (${cur.trans}, ${cur.transFrames}f, live overlap verified)`);
      }
    }
    if (compPage.errors.length) throw new Error(`Compositor JS errors: ${compPage.errors.join('; ')}`);
    await compPage.close();
    await anchor.close();
  } finally {
    await browser.close();
  }

  console.log('[3/6] Assembling BT.709 1/1/1 H.264 High + -16.0 LUFS musical soundtrack + FFMETADATA1 chapters ...');
  const concatList = path.join(WORK_DIR, 'concat.txt');
  fs.writeFileSync(concatList, segFiles.map((f) => `file '${f.replace(/'/g, "'\\''")}'`).join('\n') + '\n');
  const ffmetaPath = path.join(WORK_DIR, 'chapters.ffmeta');
  writeFfmetadata(plan, ffmetaPath);
  const masterAudio = path.join(VIDEO_DIR, plan.masterAudioRel);
  const finalMp4 = path.join(OUT_DIR, 'everyindex-explainer.mp4');

  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-f', 'concat', '-safe', '0', '-i', concatList,
    '-i', masterAudio,
    '-i', ffmetaPath,
    '-map', '0:v:0', '-map', '1:a:0', '-map_metadata', '2',
    '-vf', BT709_VF,
    '-c:v', 'libx264', '-profile:v', 'high', '-level', '4.1', '-preset', 'medium', '-crf', '18',
    '-g', '360', '-keyint_min', '30', '-pix_fmt', 'yuv420p', '-fps_mode', 'cfr', '-r', String(plan.fps),
    '-x264-params', 'sar=1:1:colorprim=bt709:transfer=bt709:colormatrix=bt709:aq-mode=3',
    '-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'bt709', '-color_range', 'tv',
    '-c:a', 'aac', '-b:a', '192k', '-ar', '48000', '-ac', '2',
    '-shortest', '-movflags', '+faststart',
    finalMp4,
  ]);

  console.log('[4/6] Writing chapters.json and cut.json ...');
  const chaptersJson = chapterRanges(plan).map((ch) => ({
    id: ch.scene.id,
    title: ch.scene.chapter,
    takeaway: ch.scene.takeaway,
    startFrame: ch.startFrame,
    endFrame: ch.endFrame,
    startSec: ch.startSec,
    endSec: ch.endSec,
  }));
  fs.writeFileSync(path.join(OUT_DIR, 'chapters.json'), JSON.stringify(chaptersJson, null, 2) + '\n');

  const cutJson = {
    size: [W, H],
    fps: plan.fps,
    audio: plan.masterAudioRel,
    shots: plan.scenes.map((s) => ({
      file: 'out/everyindex-explainer.mp4',
      in: s.bodyStartFrame,
      out: s.outFrame,
    })),
  };
  fs.writeFileSync(path.join(VIDEO_DIR, 'cut.json'), JSON.stringify(cutJson, null, 2) + '\n');

  console.log('[5/6] Generating 4x2 proof-first contact sheet & review stills ...');
  // 8 rich, distinct non-blank proof tiles across all 7 scenes (two beats from everyday-search: visual lighthouse + ledger search)
  const sc = Object.fromEntries(plan.scenes.map((s) => [s.id, s]));
  const sheetIndices = [
    sc.intro.inFrame + Math.floor(sc.intro.animFrames * 0.72),
    sc['everyday-search'].inFrame + Math.floor(sc['everyday-search'].animFrames * 0.52), // real lighthouse photo match!
    sc['everyday-search'].inFrame + Math.floor(sc['everyday-search'].animFrames * 0.85), // Segment 2 ledger match!
    sc['optical-proof'].inFrame + Math.floor(sc['optical-proof'].animFrames * 0.72),     // real 960x600 teal Ledger slide!
    sc['agent-exchange'].inFrame + Math.floor(sc['agent-exchange'].animFrames * 0.82),   // agent reply + teal thumbnail!
    sc['privacy-layers'].inFrame + Math.floor(sc['privacy-layers'].animFrames * 0.80),   // honest privacy layers!
    sc['connected-world'].inFrame + Math.floor(sc['connected-world'].animFrames * 0.75), // living 5-node orbit!
    sc.outro.inFrame + Math.floor(sc.outro.animFrames * 0.78),                           // sunlit daylight closing card!
  ];
  const selectExpr = sheetIndices.map((n) => `eq(n\\,${n})`).join('+');
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-i', finalMp4,
    '-vf', `select='${selectExpr}',scale=640:-1:flags=lanczos,tile=4x2`,
    '-fps_mode', 'vfr', '-frames:v', '1',
    path.join(OUT_DIR, 'contact-sheet.png'),
  ]);

  const reviewDir = path.join(WORK_DIR, 'review-stills');
  fs.mkdirSync(reviewDir, { recursive: true });
  for (const [id, p] of Object.entries(midAnimPngs)) fs.copyFileSync(p, path.join(reviewDir, `mid-anim-${id}.png`));
  for (const [id, p] of Object.entries(midTransPngs)) fs.copyFileSync(p, path.join(reviewDir, `mid-trans-${id.replace('->', '-to-')}.png`));

  console.log('[6/6] Done.');
  const mb = (fs.statSync(finalMp4).size / (1024 * 1024)).toFixed(2);
  console.log(`  MP4: ${finalMp4} (${mb} MB, ${plan.totalFrames} frames, ${plan.durationSec}s)`);
  console.log(`  Contact sheet frames: ${sheetIndices.join(', ')}`);
}

main().catch((err) => {
  console.error(err.stack || err.message);
  process.exit(1);
});
