#!/usr/bin/env node
/**
 * Everyindex Product Film Renderer (guides/video/render.mjs)
 *
 * Design note
 *   Main idea:      Find anything you already have (files, recordings, apps, AI agents)
 *                   in one private, read-only local index that never touches your files.
 *   User situation: Remembering one specific slide from a past recording or doc without
 *                   knowing which folder, app, or timestamp it lived in.
 *   Signature:      branch (one question -> 4 everyday sources -> 1 hit in 11 ms),
 *                   optical timeline scrub + real keyframe lift, agent chat exchange with
 *                   inline thumbnail, concentric privacy layers, 5-node connected orbit,
 *                   and a Night-to-Day "First Light" sunrise into the closing card.
 *   Transitions:    breath -> iris (from answer card) -> drift -> breath -> handoff -> sunrise.
 *   Sound mood:     Minimalist felt piano + velvety breathing pad + sunrise Lydian bloom
 *                   (-16.0 LUFS, instrumental only, zero TTS voiceover).
 */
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

// Allow only <strong>...</strong> inside concise unboxed bottom takeaway lines.
function richText(s) {
  return esc(s).replace(/&lt;strong&gt;(.*?)&lt;\/strong&gt;/g, '<strong>$1</strong>');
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

const MARK_SVG_DARK = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="54" height="54" aria-hidden="true">
  <rect width="64" height="64" rx="16" fill="#14231d" stroke="#8fd4a4" stroke-width="2.2"/>
  <g fill="#8fd4a4">
    <path d="M14 15h38l-5.5 9H8.5zm0 13h30l-5.5 9H8.5zm0 13h21l-5.5 9H8.5z"/>
    <circle cx="46" cy="45.5" r="5.5"/>
  </g>
</svg>`;

const MARK_SVG_LIGHT = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" width="54" height="54" aria-hidden="true">
  <rect width="64" height="64" rx="16" fill="#172820" stroke="#3c6e4e" stroke-width="2.2"/>
  <g fill="#9ed8b0">
    <path d="M14 15h38l-5.5 9H8.5zm0 13h30l-5.5 9H8.5zm0 13h21l-5.5 9H8.5z"/>
    <circle cx="46" cy="45.5" r="5.5"/>
  </g>
</svg>`;

// =========================================================================
// 1. Pixel-Locked Atmospheric Twilight & Morning Horizon Backdrops
//    Both share the EXACT same ridge silhouette paths so `sunrise` relights
//    the landscape seamlessly with zero horizon shift.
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
  for (let i = 0; i < 68; i++) {
    const x = (rand() * 1900 + 10).toFixed(1);
    const y = (rand() * 540 + 14).toFixed(1);
    const r = (0.7 + rand() * 1.45).toFixed(2);
    const op = (0.14 + rand() * 0.42).toFixed(2);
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
          <stop offset="0%" stop-color="#6cb88c" stop-opacity="0.22"/>
          <stop offset="48%" stop-color="#3c7d6b" stop-opacity="0.10"/>
          <stop offset="100%" stop-color="#14272a" stop-opacity="0"/>
        </radialGradient>
        <radialGradient id="upperMist" cx="76%" cy="18%" r="42%">
          <stop offset="0%" stop-color="#6fa6c7" stop-opacity="0.10"/>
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
          <stop offset="50%" stop-color="#8fd4a4" stop-opacity="0.08"/>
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
// 2. Shared Scene Shell & Motion Helpers (inspired by finite-guides base.cjs)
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
    el.style.opacity = e.toFixed(4);
    el.style.transform = 'translateY(' + ((1 - e) * dy).toFixed(2) + 'px)';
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
`;

function sceneShell({ bgUri, day = false, extraCss = '', body = '', script = '' }) {
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><style>
    :root {
      --sans: "SF Pro Display", "Avenir Next", -apple-system, BlinkMacSystemFont, "Helvetica Neue", sans-serif;
      --body-sans: "SF Pro Text", "Avenir Next", -apple-system, BlinkMacSystemFont, "Helvetica Neue", sans-serif;
      --mono: "SF Mono", ui-monospace, SFMono-Regular, Menlo, Monaco, monospace;
      --ink: ${day ? '#152019' : '#f4f8f5'};
      --soft: ${day ? '#3f5247' : '#b7c8be'};
      --muted: ${day ? '#5b6f63' : '#859b90'};
      --accent: ${day ? '#366848' : '#8fd4a4'};
      --accent-hi: ${day ? '#285538' : '#b8e8c6'};
      --amber: #e6bf72;
      --card-bg: ${day ? 'rgba(255, 255, 255, 0.90)' : 'rgba(16, 25, 24, 0.86)'};
      --card-hi: ${day ? 'rgba(255, 255, 255, 0.96)' : 'rgba(22, 34, 32, 0.92)'};
      --border: ${day ? 'rgba(42, 74, 54, 0.18)' : 'rgba(210, 236, 220, 0.20)'};
      --border-hi: ${day ? 'rgba(54, 104, 72, 0.44)' : 'rgba(143, 212, 164, 0.50)'};
      --shadow: ${day ? '0 30px 76px rgba(24, 48, 34, 0.16)' : '0 30px 80px rgba(0, 0, 0, 0.48)'};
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
      align-items: center; justify-content: center;
      padding: 44px 76px 38px;
    }
    .sc {
      width: 100%; height: 100%;
      display: flex; flex-direction: column;
      align-items: center; justify-content: center;
      gap: 28px;
    }
    .hdr { text-align: center; max-width: 1420px; }
    .ey {
      font-family: var(--mono);
      font-size: 16.5px; font-weight: 600;
      letter-spacing: 0.19em; text-transform: uppercase;
      color: var(--accent); margin-bottom: 10px;
    }
    .h1 {
      font-size: 58px; font-weight: 700;
      letter-spacing: -0.032em; line-height: 1.08;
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
      position: relative; z-index: 4;
      font-family: var(--body-sans);
      font-size: 24px; font-weight: 500;
      color: ${day ? '#2d3f34' : '#dce8e0'};
      text-align: center; max-width: 1480px; line-height: 1.35;
    }
    .foot strong { color: var(--accent-hi); font-weight: 700; }
    .rule {
      width: 58px; height: 2px;
      background: rgba(143, 212, 164, 0.56);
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
// 3. The 7 Distinct Signature Scenes (User-First, Zero Plumbing Clutter)
// =========================================================================
function buildSceneHtmls(evidence, plan, bgNightUri, bgDayUri) {
  const kfUri = `data:image/jpeg;base64,${fs.readFileSync(path.join(ASSETS_DIR, 'keyframe.jpg')).toString('base64')}`;
  const searchMs = evidence.searchOcr?.ms ?? 11;

  // -----------------------------------------------------------------------
  // Scene 1: Intro — Floating frosted glass hero card on twilight horizon
  // -----------------------------------------------------------------------
  const intro = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .hero-card {
        width: 1120px; padding: 66px 76px 58px;
        text-align: center;
        display: flex; flex-direction: column; align-items: center; gap: 22px;
        border-color: rgba(143, 212, 164, 0.28);
      }
      .mark-wrap { display: flex; flex-direction: column; align-items: center; gap: 14px; }
      .brand-kicker {
        font-family: var(--mono); font-size: 16px; font-weight: 600;
        letter-spacing: 0.24em; color: var(--accent); text-transform: uppercase;
      }
      .hero-title {
        font-size: 62px; font-weight: 700; letter-spacing: -0.036em; line-height: 1.06;
        color: #f8fbf9; text-wrap: balance;
      }
      .hero-sub {
        font-family: var(--body-sans); font-size: 26px; font-weight: 400;
        color: var(--soft); line-height: 1.42; max-width: 740px; text-wrap: balance;
      }
      .hero-foot {
        margin-top: 6px;
        font-family: var(--mono); font-size: 16px; color: var(--muted);
        letter-spacing: 0.08em;
      }
    `,
    body: `
      <div class="sc">
        <div class="glass hero-card" id="card">
          <div class="mark-wrap" id="mark">
            ${MARK_SVG_DARK}
            <div class="brand-kicker">EVERYINDEX</div>
          </div>
          <div class="rule" id="rule"></div>
          <div class="hero-title" id="title">Find anything you already have.</div>
          <div class="hero-sub" id="sub">One private local index across your files, recordings, apps, and AI agents.</div>
          <div class="hero-foot" id="meta">macOS &amp; Linux · Read-only · Always local</div>
        </div>
      </div>
    `,
    script: `
      const cE = easeOutQuart(subT(t, 0.00, 0.42));
      const card = document.getElementById('card');
      card.style.opacity = cE.toFixed(4);
      card.style.transform = 'translateY(' + ((1 - cE) * 26).toFixed(2) + 'px) scale(' + (0.97 + 0.03 * cE).toFixed(4) + ')';
      show('mark', easeOutCubic(subT(t, 0.10, 0.46)), 14);
      const rE = easeOutCubic(subT(t, 0.22, 0.56));
      document.getElementById('rule').style.transform = 'scaleX(' + rE.toFixed(4) + ')';
      document.getElementById('rule').style.opacity = rE.toFixed(4);
      show('title', easeOutQuart(subT(t, 0.26, 0.68)), 18);
      show('sub', easeOutCubic(subT(t, 0.42, 0.80)), 14);
      show('meta', easeOutCubic(subT(t, 0.58, 0.92)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 2: Branch — One human question -> 4 everyday sources -> 1 answer
  // -----------------------------------------------------------------------
  const BW = 1720, BH = 560;
  const QX = 20, QW = 390, QH = 230;
  const SX = 640, SW = 430, SH = 114, SGAP = 26;
  const AX = 1275, AW = 435, AH = 276;
  const cy = BH / 2;
  const sources = [
    { label: 'Screen recordings', note: 'Slides and spoken words' },
    { label: 'Notes & PDFs', note: 'Docs, slides, spreadsheets' },
    { label: 'Gmail & Drive', note: 'Connected via Executor' },
    { label: 'Messages & Memos', note: 'Chats and voice notes' },
  ];
  const totalSH = sources.length * SH + (sources.length - 1) * SGAP;
  const sy0 = (BH - totalSH) / 2;
  const ys = sources.map((_, i) => sy0 + i * (SH + SGAP) + SH / 2);
  const cubic = (x0, y0, x1, y1) => {
    const dx = (x1 - x0) * 0.5;
    return `M${x0},${y0.toFixed(1)} C${(x0 + dx).toFixed(1)},${y0.toFixed(1)} ${(x1 - dx).toFixed(1)},${y1.toFixed(1)} ${x1},${y1.toFixed(1)}`;
  };
  const tipX = AX - 8;
  let branchPaths = '';
  ys.forEach((y, i) => {
    branchPaths += `<path id="bo${i}" d="${cubic(QX + QW, cy, SX, y)}" stroke="var(--accent)" stroke-opacity="0.78" stroke-width="2.8" stroke-linecap="round" fill="none"/>`;
    branchPaths += `<path id="bc${i}" d="${cubic(SX + SW, y, tipX, cy)}" stroke="${i === 0 ? '#e6bf72' : 'var(--accent)'}" stroke-opacity="${i === 0 ? '0.92' : '0.52'}" stroke-width="${i === 0 ? '3.4' : '2.4'}" stroke-linecap="round" fill="none"/>`;
  });
  branchPaths += `<path id="bhd" d="M${tipX - 13},${cy - 9} L${tipX},${cy} L${tipX - 13},${cy + 9}" stroke="#e6bf72" stroke-width="3.2" stroke-linecap="round" stroke-linejoin="round" fill="none" opacity="0"/>`;

  const branchSearch = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .dia { position: relative; width: ${BW}px; height: ${BH}px; }
      .dia svg { position: absolute; inset: 0; z-index: 1; overflow: visible; }
      .bcard {
        position: absolute; z-index: 2;
        background: var(--card-bg); border: 1.5px solid var(--border);
        border-radius: 22px; box-shadow: var(--shadow); backdrop-filter: blur(20px);
        padding: 0 28px; display: flex; flex-direction: column; justify-content: center;
      }
      .btag {
        font-family: var(--mono); font-size: 13.5px; font-weight: 600;
        letter-spacing: 0.14em; text-transform: uppercase;
        color: var(--accent); margin-bottom: 10px;
      }
      .bcard.ans { border-color: var(--border-hi); background: var(--card-hi); }
      .bcard.ans .btag { color: var(--amber); }
      .bl1 { font-size: 27px; font-weight: 600; color: var(--ink); line-height: 1.2; }
      .bl2 { font-family: var(--body-sans); font-size: 19px; color: var(--soft); margin-top: 5px; line-height: 1.32; }
      .bcard.q .bl1 { font-size: 31px; font-weight: 700; line-height: 1.22; }
      .bcard.ans .bl1 { font-size: 27px; font-weight: 700; }
      .bcard.ans .bl2 { font-size: 21px; margin-top: 10px; color: #e2ece6; }
      .ans-pill {
        margin-top: 14px; display: inline-flex; align-self: flex-start;
        font-family: var(--mono); font-size: 14.5px; font-weight: 600;
        color: var(--amber); background: rgba(230, 191, 114, 0.14);
        border: 1px solid rgba(230, 191, 114, 0.42);
        padding: 5px 12px; border-radius: 999px;
      }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">ONE SEARCH</div>
          <div class="h1">One question, every source, one answer</div>
        </div>
        <div class="dia">
          <svg width="${BW}" height="${BH}" viewBox="0 0 ${BW} ${BH}">${branchPaths}</svg>
          <div class="bcard q" id="bq" style="left:${QX}px;top:${(cy - QH / 2).toFixed(1)}px;width:${QW}px;height:${QH}px;">
            <div class="btag">You remember</div>
            <div class="bl1">Where was that billing ledger from the demo?</div>
          </div>
          ${sources
            .map(
              (s, i) => `
            <div class="bcard" id="bs${i}" style="left:${SX}px;top:${(ys[i] - SH / 2).toFixed(1)}px;width:${SW}px;height:${SH}px;">
              <div class="bl1">${esc(s.label)}</div>
              <div class="bl2">${esc(s.note)}</div>
            </div>`,
            )
            .join('')}
          <div class="bcard ans" id="ba" style="left:${AX}px;top:${(cy - AH / 2).toFixed(1)}px;width:${AW}px;height:${AH}px;">
            <div class="btag">Found in ${searchMs} ms</div>
            <div class="bl1">product_demo_clip.mp4</div>
            <div class="bl2">Aurora Billing Ledger 7742 · Slide matched inside Segment 1</div>
            <div class="ans-pill">Jump to 0:12</div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('One search across everything you own, <strong>offline</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', easeOutCubic(subT(t, 0.00, 0.24)), 14);
      show('bq', easeOutQuart(subT(t, 0.06, 0.30)), 14);
      const outW = [[0.18,0.40],[0.25,0.47],[0.32,0.54],[0.39,0.61]];
      const convW = [[0.43,0.66],[0.49,0.72],[0.55,0.78],[0.61,0.84]];
      for (let i = 0; i < 4; i++) {
        drawPath('bo' + i, easeInOutCubic(subT(t, outW[i][0], outW[i][1])));
        show('bs' + i, easeOutCubic(subT(t, outW[i][1] - 0.04, outW[i][1] + 0.14)), 10);
        drawPath('bc' + i, easeInOutCubic(subT(t, convW[i][0], convW[i][1])));
      }
      show('ba', easeOutQuart(subT(t, 0.72, 0.92)), 14);
      fadeEl('bhd', easeOutCubic(subT(t, 0.80, 0.90)));
      show('foot', easeOutCubic(subT(t, 0.82, 0.96)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 3: Optical Timeline Scrub + Real Keyframe Lift (zero raw stdout!)
  // -----------------------------------------------------------------------
  const opticalProof = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .opt-stage {
        width: 1520px; display: flex; flex-direction: column; gap: 26px; align-items: center;
      }
      .scrub-card {
        width: 100%; padding: 28px 36px 32px; border-radius: 24px;
      }
      .scrub-head {
        display: flex; justify-content: space-between; align-items: center;
        margin-bottom: 20px;
      }
      .scrub-file {
        display: flex; align-items: center; gap: 14px;
        font-size: 23px; font-weight: 600; color: var(--ink);
      }
      .file-dot { width: 11px; height: 11px; border-radius: 50%; background: var(--accent); box-shadow: 0 0 12px var(--accent); }
      .scrub-time {
        font-family: var(--mono); font-size: 18px; font-weight: 600;
        color: var(--amber);
        background: rgba(230, 191, 114, 0.14); border: 1px solid rgba(230, 191, 114, 0.42);
        padding: 6px 14px; border-radius: 999px;
      }
      .track-wrap { position: relative; height: 84px; padding-top: 14px; }
      .track-segs { display: grid; grid-template-columns: 15fr 15fr 6fr; gap: 10px; height: 56px; }
      .tseg {
        border-radius: 12px; background: rgba(255,255,255,0.04); border: 1px solid var(--border);
        padding: 10px 16px; display: flex; flex-direction: column; justify-content: space-between;
        font-family: var(--mono); font-size: 13.5px; color: var(--muted);
      }
      .tseg.hit {
        background: rgba(143, 212, 164, 0.12); border-color: var(--border-hi); color: var(--ink);
      }
      .tseg b { color: var(--accent-hi); font-weight: 600; }
      .playhead {
        position: absolute; top: 4px; bottom: 0; left: 0%;
        width: 3px; background: var(--amber);
        box-shadow: 0 0 18px rgba(230, 191, 114, 0.85);
        border-radius: 3px; z-index: 5;
      }
      .playhead-knob {
        position: absolute; top: -6px; left: -6px;
        width: 15px; height: 15px; border-radius: 50%;
        background: var(--amber); border: 2px solid #101918;
      }
      .beacon {
        position: absolute; top: 42px; left: 33.3%;
        width: 36px; height: 36px; margin-left: -18px; margin-top: -18px;
        border-radius: 50%; border: 2px solid var(--amber);
        opacity: 0; pointer-events: none; z-index: 4;
      }
      .proof-row {
        width: 100%; display: grid; grid-template-columns: 1.05fr 0.95fr; gap: 30px; align-items: stretch;
      }
      .kf-card {
        padding: 22px; border-radius: 24px; border-color: var(--border-hi);
        display: flex; flex-direction: column; gap: 14px;
      }
      .kf-img-wrap {
        border-radius: 14px; overflow: hidden;
        border: 1.5px solid rgba(143, 212, 164, 0.36);
        background: #080d0e;
      }
      .kf-img-wrap img { display: block; width: 100%; height: auto; aspect-ratio: 512 / 320; }
      .kf-bar {
        display: flex; justify-content: space-between; align-items: center;
        font-family: var(--mono); font-size: 14px; color: var(--muted); padding: 0 4px;
      }
      .kf-bar b { color: var(--accent-hi); }
      .match-card {
        padding: 34px 36px; border-radius: 24px;
        display: flex; flex-direction: column; justify-content: center; gap: 18px;
      }
      .m-kicker {
        font-family: var(--mono); font-size: 14px; font-weight: 600;
        letter-spacing: 0.14em; text-transform: uppercase; color: var(--amber);
      }
      .m-quote {
        font-size: 32px; font-weight: 700; letter-spacing: -0.025em; line-height: 1.22;
        color: var(--ink);
      }
      .m-detail {
        font-family: var(--body-sans); font-size: 20px; color: var(--soft); line-height: 1.48;
      }
      .m-chips { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 6px; }
      .m-chip {
        font-family: var(--mono); font-size: 14px; font-weight: 600;
        padding: 6px 13px; border-radius: 999px;
        background: rgba(143, 212, 164, 0.12); border: 1px solid rgba(143, 212, 164, 0.34);
        color: var(--accent-hi);
      }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">EXACT MOMENTS</div>
          <div class="h1">Jump straight to the second you need</div>
        </div>
        <div class="opt-stage">
          <div class="glass scrub-card" id="scrub">
            <div class="scrub-head">
              <div class="scrub-file"><span class="file-dot"></span><span>product_demo_clip.mp4</span></div>
              <div class="scrub-time" id="time-pill">0:00 / 0:36</div>
            </div>
            <div class="track-wrap">
              <div class="track-segs">
                <div class="tseg hit"><span>0:00 – 0:15 · Segment 1</span><b>Ledger 7742 matched at 0:12</b></div>
                <div class="tseg"><span>0:15 – 0:30 · Segment 2</span><span>Export Complete</span></div>
                <div class="tseg"><span>0:30 – 0:36</span><span>Archive</span></div>
              </div>
              <div class="beacon" id="beacon"></div>
              <div class="playhead" id="playhead"><div class="playhead-knob"></div></div>
            </div>
          </div>
          <div class="proof-row">
            <div class="glass kf-card" id="kf-card">
              <div class="kf-img-wrap"><img src="${kfUri}" alt="Real extracted video keyframe"></div>
              <div class="kf-bar"><span>Real extracted keyframe</span><b>512 × 320 · 11.3 KB</b></div>
            </div>
            <div class="glass match-card" id="match-card">
              <div class="m-kicker">Matched slide inside recording</div>
              <div class="m-quote">Aurora Billing Ledger 7742</div>
              <div class="m-detail">Everyindex reads text across frames and spoken transcripts inside every 15-second window, then returns one small excerpt and preview frame.</div>
              <div class="m-chips">
                <span class="m-chip">Matched in ${searchMs} ms</span>
                <span class="m-chip">0:00 – 0:15 window</span>
                <span class="m-chip">File untouched</span>
              </div>
            </div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('No scrubbing through long recordings. Land on the <strong>exact moment</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', easeOutCubic(subT(t, 0.00, 0.22)), 14);
      show('scrub', easeOutQuart(subT(t, 0.08, 0.30)), 14);
      // Smooth playhead scrub from 0:00 (2%) to 0:12 (33.3% of 36s)
      const scP = easeInOutCubic(subT(t, 0.16, 0.56));
      const pct = 2.0 + scP * 31.3;
      const secs = Math.round(scP * 12);
      document.getElementById('playhead').style.left = pct.toFixed(2) + '%';
      document.getElementById('time-pill').textContent = '0:' + String(secs).padStart(2, '0') + ' / 0:36';
      // Beacon ring pulse when playhead locks onto 0:12
      const bP = subT(t, 0.52, 0.78);
      const beacon = document.getElementById('beacon');
      beacon.style.opacity = (bP > 0 && bP < 1 ? Math.sin(bP * Math.PI) * 0.9 : 0).toFixed(4);
      beacon.style.transform = 'scale(' + (0.7 + bP * 1.45).toFixed(3) + ')';
      // Lift real keyframe and match card smoothly after lock
      const kE = easeOutQuart(subT(t, 0.48, 0.80));
      const kf = document.getElementById('kf-card');
      kf.style.opacity = kE.toFixed(4);
      kf.style.transform = 'translateY(' + ((1 - kE) * 24).toFixed(2) + 'px) scale(' + (0.94 + 0.06 * kE).toFixed(4) + ')';
      show('match-card', easeOutQuart(subT(t, 0.58, 0.86)), 18);
      show('foot', easeOutCubic(subT(t, 0.78, 0.96)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 4: Agent Exchange — Real User Asking Their AI Agent
  // -----------------------------------------------------------------------
  const agentExchange = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .chat-board {
        width: 1240px; padding: 44px 52px; border-radius: 28px;
        display: flex; flex-direction: column; gap: 24px;
      }
      .msg-row { display: flex; flex-direction: column; gap: 8px; }
      .msg-row.you { align-items: flex-end; }
      .msg-row.agent { align-items: flex-start; }
      .who {
        font-family: var(--mono); font-size: 13.5px; font-weight: 600;
        letter-spacing: 0.14em; text-transform: uppercase; color: var(--muted);
        padding: 0 6px;
      }
      .bubble {
        max-width: 860px; padding: 22px 28px; border-radius: 22px;
        font-family: var(--body-sans); font-size: 26px; line-height: 1.38; font-weight: 500;
      }
      .bubble.you {
        background: rgba(143, 212, 164, 0.16);
        border: 1.5px solid rgba(143, 212, 164, 0.44);
        color: #f6fbf7; border-bottom-right-radius: 6px;
      }
      .tool-trace {
        align-self: center;
        display: inline-flex; align-items: center; gap: 12px;
        padding: 10px 20px; border-radius: 999px;
        background: rgba(11, 18, 19, 0.85);
        border: 1px solid var(--border);
        font-family: var(--mono); font-size: 15.5px; color: var(--accent);
      }
      .trace-dot { width: 8px; height: 8px; border-radius: 50%; background: var(--accent); }
      .bubble.agent {
        max-width: 1040px;
        background: rgba(255, 255, 255, 0.05);
        border: 1.5px solid var(--border);
        border-bottom-left-radius: 6px;
        display: grid; grid-template-columns: 230px 1fr; gap: 24px; align-items: center;
      }
      .mini-kf {
        width: 230px; border-radius: 12px; overflow: hidden;
        border: 1px solid rgba(143, 212, 164, 0.38);
      }
      .mini-kf img { display: block; width: 100%; height: auto; aspect-ratio: 512 / 320; }
      .ag-copy b { display: block; font-size: 26px; color: #f7fbf8; margin-bottom: 6px; }
      .ag-copy span { display: block; font-size: 20px; color: var(--soft); line-height: 1.4; }
      .ag-meta {
        margin-top: 10px; font-family: var(--mono); font-size: 14px; color: var(--amber);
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
            <div class="bubble you">Find the billing ledger slide from last week's demo recording.</div>
          </div>
          <div class="tool-trace" id="trace">
            <span class="trace-dot"></span>
            <span>Everyindex MCP · search → peek · 1 excerpt + 1 keyframe · read-only</span>
          </div>
          <div class="msg-row agent" id="m-agent">
            <div class="who">Your agent</div>
            <div class="bubble agent">
              <div class="mini-kf"><img src="${kfUri}" alt="Inline keyframe"></div>
              <div class="ag-copy">
                <b>Found it at 0:12 in product_demo_clip.mp4</b>
                <span>The slide shows Aurora Billing Ledger 7742 · Verified Financial Snapshot.</span>
                <div class="ag-meta">213 characters read · 0 files modified</div>
              </div>
            </div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('Your agent receives one short excerpt and frame, never <strong>whole files</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', easeOutCubic(subT(t, 0.00, 0.24)), 14);
      show('board', easeOutQuart(subT(t, 0.08, 0.32)), 16);
      show('m-you', easeOutQuart(subT(t, 0.20, 0.46)), 16);
      show('trace', easeOutCubic(subT(t, 0.42, 0.64)), 10);
      show('m-agent', easeOutQuart(subT(t, 0.56, 0.86)), 18);
      show('foot', easeOutCubic(subT(t, 0.80, 0.96)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 5: Privacy Layers — Concentric Soft-Mist Contours + Barrier Line
  // -----------------------------------------------------------------------
  const CORE_W = 430, CORE_H = 148, SIDE = 42, TOP = 68, BOT = 26, GAP = 124, OUT_W = 470;
  const layList = [
    'Never copied, moved, or edited',
    'One private SQLite index on disk',
    'Separate catalog for financials',
  ];
  const nL = layList.length;
  const stackW = CORE_W + 2 * SIDE * nL;
  const stackH = CORE_H + (TOP + BOT) * nL;
  const totalW = stackW + GAP + OUT_W;
  const x0 = SIDE * nL, y0 = TOP * nL;
  const cx = x0 + CORE_W / 2, cyL = y0 + CORE_H / 2;
  const strokeA = [0.64, 0.48, 0.34];
  const fillA = [0.15, 0.11, 0.075];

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

  const chkSvg = '<svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5 L10 17.5 L19 7"/></svg>';
  const xSvg = '<svg viewBox="0 0 24 24" width="22" height="22" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round"><path d="M6.5 6.5 L17.5 17.5 M17.5 6.5 L6.5 17.5"/></svg>';
  const barrierY = (stackH / 2).toFixed(1);

  const privacyLayers = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .ly-stage { position: relative; width: ${totalW}px; height: ${stackH}px; }
      .ly-stage > svg { position: absolute; inset: 0; z-index: 15; pointer-events: none; overflow: visible; }
      .ly { position: absolute; border: 1.8px solid; backdrop-filter: blur(8px); }
      .lb {
        position: absolute; display: flex; align-items: center; justify-content: center;
        font-family: var(--body-sans); font-size: 20px; font-weight: 600; color: #d6eadc;
      }
      .core-box {
        position: absolute; left: ${x0}px; top: ${y0}px; width: ${CORE_W}px; height: ${CORE_H}px;
        z-index: 25; border-radius: 22px; border-color: var(--border-hi);
        display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center;
        padding: 0 24px; background: var(--card-hi);
      }
      .core-box b { font-size: 36px; font-weight: 700; color: var(--ink); }
      .core-box span { font-family: var(--body-sans); font-size: 19px; color: var(--soft); margin-top: 6px; }
      .out-card {
        position: absolute; left: ${stackW + GAP}px; top: ${(stackH / 2 - 175).toFixed(1)}px;
        width: ${OUT_W}px; padding: 30px 32px; border-radius: 24px; z-index: 25;
        display: flex; flex-direction: column; gap: 18px;
      }
      .out-title { font-size: 28px; font-weight: 700; color: var(--ink); }
      .og { display: flex; flex-direction: column; gap: 10px; }
      .oh {
        font-family: var(--mono); font-size: 13px; font-weight: 600;
        letter-spacing: 0.14em; text-transform: uppercase; color: var(--muted);
      }
      .ol { display: flex; align-items: center; gap: 10px; font-family: var(--body-sans); font-size: 20px; font-weight: 500; }
      .ol.ok { color: #d9f1e1; }
      .ol.ok svg { color: var(--accent); flex-shrink: 0; }
      .ol.no { color: #e9c0ba; }
      .ol.no svg { color: #e08275; flex-shrink: 0; }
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
            <path id="barline" d="M${stackW + GAP},${barrierY} L${stackW + 4},${barrierY}" stroke="rgba(224,130,117,0.78)" stroke-width="2.6" stroke-dasharray="8 8" stroke-linecap="round" fill="none"/>
            <line id="barstop" x1="${stackW + 2}" y1="${Number(barrierY) - 18}" x2="${stackW + 2}" y2="${Number(barrierY) + 18}" stroke="#e08275" stroke-width="3.5" stroke-linecap="round" opacity="0"/>
          </svg>
          <div class="glass out-card" id="out">
            <div class="out-title">AI Agents &amp; Apps</div>
            <div class="og">
              <div class="oh">Can reach</div>
              <div class="ol ok">${chkSvg}<span>Search &amp; short excerpts</span></div>
              <div class="ol ok">${chkSvg}<span>Bounded preview frames</span></div>
            </div>
            <div class="og">
              <div class="oh">Blocked</div>
              <div class="ol no">${xSvg}<span>Edit, move, or delete files</span></div>
            </div>
          </div>
        </div>
        <div class="foot" id="foot">${richText('Zero copies. Zero cloud uploads. <strong>Zero edits</strong>.')}</div>
      </div>
    `,
    script: `
      show('hdr', easeOutCubic(subT(t, 0.00, 0.22)), 14);
      show('core', easeOutQuart(subT(t, 0.06, 0.26)), 14);
      const lw = [[0.20,0.38],[0.32,0.50],[0.44,0.62]];
      for (let i = 0; i < 3; i++) {
        const e = easeOutQuart(subT(t, lw[i][0], lw[i][1]));
        const ly = document.getElementById('ly' + i);
        ly.style.opacity = e.toFixed(4);
        ly.style.transform = 'scale(' + (0.90 + 0.10 * e).toFixed(4) + ')';
        fadeEl('lb' + i, easeOutCubic(subT(t, lw[i][0] + 0.05, lw[i][1] + 0.05)));
      }
      show('out', easeOutQuart(subT(t, 0.60, 0.80)), 14);
      drawPath('barline', easeInOutCubic(subT(t, 0.72, 0.88)));
      fadeEl('barstop', easeOutCubic(subT(t, 0.85, 0.94)));
      show('foot', easeOutCubic(subT(t, 0.84, 0.96)), 10);
    `,
  });

  // -----------------------------------------------------------------------
  // Scene 6: Orbit — Everything Connected Around One Private Local Index
  // -----------------------------------------------------------------------
  const OW = 1700, OH = 540, ocx = OW / 2, ocy = OH / 2, rx = 640, ry = 198;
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
  const iw = 344, ih = 94;

  const worldOrbit = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .orb-stage { position: relative; width: ${OW}px; height: ${OH}px; }
      .orb-stage svg { position: absolute; inset: 0; z-index: 1; overflow: visible; }
      .orb-ctr {
        position: absolute; left: ${ocx - 185}px; top: ${ocy - 78}px; width: 370px; height: 156px;
        z-index: 3; border-radius: 24px; border-color: var(--border-hi); background: var(--card-hi);
        display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center;
      }
      .orb-ctr b { font-size: 40px; font-weight: 700; color: var(--ink); letter-spacing: -0.025em; }
      .orb-ctr span { font-family: var(--body-sans); font-size: 19px; color: var(--accent-hi); margin-top: 5px; }
      .orb-it {
        position: absolute; width: ${iw}px; height: ${ih}px; z-index: 3;
        border-radius: 20px; padding: 0 20px;
        display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center;
      }
      .orb-it b { font-size: 27px; font-weight: 600; color: var(--ink); line-height: 1.15; }
      .orb-it span { font-family: var(--body-sans); font-size: 18px; color: var(--soft); margin-top: 4px; }
    `,
    body: `
      <div class="sc">
        <div class="hdr" id="hdr">
          <div class="ey">EVERYTHING CONNECTED</div>
          <div class="h1">Every place your work lives, in one index</div>
        </div>
        <div class="orb-stage">
          <svg width="${OW}" height="${OH}" viewBox="0 0 ${OW} ${OH}">
            <path id="oring" d="M${ocx - rx},${ocy} A${rx},${ry} 0 1 1 ${ocx + rx},${ocy} A${rx},${ry} 0 1 1 ${ocx - rx},${ocy}" fill="none" stroke="var(--accent)" stroke-opacity="0.62" stroke-width="2.6" stroke-linecap="round"/>
            ${nodeSpots.map(([x, y], i) => `<circle id="odot${i}" cx="${x}" cy="${y}" r="7.5" fill="#e8f8ed" stroke="var(--accent)" stroke-width="2.6" opacity="0"/>`).join('')}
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
      show('hdr', easeOutCubic(subT(t, 0.00, 0.22)), 14);
      const cE = easeOutQuart(subT(t, 0.06, 0.28));
      const ctr = document.getElementById('octr');
      ctr.style.opacity = cE.toFixed(4);
      ctr.style.transform = 'scale(' + (0.92 + 0.08 * cE).toFixed(4) + ')';
      drawPath('oring', easeInOutCubic(subT(t, 0.14, 0.50)));
      const nw = [[0.28,0.50],[0.36,0.58],[0.44,0.66],[0.52,0.74],[0.60,0.82]];
      for (let i = 0; i < 5; i++) {
        fadeEl('odot' + i, easeOutCubic(subT(t, nw[i][0], nw[i][0] + 0.12)));
        show('oit' + i, easeOutQuart(subT(t, nw[i][0] + 0.02, nw[i][1])), 12);
      }
      show('foot', easeOutCubic(subT(t, 0.78, 0.96)), 10);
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
        width: 1120px; padding: 64px 72px 58px;
        text-align: center;
        display: flex; flex-direction: column; align-items: center; gap: 20px;
      }
      .o-brand {
        font-family: var(--mono); font-size: 15px; font-weight: 600;
        letter-spacing: 0.22em; color: #366848; text-transform: uppercase;
      }
      .o-title {
        font-size: 58px; font-weight: 700; letter-spacing: -0.035em; line-height: 1.06;
        color: #122017; text-wrap: balance;
      }
      .o-sub {
        font-family: var(--body-sans); font-size: 25px; color: #3d5246;
        line-height: 1.42; max-width: 680px; text-wrap: balance;
      }
      .cta-pill {
        margin-top: 12px;
        font-family: var(--mono); font-size: 22px; font-weight: 600;
        color: #f4faf6; background: #16261d;
        padding: 15px 34px; border-radius: 999px;
        box-shadow: 0 14px 36px rgba(20, 42, 29, 0.24);
      }
      .cta-pill span { color: #8fd4a4; margin-right: 10px; }
    `,
    body: `
      <div class="sc">
        <div class="glass outro-card" id="ocard">
          ${MARK_SVG_LIGHT}
          <div class="o-brand">EVERYINDEX</div>
          <div class="o-title" id="otitle">Find it the way you remember it.</div>
          <div class="o-sub" id="osub">Local, private, read-only search for macOS, Linux, and your AI agents.</div>
          <div class="cta-pill" id="octa"><span>$</span>eidx setup</div>
        </div>
      </div>
    `,
    script: `
      const cE = easeOutQuart(subT(t, 0.00, 0.56));
      const oc = document.getElementById('ocard');
      oc.style.opacity = cE.toFixed(4);
      oc.style.transform = 'translateY(' + ((1 - cE) * 20).toFixed(2) + 'px) scale(' + (0.97 + 0.03 * cE).toFixed(4) + ')';
      show('otitle', easeOutQuart(subT(t, 0.16, 0.66)), 14);
      show('osub', easeOutCubic(subT(t, 0.30, 0.78)), 12);
      show('octa', easeOutQuart(subT(t, 0.44, 0.90)), 10);
    `,
  });

  // Clean matching editorial poster (floating hero card on locked twilight horizon)
  const poster = sceneShell({
    bgUri: bgNightUri,
    extraCss: `
      .poster-card {
        width: 1180px; padding: 72px 84px 66px;
        text-align: center;
        display: flex; flex-direction: column; align-items: center; gap: 22px;
        border-color: rgba(143, 212, 164, 0.30);
      }
      .p-ey {
        font-family: var(--mono); font-size: 16.5px; font-weight: 600;
        letter-spacing: 0.22em; color: var(--accent); text-transform: uppercase;
      }
      .p-title {
        font-size: 66px; font-weight: 700; letter-spacing: -0.04em; line-height: 1.06;
        color: #f8fbf9; text-wrap: balance;
      }
      .p-sub {
        font-family: var(--body-sans); font-size: 27px; color: var(--soft);
        line-height: 1.42; max-width: 760px; text-wrap: balance;
      }
      .p-chips { display: flex; gap: 12px; margin-top: 10px; }
      .p-chip {
        font-family: var(--mono); font-size: 15.5px; font-weight: 600;
        padding: 9px 18px; border-radius: 999px;
        background: rgba(143, 212, 164, 0.12); border: 1px solid rgba(143, 212, 164, 0.36);
        color: var(--accent-hi);
      }
    `,
    body: `
      <div class="sc">
        <div class="glass poster-card">
          ${MARK_SVG_DARK}
          <div class="p-ey">EVERYINDEX V${esc(evidence.version)} · PRODUCT FILM</div>
          <div class="p-title">Find anything you already have.</div>
          <div class="p-sub">One private local index across your files, recordings, apps, and AI agents.</div>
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
      'branch-search': branchSearch,
      'optical-proof': opticalProof,
      'agent-exchange': agentExchange,
      'privacy-layers': privacyLayers,
      'world-orbit': worldOrbit,
      outro,
    },
    poster,
  };
}

// =========================================================================
// 4. Locked-Backdrop Transition Compositor (breath, iris, drift, handoff, sunrise)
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
      background: radial-gradient(ellipse 68% 48% at 50% 52%, rgba(143, 212, 164, 0.20) 0%, rgba(143, 212, 164, 0.05) 54%, transparent 78%);
      mix-blend-mode: screen; opacity: 0; pointer-events: none;
    }
    img.plate { position: absolute; inset: 0; width: 1920px; height: 1080px; display: block; opacity: 0; }
    img.head-plate { position: absolute; inset: 0; width: 1920px; height: 1080px; display: block; opacity: 0; clip-path: inset(0 0 880px 0); }
    img.body-plate { position: absolute; inset: 0; width: 1920px; height: 1080px; display: block; opacity: 0; clip-path: inset(200px 0 0 0); }
    canvas.layer { opacity: 0; }
  </style></head><body>
    <div id="skyNight" class="layer"></div>
    <div id="skyDay" class="layer"></div>
    <div id="sunGlow" class="layer"></div>
    <div id="sageMist" class="layer"></div>
    <img id="imgA" class="plate" alt="">
    <img id="imgB" class="plate" alt="">
    <img id="headA" class="head-plate" alt="">
    <img id="headB" class="head-plate" alt="">
    <img id="bodyA" class="body-plate" alt="">
    <img id="bodyB" class="body-plate" alt="">
    <canvas id="fgA" class="layer" width="1920" height="1080"></canvas>
    <canvas id="fgB" class="layer" width="1920" height="1080"></canvas>
  <script>
    function clamp(x, a, b) { return Math.max(a, Math.min(b, x)); }
    function sub(t, a, b) { return clamp((t - a) / Math.max(1e-5, b - a), 0, 1); }
    function sine(x) { return 0.5 - 0.5 * Math.cos(Math.PI * clamp(x, 0, 1)); }
    function easeOut(x) { return 1 - Math.pow(1 - clamp(x, 0, 1), 3); }

    const SKY = { night: null, day: null };
    function pixelsOf(el) {
      const c = document.createElement('canvas'); c.width = 1920; c.height = 1080;
      const g = c.getContext('2d', { willReadFrequently: true });
      g.drawImage(el, 0, 0, 1920, 1080);
      return g.getImageData(0, 0, 1920, 1080);
    }
    window.__initSkies = async function() {
      for (const [k, u] of [['night', '${bgNightUri}'], ['day', '${bgDayUri}']]) {
        const im = new Image(); im.src = u; await im.decode();
        SKY[k] = pixelsOf(im);
      }
    };
    function buildFg(canvasId, imgEl, skyKey) {
      const d = pixelsOf(imgEl), s = SKY[skyKey].data, o = d.data;
      for (let i = 0; i < o.length; i += 4) {
        const diff = Math.max(Math.abs(o[i] - s[i]), Math.abs(o[i+1] - s[i+1]), Math.abs(o[i+2] - s[i+2]));
        o[i+3] = Math.min(255, diff * 28);
      }
      document.getElementById(canvasId).getContext('2d').putImageData(d, 0, 0);
    }
    window.__loadPair = async function(aUri, bUri, skyA, skyB) {
      const load = async (id, src) => { const el = document.getElementById(id); el.src = src; await el.decode(); };
      await Promise.all([
        load('imgA', aUri), load('imgB', bUri),
        load('headA', aUri), load('headB', bUri),
        load('bodyA', aUri), load('bodyB', bUri),
      ]);
      buildFg('fgA', document.getElementById('imgA'), skyA || 'night');
      buildFg('fgB', document.getElementById('imgB'), skyB || 'night');
    };
    window.__render = function(kind, k, total, opts) {
      opts = opts || {};
      const p = (k + 1) / (total + 1);
      const ids = ['imgA','imgB','headA','headB','bodyA','bodyB','fgA','fgB','skyDay','sunGlow','sageMist'];
      ids.forEach((id) => {
        const el = document.getElementById(id);
        el.style.opacity = '0';
        el.style.transform = '';
        el.style.clipPath = '';
      });
      document.getElementById('skyNight').style.opacity = '1';

      if (kind === 'breath') {
        const outE = 1 - sine(sub(p, 0.00, 0.44));
        const inE  = sine(sub(p, 0.56, 1.00));
        const mist = Math.sin(p * Math.PI) * 0.65;
        document.getElementById('fgA').style.opacity = outE.toFixed(4);
        document.getElementById('fgB').style.opacity = inE.toFixed(4);
        document.getElementById('sageMist').style.opacity = mist.toFixed(4);
      } else if (kind === 'iris') {
        const ox = opts.x ?? 960, oy = opts.y ?? 540;
        const maxR = Math.hypot(Math.max(ox, 1920 - ox), Math.max(oy, 1080 - oy)) + 40;
        const outE = 1 - sine(sub(p, 0.00, 0.36));
        const inP  = easeOut(sub(p, 0.34, 1.00));
        document.getElementById('fgA').style.opacity = outE.toFixed(4);
        const fgB = document.getElementById('fgB');
        fgB.style.opacity = (inP > 0 ? 1 : 0).toFixed(4);
        fgB.style.clipPath = 'circle(' + (inP * maxR).toFixed(1) + 'px at ' + ox + 'px ' + oy + 'px)';
      } else if (kind === 'drift') {
        const outP = sine(sub(p, 0.00, 0.46));
        const inP  = easeOut(sub(p, 0.48, 1.00));
        const fgA = document.getElementById('fgA');
        const fgB = document.getElementById('fgB');
        fgA.style.opacity = (1 - outP).toFixed(4);
        fgA.style.transform = 'translateX(' + (-outP * 54).toFixed(2) + 'px)';
        fgB.style.opacity = inP.toFixed(4);
        fgB.style.transform = 'translateX(' + ((1 - inP) * 54).toFixed(2) + 'px)';
      } else if (kind === 'handoff') {
        const outE = 1 - sine(sub(p, 0.00, 0.46));
        const inE  = sine(sub(p, 0.50, 1.00));
        const fgA = document.getElementById('fgA');
        const fgB = document.getElementById('fgB');
        fgA.style.opacity = outE.toFixed(4);
        fgA.style.transform = 'translateY(' + (-(1 - outE) * 18).toFixed(2) + 'px)';
        fgB.style.opacity = inE.toFixed(4);
        fgB.style.transform = 'translateY(' + ((1 - inE) * 18).toFixed(2) + 'px)';
      } else if (kind === 'sunrise') {
        // Exhale night foreground -> relight locked horizon night-to-day with golden dawn bloom -> inhale daylight card
        const fgOut = 1 - sine(sub(p, 0.00, 0.30));
        const dayE  = sine(sub(p, 0.18, 0.80));
        const sunE  = Math.sin(sub(p, 0.22, 0.88) * Math.PI);
        const fgIn  = easeOut(sub(p, 0.64, 1.00));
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

function writeFfmetadata(plan, outPath) {
  const lines = [';FFMETADATA1', `title=${plan.title}`, 'artist=Everyindex'];
  for (const s of plan.scenes) {
    const startMs = Math.round((s.inFrame / plan.fps) * 1000);
    const endMs = Math.round((s.outFrame / plan.fps) * 1000);
    lines.push('[CHAPTER]', 'TIMEBASE=1/1000', `START=${startMs}`, `END=${endMs}`, `title=${s.chapter}`);
  }
  fs.writeFileSync(outPath, lines.join('\n') + '\n');
}

async function main() {
  const evidencePath = path.join(ASSETS_DIR, 'evidence.json');
  if (!fs.existsSync(evidencePath)) {
    throw new Error('Missing guides/video/assets/evidence.json — run `node guides/src/capture.mjs` first');
  }
  const evidence = JSON.parse(fs.readFileSync(evidencePath, 'utf8'));

  fs.rmSync(WORK_DIR, { recursive: true, force: true });
  fs.mkdirSync(WORK_DIR, { recursive: true });
  fs.mkdirSync(OUT_DIR, { recursive: true });
  const segDir = path.join(WORK_DIR, 'segs');
  fs.mkdirSync(segDir, { recursive: true });

  console.log('[1/6] Building 7-chapter timeline and -16.0 LUFS felt-piano & sunrise soundtrack ...');
  const plan = buildTimelineAndAudio();
  console.log(
    `  total=${plan.totalFrames} frames (${plan.durationSec}s @ ${plan.fps} fps), ` +
    `LUFS=${plan.loudness.integratedLufs}, LRA=${plan.loudness.lraLu}, TP=${plan.loudness.truePeakDbtp} dBTP`,
  );

  console.log('[2/6] Rendering locked twilight/morning horizons, poster, animated entrances & transitions in Ardia ...');
  const browser = await launchArdia();
  console.log(`  browser: ${browser.executable}`);

  const segFiles = [];
  const settledPngs = {};
  const firstPngs = {};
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

    // Render each scene's animated entrance (animFrames) and build lossless anim + hold clips.
    const sceneAnimMp4 = {};
    const sceneHoldMp4 = {};
    for (const s of plan.scenes) {
      const html = built.scenes[s.id];
      const sceneFile = path.join(WORK_DIR, `scene-${s.id}.html`);
      fs.writeFileSync(sceneFile, html);

      const frameDir = path.join(WORK_DIR, `frames-${s.id}`);
      fs.mkdirSync(frameDir, { recursive: true });

      const page = await browser.newPage();
      await page.setViewport(W, H, 1);
      await page.goto(sceneFile, { settleMs: 70 });

      // Automated safe-margin geometry QA on settled frame t=1
      const geom = await page.eval(`(() => {
        window.setProgress(1);
        const sc = document.querySelector('.sc');
        const kids = [...sc.children].map((el) => el.getBoundingClientRect());
        const minTop = Math.min(...kids.map((r) => r.top));
        const maxBottom = Math.max(...kids.map((r) => r.bottom));
        const minLeft = Math.min(...kids.map((r) => r.left));
        const maxRight = Math.max(...kids.map((r) => r.right));
        return {
          minTop: Math.round(minTop), maxBottom: Math.round(maxBottom),
          minLeft: Math.round(minLeft), maxRight: Math.round(maxRight),
          ok: minTop >= 28 && maxBottom <= 1054 && minLeft >= 24 && maxRight <= 1896,
        };
      })()`);
      if (!geom.ok) throw new Error(`Scene ${s.id} geometry out of safe bounds: ${JSON.stringify(geom)}`);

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

      firstPngs[s.id] = path.join(frameDir, 'f-0000.png');
      midAnimPngs[s.id] = path.join(frameDir, `f-${String(Math.floor(s.animFrames * 0.5)).padStart(4, '0')}.png`);
      settledPngs[s.id] = path.join(frameDir, `f-${String(s.animFrames - 1).padStart(4, '0')}.png`);

      const animMp4 = path.join(segDir, `${String(s.index).padStart(2, '0')}-${s.id}-anim.mp4`);
      execOrThrow('ffmpeg', [
        '-y', '-v', 'error',
        '-framerate', String(plan.fps),
        '-i', path.join(frameDir, 'f-%04d.png'),
        '-vf', BT709_VF,
        ...LOSSLESS_ARGS,
        animMp4,
      ]);
      sceneAnimMp4[s.id] = animMp4;

      const holdMp4 = path.join(segDir, `${String(s.index).padStart(2, '0')}-${s.id}-hold.mp4`);
      execOrThrow('ffmpeg', [
        '-y', '-v', 'error',
        '-loop', '1', '-framerate', String(plan.fps),
        '-i', settledPngs[s.id],
        '-frames:v', String(s.solidFrames),
        '-vf', BT709_VF,
        ...LOSSLESS_ARGS,
        holdMp4,
      ]);
      sceneHoldMp4[s.id] = holdMp4;
      const elapsed = ((performance.now() - t0) / 1000).toFixed(1);
      console.log(`  scene ${s.index + 1}/${plan.scenes.length} (${s.id}): ${s.animFrames} anim + ${s.solidFrames} hold frames (${elapsed}s)`);
    }

    // Render all locked-backdrop transitions + closing daylight fade in one compositor page.
    const compFile = path.join(WORK_DIR, 'compositor.html');
    fs.writeFileSync(compFile, buildCompositorHtml(bgNightUri, bgDayUri));
    const compPage = await browser.newPage();
    await compPage.setViewport(W, H, 1);
    await compPage.goto(compFile, { settleMs: 80 });
    await compPage.eval('window.__initSkies()');

    for (let i = 0; i < plan.scenes.length; i++) {
      const cur = plan.scenes[i];
      segFiles.push(sceneAnimMp4[cur.id], sceneHoldMp4[cur.id]);

      if (cur.fadeOutFrames > 0) {
        const fDir = path.join(WORK_DIR, `fadeout-${cur.id}`);
        fs.mkdirSync(fDir, { recursive: true });
        await compPage.eval(`window.__loadPair(${JSON.stringify(pngUri(settledPngs[cur.id]))}, ${JSON.stringify(pngUri(settledPngs[cur.id]))}, ${JSON.stringify(cur.sky)}, ${JSON.stringify(cur.sky)})`);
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
        await compPage.eval(`window.__loadPair(${JSON.stringify(pngUri(settledPngs[cur.id]))}, ${JSON.stringify(pngUri(firstPngs[nxt.id]))}, ${JSON.stringify(cur.sky)}, ${JSON.stringify(nxt.sky)})`);
        const optsJson = JSON.stringify(cur.transOrigin || {});
        for (let k = 0; k < cur.transFrames; k++) {
          await compPage.eval(`(async () => { window.__render(${JSON.stringify(cur.trans)}, ${k}, ${cur.transFrames}, ${optsJson}); await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); })()`);
          await compPage.screenshot(path.join(tDir, `t-${String(k).padStart(4, '0')}.png`), W, H);
        }
        midTransPngs[`${cur.id}->${nxt.id}`] = path.join(tDir, `t-${String(Math.floor(cur.transFrames * 0.5)).padStart(4, '0')}.png`);
        const tMp4 = path.join(segDir, `${String(i).padStart(2, '0')}-trans-${cur.trans}.mp4`);
        execOrThrow('ffmpeg', ['-y', '-v', 'error', '-framerate', String(plan.fps), '-i', path.join(tDir, 't-%04d.png'), '-vf', BT709_VF, ...LOSSLESS_ARGS, tMp4]);
        segFiles.push(tMp4);
        console.log(`  transition ${cur.id} -> ${nxt.id} (${cur.trans}, ${cur.transFrames}f)`);
      }
    }
    if (compPage.errors.length) throw new Error(`Compositor JS errors: ${compPage.errors.join('; ')}`);
    await compPage.close();
    await anchor.close();
  } finally {
    await browser.close();
  }

  console.log('[3/6] Assembling BT.709 1/1/1 H.264 High + -16.0 LUFS felt-piano soundtrack + FFMETADATA1 chapters ...');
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
    '-c:v', 'libx264', '-profile:v', 'high', '-level', '4.1', '-preset', 'medium', '-crf', '16',
    '-g', '360', '-keyint_min', '30', '-pix_fmt', 'yuv420p', '-fps_mode', 'cfr', '-r', String(plan.fps),
    '-x264-params', 'sar=1:1:colorprim=bt709:transfer=bt709:colormatrix=bt709:aq-mode=3',
    '-colorspace', 'bt709', '-color_primaries', 'bt709', '-color_trc', 'bt709', '-color_range', 'tv',
    '-c:a', 'aac', '-b:a', '192k', '-ar', '48000', '-ac', '2',
    '-shortest', '-movflags', '+faststart',
    finalMp4,
  ]);

  console.log('[4/6] Writing chapters.json and cut.json ...');
  const chaptersJson = plan.scenes.map((s) => ({
    id: s.id,
    title: s.chapter,
    startFrame: s.inFrame,
    endFrame: s.outFrame,
    startSec: Number((s.inFrame / plan.fps).toFixed(3)),
    endSec: Number((s.outFrame / plan.fps).toFixed(3)),
  }));
  fs.writeFileSync(path.join(OUT_DIR, 'chapters.json'), JSON.stringify(chaptersJson, null, 2) + '\n');

  const cutJson = {
    size: [W, H],
    fps: plan.fps,
    audio: plan.masterAudioRel,
    shots: plan.scenes.map((s) => ({
      file: 'out/everyindex-explainer.mp4',
      in: s.inFrame,
      out: s.outFrame,
    })),
  };
  fs.writeFileSync(path.join(VIDEO_DIR, 'cut.json'), JSON.stringify(cutJson, null, 2) + '\n');

  console.log('[5/6] Generating 4x2 contact sheet (all 7 scenes + sunrise mid-relight) & review stills ...');
  const sunriseScene = plan.scenes.find((s) => s.trans === 'sunrise');
  const sunriseMid = sunriseScene ? sunriseScene.bodyOutFrame + Math.floor(sunriseScene.transFrames * 0.5) : plan.totalFrames - 40;
  const sheetIndices = [
    ...plan.scenes.slice(0, 6).map((s) => s.inFrame + s.animFrames + Math.floor(s.solidFrames * 0.45)),
    sunriseMid,
    plan.scenes[6].inFrame + plan.scenes[6].animFrames + Math.floor(plan.scenes[6].solidFrames * 0.45),
  ];
  const selectExpr = sheetIndices.map((n) => `eq(n\\,${n})`).join('+');
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-i', finalMp4,
    '-vf', `select='${selectExpr}',scale=640:-1:flags=lanczos,tile=4x2`,
    '-fps_mode', 'vfr', '-frames:v', '1',
    path.join(OUT_DIR, 'contact-sheet.png'),
  ]);

  // Save mid-animation and mid-transition review stills for perceptual inspection.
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
