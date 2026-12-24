// Generates the searchable 7-guide portal (guides/index.html + guides/README.md),
// each focused guide (guides/<slug>/{index.html,GUIDE.md}), and the 16:9 widescreen PDF HTML.
import fs from 'node:fs';
import path from 'node:path';
import { mark, themeCss } from './brand.mjs';

const esc = (s) =>
  String(s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');

export const inline = (s) =>
  esc(s)
    .replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>')
    .replace(/`([^`]+)`/g, '<code>$1</code>');

export const trimLines = (text) =>
  text
    .split('\n')
    .map((l) => l.replace(/[ \t]+$/, ''))
    .join('\n');

const SHARED_CSS = `
${themeCss}
.wrap { width: min(1240px, 91%); margin-inline: auto; }
.topbar {
  position: sticky; top: 0; z-index: 20;
  background: color-mix(in srgb, var(--base) 90%, transparent);
  backdrop-filter: blur(14px);
  border-bottom: 1px solid var(--line);
}
.topbar-inner {
  height: 68px; display: flex; align-items: center; gap: 18px; justify-content: space-between;
}
.brand { display: flex; align-items: center; gap: 10px; font: 700 19px var(--display); letter-spacing: -0.03em; color: var(--ink); }
.brand img { width: 28px; height: 28px; display: block; }
.brand-sub { font: 500 13px var(--mono); color: var(--secondary); padding-left: 10px; border-left: 1px solid var(--line); }
.top-links { display: flex; align-items: center; gap: 20px; font-size: 14px; font-weight: 500; }
.top-links a { color: var(--body); }
.top-links a:hover, .top-links a[aria-current] { color: var(--accent); }
.top-controls { display: flex; align-items: center; gap: 10px; }
#theme {
  font: 12.5px var(--mono); padding: 6px 10px; border-radius: 6px;
  border: 1px solid var(--edge); background: var(--surface); color: var(--body); cursor: pointer;
}
.eyebrow {
  font: 600 12.5px var(--mono); letter-spacing: 0.09em; text-transform: uppercase;
  color: var(--accent); display: inline-flex; align-items: center; gap: 8px;
}
.btn {
  display: inline-flex; align-items: center; gap: 8px;
  padding: 10px 16px; border-radius: 7px; font: 600 14px var(--sans);
  border: 1px solid var(--edge); background: var(--surface); color: var(--ink);
  transition: background 0.15s ease, border-color 0.15s ease;
}
.btn:hover { border-color: var(--accent); color: var(--accent); }
.btn-primary { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
.btn-primary:hover { background: var(--accent-strong); border-color: var(--accent-strong); color: var(--on-accent); }
.copy {
  font: 600 12px var(--mono); padding: 4px 10px; border-radius: 5px;
  border: 1px solid var(--edge); background: var(--surface); color: var(--accent);
}
.copy:hover { background: var(--accent); border-color: var(--accent); color: var(--on-accent); }
.site-footer {
  margin-top: 64px; padding: 26px 0 38px;
  border-top: 1px solid var(--line);
  font-size: 13px; color: var(--secondary);
}
.footer-row { display: flex; flex-wrap: wrap; gap: 12px 24px; justify-content: space-between; align-items: center; }
.footer-links { display: flex; flex-wrap: wrap; gap: 16px; }
@media (max-width: 780px) {
  .brand-sub, .top-links { display: none; }
  .topbar-inner { height: 60px; }
}
`;

const THEME_INIT_SCRIPT = `<script>
  const themeKey = 'everyindex.guides.theme';
  function applyTheme(v) {
    document.documentElement.dataset.theme = ['light', 'dark', 'system'].includes(v) ? v : 'dark';
  }
  try { applyTheme(localStorage.getItem(themeKey) || 'dark'); } catch { applyTheme('dark'); }
</script>`;

const THEME_BIND_SCRIPT = `
  const themeSel = document.getElementById('theme');
  if (themeSel) {
    themeSel.value = document.documentElement.dataset.theme || 'dark';
    themeSel.addEventListener('change', () => {
      applyTheme(themeSel.value);
      try { localStorage.setItem(themeKey, themeSel.value); } catch {}
    });
  }
  document.querySelectorAll('.copy').forEach((btn) => btn.addEventListener('click', async () => {
    const orig = btn.textContent;
    try { await navigator.clipboard.writeText(btn.dataset.copy || ''); btn.textContent = 'Copied'; }
    catch { btn.textContent = 'Select & copy'; }
    setTimeout(() => { btn.textContent = orig; }, 1400);
  }));
`;

// ---------------------------------------------------------------- Portal HTML
export function buildPortalHtml(data) {
  const v = data.video;
  const f = data.facts;
  const cardsHtml = data.guides.map((g) => {
    const searchBlob = [g.title, g.shortTitle, g.category, g.summary, ...g.keywords].join(' ').toLowerCase();
    return `
      <article class="guide-card panel" data-search="${esc(searchBlob)}" data-category="${esc(g.category.toLowerCase())}">
        <div class="gc-top">
          <span class="gc-num">${esc(g.num)}</span>
          <span class="gc-cat">${esc(g.category)}</span>
          <span class="gc-time">${esc(g.readTime)}</span>
        </div>
        <h3><a href="${esc(g.slug)}/index.html">${esc(g.title)}</a></h3>
        <p>${esc(g.summary)}</p>
        <div class="gc-tags">${g.keywords.slice(0, 5).map((k) => `<span>${esc(k)}</span>`).join('')}</div>
        <div class="gc-foot">
          <a class="gc-open" href="${esc(g.slug)}/index.html">Open guide &rarr;</a>
          <a class="gc-md" href="${esc(g.slug)}/GUIDE.md">Markdown</a>
        </div>
      </article>`;
  }).join('');

  const categories = [...new Set(data.guides.map((g) => g.category))];

  const durationSec = Math.round(v.duration || 56);
  const first = v.chapters[0];
  const useSheet = v.sheet && first && v.chapters.every(c => Number.isInteger(c.tile));
  const videoSection = `
    <section class="section" id="video">
      <div class="sec-head">
        <div>
          <h2 id="tour-title">The ${durationSec}-second tour</h2>
        </div>
        <div class="sec-meta">${v.chapters.length} chapters · Illustrated with real search results</div>
      </div>
      <div class="video-panel panel">
        <div class="video-grid">
          <div class="player-wrap">
            <video id="guide-video" controls playsinline preload="metadata"${v.poster ? ` poster="${esc(v.poster)}"` : ''} src="${esc(v.src)}" aria-label="Everyindex product walkthrough video"></video>
            <div class="video-missing" id="video-missing" hidden>
              ${useSheet ? `<div class="still"><img src="${esc(v.sheet)}" alt="" width="2560" height="720"></div>` :
                v.poster ? `<img src="${esc(v.poster)}" alt="Everyindex walkthrough poster" width="1920" height="1080">` : ''}
            </div>
            <div class="chapter-caption" id="chapter-caption" aria-live="polite">
              <strong id="chapter-caption-label">${esc(v.chapters[0]?.label || '0:00')} · ${esc(v.chapters[0]?.name || 'Meet Everyindex')}</strong>
              <span id="chapter-caption-text">${esc(first?.takeaway || '')}</span>
              <a id="chapter-guide" href="${esc(first?.href || '#guides')}">${esc(first?.action || 'Browse guides')} &rarr;</a>
            </div>
          </div>
          <div class="chapter-rail" aria-label="Video chapters">
            <div class="cr-head">Chapters</div>
            ${v.chapters.map((c, idx) => `<button class="ch" type="button" data-seek="${c.t}" data-tile="${c.tile ?? ''}" data-guide="${esc(c.href || '#guides')}" data-action="${esc(c.action || 'Browse guides')}" data-title="${esc(c.label + ' · ' + c.name)}" data-takeaway="${esc(c.takeaway || '')}"${idx === 0 ? ' aria-current="time"' : ''}><strong>${esc(c.label)}</strong><span>${esc(c.name)}</span></button>`).join('')}
          </div>
        </div>
        <div class="video-foot">
          <span id="still-note" hidden>Showing stills from the film. Select a chapter to explore.</span>
          <a href="https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-explainer.mp4">Download film</a>
          <a href="https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-guides.pdf">Download PDF</a>
          <a href="video/production.md">Production notes</a>
          ${v.sheet ? `<a href="${esc(v.sheet)}">Contact sheet</a>` : ''}
          ${v.poster ? `<a href="${esc(v.poster)}">Poster</a>` : ''}
        </div>
      </div>
    </section>`;

  return trimLines(`<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Everyindex Guides · v${esc(data.version)}</title>
<link rel="icon" href="${mark}">
${THEME_INIT_SCRIPT}
<style>
${SHARED_CSS}
.hero { padding: clamp(28px, 4vw, 52px) 0 32px; display:flex; flex-wrap:wrap; gap:24px; align-items:center; justify-content:space-between; }
.hero h1 { font:700 clamp(36px, 4.5vw, 60px)/1.05 var(--display); letter-spacing:-.045em; text-wrap:balance; }
.hero p { font-size:clamp(16px, 1.35vw, 19px); color:var(--body); margin-top:14px; max-width:700px; text-wrap:pretty; }
.hero-actions { display:flex; flex-wrap:wrap; gap:10px; }
.capture { margin-top:24px; }
.capture summary { cursor:pointer; color:var(--accent); font-size:14px; }
.proof-box { margin-top:12px; padding: 20px 22px; display: grid; gap: 12px; }
.proof-row { display: flex; justify-content: space-between; align-items: baseline; gap: 12px; padding-bottom: 10px; border-bottom: 1px solid var(--line); font-size: 13.5px; }
.proof-row:last-child { padding-bottom: 0; border-bottom: 0; }
.proof-row span { color: var(--secondary); }
.proof-row b { font-family: var(--mono); color: var(--ink); font-weight: 600; }
.proof-row b.ok { color: var(--ok); }
.section { padding: 22px 0 18px; border-top: 1px solid var(--line); }
.sec-head { display: flex; flex-wrap: wrap; justify-content: space-between; align-items: flex-end; gap: 14px; margin-bottom: 20px; }
.sec-head h2 { font-family: var(--display); font-size: clamp(24px, 2.7vw, 34px); letter-spacing: -0.03em; margin-top: 6px; }
.sec-meta { font-size: 13.5px; color: var(--secondary); }
.video-panel { overflow: hidden; }
.video-grid { display: grid; grid-template-columns: minmax(0, 1fr) 310px; align-items: stretch; }
.player-wrap { min-width:0; background:var(--surface); }
.player-wrap video, .video-missing img { display: block; width: 100%; aspect-ratio: 16 / 9; height: auto; }
.player-wrap [hidden] { display: none; }
#video-missing .still { aspect-ratio:16/9; overflow:hidden; }
#video-missing .still img { width:400%; max-width:none; height:200%; aspect-ratio:auto; }
#chapter-guide { font-weight:600; }
#chapter-caption-text { flex-basis:100%; }
.chapter-caption { padding: 13px 18px; background: var(--surface); border-top: 1px solid var(--line); display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px 14px; font-size: 14.5px; line-height: 1.45; color: var(--body); }
.chapter-caption strong { font: 600 12.5px var(--mono); color: var(--accent); text-transform: uppercase; letter-spacing: 0.04em; flex: 0 1 auto; }
.chapter-rail { padding: 14px; border-left: 1px solid var(--line); display: flex; flex-direction: column; gap: 4px; background: var(--surface); }
.cr-head { font: 600 12px var(--mono); text-transform: uppercase; letter-spacing: 0.08em; color: var(--secondary); padding: 4px 10px 8px; }
.ch { display: flex; gap: 10px; padding: 9px 10px; border-radius: 6px; text-align: left; font-size: 15px; color: var(--body); line-height: 1.3; min-height:45px; align-items:center; }
.ch:hover { background: var(--toolbar); color: var(--ink); }
.ch[aria-current="time"] { background: var(--tint); color: var(--ink); }
.ch strong { font: 600 12px var(--mono); color: var(--accent); flex: none; }
.video-foot { justify-content:flex-end; padding: 11px 18px; border-top: 1px solid var(--line); font-size: 12.5px; color: var(--secondary); display: flex; flex-wrap: wrap; gap: 16px; align-items: center; }
#still-note { margin-right:auto; }
.filter-bar { display: flex; flex-wrap: wrap; gap: 12px; align-items: center; justify-content: space-between; margin-bottom: 22px; }
.search-wrap { position: relative; flex: 1 1 320px; max-width: 520px; }
.search-input {
  width: 100%; padding: 11px 14px; border-radius: 8px;
  border: 1px solid var(--edge); background: var(--surface); color: var(--ink);
  font: 14.5px var(--sans);
}
.search-input::placeholder { color: var(--secondary); }
.cat-pills { display: flex; flex-wrap: wrap; gap: 6px; }
.cat-pill {
  font: 500 13px var(--mono); padding: 6px 11px; border-radius: 999px;
  border: 1px solid var(--line); background: var(--surface); color: var(--body);
}
.cat-pill:hover, .cat-pill[aria-pressed="true"] {
  background: var(--tint); border-color: var(--tint-border); color: var(--accent);
}
.guide-grid { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 18px; }
.guide-card { padding: 22px 24px; display: flex; flex-direction: column; gap: 12px; transition: border-color 0.15s ease; }
.guide-card:hover { border-color: var(--accent); }
.guide-card[hidden] { display: none; }
.gc-top { display: flex; align-items: center; gap: 10px; font: 600 12px var(--mono); }
.gc-num { background: var(--tint); border: 1px solid var(--tint-border); color: var(--accent); padding: 2px 8px; border-radius: 5px; }
.gc-cat { color: var(--slate); text-transform: uppercase; letter-spacing: 0.06em; }
.gc-time { margin-left: auto; color: var(--secondary); font-weight: 500; }
.guide-card h3 { font-family: var(--display); font-size: 21px; letter-spacing: -0.025em; line-height: 1.24; }
.guide-card h3 a { color: var(--ink); }
.guide-card h3 a:hover { color: var(--accent); }
.guide-card p { font-size: 14.5px; color: var(--body); flex: 1; }
.gc-tags { display: flex; flex-wrap: wrap; gap: 6px; }
.gc-tags span { font: 12px var(--mono); color: var(--secondary); background: var(--toolbar); padding: 3px 8px; border-radius: 4px; }
.gc-foot { display: flex; align-items: center; justify-content: space-between; padding-top: 12px; border-top: 1px solid var(--line); font-size: 13.5px; }
.gc-open { font-weight: 600; color: var(--accent); }
.gc-md { font: 12.5px var(--mono); color: var(--secondary); }
.empty-state { padding: 28px; text-align: center; color: var(--secondary); border: 1px dashed var(--edge); border-radius: 8px; }
.empty-state[hidden] { display: none; }
.captured-note { margin-top: 22px; font-size: 13px; color: var(--secondary); }
.quick-strip { margin-top: 28px; padding: 18px 22px; display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 14px; }
.quick-cmd { font: 14px var(--mono); color: var(--ink); overflow-wrap: anywhere; }
.quick-cmd span { color: var(--accent); margin-right: 8px; }
@media (max-width: 980px) {
  .hero { gap:18px; }
  .video-grid { grid-template-columns: minmax(0, 1fr); }
  .chapter-rail { border-left: 0; border-top: 1px solid var(--line); display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .cr-head { grid-column: 1 / -1; }
}
@media (max-width: 720px) {
  .guide-grid, .chapter-rail { grid-template-columns: minmax(0, 1fr); }
}
</style>
</head>
<body>
<header class="topbar">
  <div class="wrap topbar-inner">
    <a class="brand" href="index.html">
      <img src="${mark}" alt="">
      <span>Everyindex</span>
      <span class="brand-sub">Guides · v${esc(data.version)}</span>
    </a>
    <nav class="top-links" aria-label="Portal navigation">
      <a href="#video">Walkthrough</a>
      <a href="#guides">7 Guides</a>
      <a href="README.md">Markdown</a>
      <a href="../evals/report.md">Evals</a>
    </nav>
    <div class="top-controls">
      <select id="theme" aria-label="Color theme">
        <option value="dark">Obsidian</option>
        <option value="light">Paper</option>
        <option value="system">System</option>
      </select>
    </div>
  </div>
</header>

<main class="wrap">
  <section class="hero">
    <div>
      <h1>Find what you remember.</h1>
      <p>Search by a scene, a name or a line from a slide. Everyindex builds a local index on macOS or Linux and leaves your files untouched.</p>
    </div>
    <div class="hero-actions">
      <a class="btn btn-primary" href="getting-started/index.html">Get started</a>
      <a class="btn" href="#guides">Browse all ${data.guides.length} guides</a>
    </div>
  </section>

  ${videoSection}

  <section class="section" id="guides">
    <div class="sec-head">
      <div>
        <div class="eyebrow">Modular guides</div>
        <h2>Choose a workflow</h2>
      </div>
      <div class="sec-meta" id="guide-count">Showing ${data.guides.length} of ${data.guides.length} guides</div>
    </div>

    <div class="filter-bar">
      <div class="search-wrap">
        <input id="guide-search" class="search-input" type="search" placeholder="Filter guides by topic, command, or source (e.g. executor, systemd, omlx, raycast)..." aria-label="Search guides">
      </div>
      <div class="cat-pills" role="group" aria-label="Filter by category">
        <button class="cat-pill" type="button" data-cat="all" aria-pressed="true">All (${data.guides.length})</button>
        ${categories.map((c) => `<button class="cat-pill" type="button" data-cat="${esc(c.toLowerCase())}" aria-pressed="false">${esc(c)}</button>`).join('')}
      </div>
    </div>

    <div class="guide-grid" id="guide-grid">${cardsHtml}</div>
    <div class="empty-state" id="empty-state" hidden>No guides match that filter. Clear the search box or select All.</div>

    <div class="quick-strip panel">
      <div class="quick-cmd"><span>$</span>curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash &amp;&amp; eidx setup</div>
      <button class="copy" type="button" data-copy="curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash && eidx setup">Copy install</button>
    </div>

    <details class="capture">
      <summary>How we checked the examples</summary>
      <p class="captured-note">${inline(data.capturedNote)}</p>
    <aside class="proof-box panel" aria-label="Verified capture facts">
      <div class="proof-row"><span>Binary captured</span><b>eidx ${esc(data.version)}</b></div>
      <div class="proof-row"><span>Source files copied</span><b class="ok">${f.filesCopied}</b></div>
      <div class="proof-row"><span>Source files modified</span><b class="ok">${f.filesModified} (SHA-1 verified)</b></div>
      <div class="proof-row"><span>Idle re-sync</span><b>${f.idleSkipped} skipped in ${f.sync2Ms} ms</b></div>
      <div class="proof-row"><span>MCP file-mutating tools</span><b class="ok">0 (search, peek, triage)</b></div>
    </aside>
    </details>
  </section>
</main>

<footer class="site-footer">
  <div class="wrap footer-row">
    <span>Everyindex · Local, private, read-only, agent-first multimodal index</span>
    <div class="footer-links">
      <a href="README.md">Guides Markdown</a>
      <a href="video/production.md">Video production</a>
      <a href="../evals/report.md">Evals report</a>
      <a href="../README.md">Repository README</a>
    </div>
  </div>
</footer>

<script>
${THEME_BIND_SCRIPT}
  // Instant guide search & category filtering.
  const searchInput = document.getElementById('guide-search');
  const cards = [...document.querySelectorAll('.guide-card')];
  const catButtons = [...document.querySelectorAll('.cat-pill')];
  const countEl = document.getElementById('guide-count');
  const emptyEl = document.getElementById('empty-state');
  let activeCat = 'all';

  function filterGuides() {
    const q = (searchInput?.value || '').trim().toLowerCase();
    const terms = q ? q.split(/\\s+/) : [];
    let visible = 0;
    for (const card of cards) {
      const catOk = activeCat === 'all' || card.dataset.category === activeCat;
      const text = card.dataset.search || '';
      const qOk = terms.every((t) => text.includes(t));
      const show = catOk && qOk;
      card.hidden = !show;
      if (show) visible++;
    }
    if (countEl) countEl.textContent = 'Showing ' + visible + ' of ' + cards.length + ' guides';
    if (emptyEl) emptyEl.hidden = visible > 0;
  }
  searchInput?.addEventListener('input', filterGuides);
  catButtons.forEach((btn) => btn.addEventListener('click', () => {
    activeCat = btn.dataset.cat || 'all';
    catButtons.forEach((b) => b.setAttribute('aria-pressed', String(b === btn)));
    filterGuides();
  }));

  // Embedded product walkthrough video with clickable chapters & missing-MP4 fallback.
  const vid = document.getElementById('guide-video');
  const missing = document.getElementById('video-missing');
  let vidFailed = false;
  if (vid) {
    const chBtns = [...document.querySelectorAll('.ch[data-seek]')];
    const capLabel = document.getElementById('chapter-caption-label');
    const capText = document.getElementById('chapter-caption-text');
    const guide = document.getElementById('chapter-guide');
    const still = missing.querySelector('.still img');
    let selected;
    const syncChapter = (active) => {
      if (!active || active === selected) return;
      selected = active;
      guide.href = active.dataset.guide;
      guide.textContent = active.dataset.action + ' →';
      if (still) {
        const tile = Number(active.dataset.tile);
        still.style.transform = 'translate(' + (-25 * (tile % 4)) + '%, ' + (-50 * Math.floor(tile / 4)) + '%)';
        still.alt = active.dataset.title;
      }
      for (const b of chBtns) {
        if (b === active) b.setAttribute('aria-current', 'time');
        else b.removeAttribute('aria-current');
      }
      if (capLabel && active.dataset.title) capLabel.textContent = active.dataset.title;
      if (capText && active.dataset.takeaway) capText.textContent = active.dataset.takeaway;
    };
    const showMissing = () => {
      if (vidFailed) return;
      vidFailed = true;
      vid.hidden = true;
      missing.hidden = false;
      document.getElementById('tour-title').textContent = 'The illustrated tour';
      document.getElementById('still-note').hidden = false;
      syncChapter(selected || chBtns[0]);
    };
    vid.addEventListener('timeupdate', () => {
      if (vidFailed) return;
      const ms = Math.round(vid.currentTime * 1000);
      const active = chBtns.filter((b) => Math.round(Number(b.dataset.seek) * 1000) <= ms).at(-1);
      syncChapter(active);
    });
    vid.addEventListener('error', showMissing);
    if (vid.error) showMissing();
    chBtns.forEach((b) => b.addEventListener('click', () => {
      syncChapter(b);
      if (matchMedia('(max-width: 980px)').matches) {
        vid.closest('.player-wrap').scrollIntoView({ block: 'start' });
      }
      if (vidFailed) return;
      const t = Number(b.dataset.seek || 0);
      const go = () => { try { vid.currentTime = t; } catch {} vid.play().catch(() => {}); };
      if (vid.readyState >= 1) go();
      else { vid.addEventListener('loadedmetadata', go, { once: true }); vid.load(); }
    }));
  }
</script>
</body>
</html>
`);
}

// ---------------------------------------------------------------- Portal Markdown
export function buildPortalMarkdown(data) {
  const v = data.video;
  const L = [
    `# Everyindex Guides (v${data.version})`,
    '',
    'Open the interactive searchable portal at [`index.html`](index.html), or jump directly into any of the 7 task-oriented guides below.',
    '',
    `> ${data.capturedNote}`,
    '',
    '## Walkthrough Video',
    '',
  ];
  if (v.poster) L.push(`[![Everyindex walkthrough poster](${v.poster})](${v.poster})`, '');
  L.push(
    `[Open the ${Math.round(v.duration || 56)}-second tour](index.html#video) to follow a search from a remembered detail to the exact slide in a recording. Each chapter links to the matching guide. Without the local MP4, the same controls step through stills from the film.`,
    '',
    `[Download film](https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-explainer.mp4) · [Download PDF](https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-guides.pdf) · [Production notes](video/production.md) · [Contact sheet](video/out/contact-sheet.png) · Render locally with \`${v.renderCmd}\`.`,
    '',
    '| Time | Chapter |',
    '| --- | --- |',
  );
  for (const c of v.chapters) L.push(`| ${c.label} | ${c.href ? `[${c.name}](${c.href})` : c.name} |`);
  L.push('', '## The 7 Modular Guides', '', '| # | Guide | Category | Summary |', '| --- | --- | --- | --- |');
  for (const g of data.guides) {
    L.push(`| ${g.num} | [${g.title}](${g.slug}/GUIDE.md) ([HTML](${g.slug}/index.html)) | ${g.category} | ${g.summary} |`);
  }
  L.push(
    '',
    '## Rebuilding & QA',
    '',
    '```bash',
    '# Rebuild HTML portal, 7 guides, annotated plates, widescreen PDF, and run Ardia desktop+mobile QA',
    'node guides/build.mjs',
    '',
    '# Re-capture all real eidx outputs from scratch against isolated synthetic fixtures first',
    'node guides/build.mjs --capture',
    '```',
    '',
  );
  return trimLines(L.join('\n'));
}

// ---------------------------------------------------------------- Individual Guide HTML
export function buildGuideHtml(data, guide, idx, altById) {
  const prev = idx > 0 ? data.guides[idx - 1] : null;
  const next = idx < data.guides.length - 1 ? data.guides[idx + 1] : null;

  const stepsHtml = guide.steps.map((st, si) => `
    <article class="step" id="step-${si + 1}">
      <div class="step-media">
        <button class="zoom" type="button" data-src="../annotated/${esc(st.plate)}.png" data-cap="${esc(`${guide.num}.${si + 1} ${st.title}`)}" aria-label="Enlarge ${esc(st.title)}">
          <img src="../annotated/${esc(st.plate)}.png" loading="lazy" width="1440" height="900" alt="${esc(altById[st.plate] || st.title)}">
          <span class="zoom-tag">Enlarge plate</span>
        </button>
      </div>
      <div class="step-copy">
        <div class="eyebrow">Step ${si + 1} of ${guide.steps.length}</div>
        <h2>${esc(st.title)}</h2>
        ${st.paragraphs.map((p) => `<p>${inline(p)}</p>`).join('')}
        ${st.bullets?.length ? `<ul class="facts">${st.bullets.map((b) => `<li><strong>${esc(b.label)}</strong><span>${inline(b.desc)}</span></li>`).join('')}</ul>` : ''}
        ${st.note ? `<div class="callout"><strong>${esc(st.note.kicker)}:</strong> ${inline(st.note.text)}</div>` : ''}
        <div class="cli panel">
          <div class="cli-head"><span>Commands</span><button class="copy" type="button" data-copy="${esc(st.cli)}">Copy</button></div>
          <pre><code>${esc(st.cli)}</code></pre>
        </div>
      </div>
    </article>`).join('');

  const refTable = guide.table ? `
    <section class="ref panel" id="reference">
      <div class="eyebrow">Quick reference</div>
      <h2>${esc(guide.table.title)}</h2>
      <div class="ref-scroll"><table>
        <thead><tr>${guide.table.headers.map((h) => `<th>${esc(h)}</th>`).join('')}</tr></thead>
        <tbody>${guide.table.rows.map((r) => `<tr>${r.map((c) => `<td>${inline(c)}</td>`).join('')}</tr>`).join('')}</tbody>
      </table></div>
    </section>` : '';

  return trimLines(`<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(guide.title)} · Everyindex Guides</title>
<link rel="icon" href="${mark}">
${THEME_INIT_SCRIPT}
<style>
${SHARED_CSS}
.crumb { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 22px 0 8px; font: 13px var(--mono); color: var(--secondary); }
.guide-head { padding: 14px 0 32px; border-bottom: 1px solid var(--line); }
.guide-head h1 { font-family: var(--display); font-size: clamp(32px, 4.2vw, 48px); font-weight: 700; letter-spacing: -0.035em; line-height: 1.1; margin: 10px 0 14px; }
.guide-head .lead { font-size: clamp(16px, 1.35vw, 18.5px); color: var(--body); max-width: 780px; }
.guide-meta { display: flex; flex-wrap: wrap; gap: 10px; margin-top: 18px; }
.meta-pill { font: 12.5px var(--mono); padding: 4px 10px; border-radius: 5px; background: var(--surface); border: 1px solid var(--line); color: var(--secondary); }
.step { display: grid; grid-template-columns: minmax(0, 1.38fr) minmax(0, 1fr); gap: 36px; padding: 38px 0; border-bottom: 1px solid var(--line); align-items: start; }
.step-media { position: sticky; top: 88px; }
.zoom { display: block; width: 100%; cursor: zoom-in; text-align: right; }
.zoom img { display: block; width: 100%; height: auto; border-radius: 8px; border: 1px solid var(--edge); }
.zoom-tag { display: inline-block; margin-top: 8px; font: 600 12px var(--mono); color: var(--accent); padding: 4px 10px; border-radius: 5px; background: var(--surface); border: 1px solid var(--line); }
.zoom:hover .zoom-tag { background: var(--accent); color: var(--on-accent); border-color: var(--accent); }
.step-copy h2 { font-family: var(--display); font-size: clamp(22px, 2.2vw, 28px); letter-spacing: -0.025em; line-height: 1.18; margin: 8px 0 14px; }
.step-copy p { font-size: 15.5px; color: var(--body); margin-bottom: 12px; }
.step-copy strong, td strong { color: var(--ink); font-weight: 600; }
.facts { list-style: none; margin: 14px 0; }
.facts li { display: grid; grid-template-columns: 118px 1fr; gap: 10px; padding: 9px 0; border-top: 1px solid var(--line); font-size: 14px; color: var(--body); }
.callout { margin: 14px 0; padding: 13px 15px; border-radius: 6px; background: var(--tint); border: 1px solid var(--tint-border); font-size: 14px; color: var(--body); }
.cli { margin-top: 16px; overflow: hidden; }
.cli-head { display: flex; align-items: center; justify-content: space-between; padding: 7px 12px; background: var(--toolbar); border-bottom: 1px solid var(--line); font: 600 12.5px var(--mono); color: var(--secondary); }
.cli pre { padding: 14px; font: 13px/1.55 var(--mono); white-space: pre-wrap; overflow-wrap: anywhere; color: var(--ink); }
.cli pre code { padding: 0; background: transparent; color: inherit; font: inherit; }
.ref { margin-top: 38px; padding: 24px 26px; }
.ref h2 { font-family: var(--display); font-size: 24px; letter-spacing: -0.025em; margin: 6px 0 16px; }
.ref-scroll { overflow-x: auto; }
table { width: 100%; min-width: 520px; border-collapse: collapse; font-size: 14px; }
th, td { text-align: left; vertical-align: top; padding: 11px 14px; border-bottom: 1px solid var(--line); color: var(--body); }
th { background: var(--toolbar); color: var(--ink); font-weight: 600; }
.pager { margin-top: 36px; display: grid; grid-template-columns: 1fr 1fr; gap: 14px; }
.pager-card { padding: 16px 20px; display: flex; flex-direction: column; gap: 4px; }
.pager-card:hover { border-color: var(--accent); }
.pager-card small { font: 12px var(--mono); color: var(--secondary); text-transform: uppercase; letter-spacing: 0.06em; }
.pager-card strong { font-size: 16px; color: var(--ink); }
.pager-card.right { text-align: right; }
dialog { margin: auto; padding: 12px; border-radius: 8px; max-width: 96vw; max-height: 94vh; color: var(--ink); }
dialog::backdrop { background: rgba(6, 9, 10, 0.78); backdrop-filter: blur(8px); }
dialog img { display: block; max-width: calc(96vw - 28px); max-height: 82vh; border-radius: 6px; }
.lb-bar { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin-top: 10px; font-size: 13px; color: var(--secondary); }
@media (max-width: 980px) {
  .step { grid-template-columns: minmax(0, 1fr); gap: 22px; }
  .step-media { position: static; }
}
@media (max-width: 640px) {
  .facts li { grid-template-columns: 1fr; gap: 2px; }
  .pager { grid-template-columns: 1fr; }
  .pager-card.right { text-align: left; }
  .ref { padding: 16px; }
}
</style>
</head>
<body>
<header class="topbar">
  <div class="wrap topbar-inner">
    <a class="brand" href="../index.html">
      <img src="${mark}" alt="">
      <span>Everyindex</span>
      <span class="brand-sub">Guide ${esc(guide.num)} / 07</span>
    </a>
    <nav class="top-links" aria-label="Guide navigation">
      <a href="../index.html">All 7 Guides</a>
      <a href="../index.html#video">Walkthrough</a>
      <a href="GUIDE.md">Markdown</a>
    </nav>
    <div class="top-controls">
      <select id="theme" aria-label="Color theme">
        <option value="dark">Obsidian</option>
        <option value="light">Paper</option>
        <option value="system">System</option>
      </select>
    </div>
  </div>
</header>

<main class="wrap">
  <nav class="crumb" aria-label="Breadcrumb">
    <a href="../index.html">Guides Portal</a>
    <span aria-hidden="true">/</span>
    <span>${esc(guide.num)} · ${esc(guide.shortTitle)}</span>
  </nav>

  <header class="guide-head">
    <div class="eyebrow">Guide ${esc(guide.num)} · ${esc(guide.category)}</div>
    <h1>${esc(guide.title)}</h1>
    <p class="lead">${inline(guide.lead)}</p>
    <div class="guide-meta">
      <span class="meta-pill">${esc(guide.readTime)} read</span>
      <span class="meta-pill">${guide.steps.length} annotated capture${guide.steps.length === 1 ? '' : 's'}</span>
      <span class="meta-pill">eidx v${esc(data.version)} · ${esc(data.capturedOn)}</span>
      <a class="meta-pill" href="GUIDE.md">Read GUIDE.md</a>
    </div>
  </header>

  ${stepsHtml}
  ${refTable}

  <nav class="pager" aria-label="Adjacent guides">
    ${prev ? `<a class="pager-card panel" href="../${esc(prev.slug)}/index.html"><small>&larr; Previous · ${esc(prev.num)}</small><strong>${esc(prev.title)}</strong></a>` : `<a class="pager-card panel" href="../index.html"><small>&larr; Back</small><strong>All 7 Everyindex Guides</strong></a>`}
    ${next ? `<a class="pager-card panel right" href="../${esc(next.slug)}/index.html"><small>Next · ${esc(next.num)} &rarr;</small><strong>${esc(next.title)}</strong></a>` : `<a class="pager-card panel right" href="../index.html"><small>Portal &rarr;</small><strong>Return to Guides Portal</strong></a>`}
  </nav>
</main>

<footer class="site-footer">
  <div class="wrap footer-row">
    <span>Everyindex v${esc(data.version)} · Real synthetic captures (${esc(data.capturedOn)})</span>
    <div class="footer-links">
      <a href="../index.html">Portal</a>
      <a href="GUIDE.md">Markdown</a>
      <a href="../../evals/report.md">Evals</a>
      <a href="../../README.md">README</a>
    </div>
  </div>
</footer>

<dialog class="panel" id="lb" aria-label="Enlarged plate">
  <img id="lb-img" alt="">
  <div class="lb-bar"><span id="lb-cap"></span><button class="copy lb-close" type="button">Close</button></div>
</dialog>

<script>
${THEME_BIND_SCRIPT}
  const lb = document.getElementById('lb');
  const lbImg = document.getElementById('lb-img');
  const lbCap = document.getElementById('lb-cap');
  document.querySelectorAll('.zoom').forEach((b) => b.addEventListener('click', () => {
    lbImg.src = b.dataset.src;
    lbImg.alt = b.querySelector('img')?.alt || '';
    lbCap.textContent = b.dataset.cap || '';
    lb.showModal();
  }));
  lb.querySelector('.lb-close').addEventListener('click', () => lb.close());
  lb.addEventListener('click', (e) => { if (e.target === lb) lb.close(); });
</script>
</body>
</html>
`);
}

// ---------------------------------------------------------------- Individual Guide Markdown
export function buildGuideMarkdown(data, guide, altById) {
  const L = [
    `# ${guide.num}. ${guide.title}`,
    '',
    `[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **${guide.category}** · \`eidx ${data.version}\``,
    '',
    guide.lead,
    '',
  ];
  guide.steps.forEach((st, si) => {
    L.push(`## ${si + 1}. ${st.title}`, '');
    L.push(`![${altById[st.plate] || st.title}](../annotated/${st.plate}.png)`, '');
    for (const p of st.paragraphs) L.push(p, '');
    for (const b of st.bullets || []) L.push(`- **${b.label}:** ${b.desc}`);
    if (st.bullets?.length) L.push('');
    if (st.note) L.push(`> **${st.note.kicker}:** ${st.note.text}`, '');
    L.push('```bash', st.cli, '```', '');
  });
  if (guide.table) {
    L.push(`## ${guide.table.title}`, '');
    L.push(`| ${guide.table.headers.join(' | ')} |`, `| ${guide.table.headers.map(() => '---').join(' | ')} |`);
    for (const row of guide.table.rows) L.push(`| ${row.join(' | ')} |`);
    L.push('');
  }
  return trimLines(L.join('\n'));
}

// ---------------------------------------------------------------- 16:9 Widescreen PDF HTML
export function buildPdfHtml(data, { guidesDir, altById }) {
  const b64 = (p) => `data:image/png;base64,${fs.readFileSync(p).toString('base64')}`;
  const v = data.video;
  const pages = [];

  // Count pages: Cover (1) + Video sheet (1 if poster) + each guide's steps + reference summary
  const entries = [];
  let pg = 2;
  const toc = [];
  if (v.posterAbs && v.chapters.length) {
    entries.push({ kind: 'video', page: pg++ });
  }
  for (const g of data.guides) {
    toc.push({ num: g.num, title: g.shortTitle, cat: g.category, page: pg, id: g.slug });
    g.steps.forEach((st, si) => {
      entries.push({ kind: 'step', page: pg++, guide: g, st, si, id: si === 0 ? g.slug : '' });
    });
  }
  const total = pg - 1;

  const chrome = (pageNum, sectionLabel, body, id = '') => `
  <section class="page" ${id ? `id="${id}"` : ''} data-page="${pageNum}">
    <header class="run-head">
      <div class="rh-brand"><img src="${mark}" alt=""><span>Everyindex</span><span class="rh-sep">·</span><span class="rh-sub">Guides v${esc(data.version)}</span></div>
      <div class="rh-sec">${esc(sectionLabel)}</div>
    </header>
    <div class="page-main">${body}</div>
    <footer class="run-foot"><span>Everyindex · Local, private, read-only, agent-first</span><span class="rf-page">${String(pageNum).padStart(2, '0')} / ${String(total).padStart(2, '0')}</span></footer>
  </section>`;

  // Cover page
  pages.push(`
  <section class="page cover" data-page="1">
    <div class="cover-inner">
      <div class="cover-top">
        <div class="eyebrow"><img src="${mark}" alt=""> Everyindex v${esc(data.version)} · Visual Guides</div>
        <h1>Find it the way you remember it.</h1>
        <p class="cover-sub">Seven task-oriented guides backed by live captures from <code>eidx ${esc(data.version)}</code> on isolated synthetic fixtures (${esc(data.capturedOn)}). Zero source files copied or modified.</p>
      </div>
      <div class="toc-grid">
        ${toc.map((r) => `<a class="toc-item" href="#${esc(r.id)}"><span class="tn">${esc(r.num)}</span><div><strong>${esc(r.title)}</strong><small>${esc(r.cat)}</small></div><span class="tp">p. ${String(r.page).padStart(2, '0')}</span></a>`).join('')}
      </div>
    </div>
  </section>`);

  for (const e of entries) {
    if (e.kind === 'video') {
      pages.push(chrome(e.page, 'Product Walkthrough · 1080p', `
      <div class="split">
        <div class="media"><img src="${b64(v.posterAbs)}" alt="Walkthrough poster"></div>
        <aside class="copy">
          <div class="cp-kicker">Product Walkthrough · ${Math.round(v.duration || 66)}s</div>
          <h2>Seven-chapter product film</h2>
          <div class="cp-body">
            <p>Open <code>guides/index.html</code> to play the film or step through the chapter stills. Each chapter links to the relevant guide.</p>
            <p>Editable project and build commands live under <code>guides/video/production.md</code>.</p>
          </div>
          <ul class="chap">${v.chapters.map((c) => `<li><b>${esc(c.label)}</b><span>${esc(c.name)}</span></li>`).join('')}</ul>
        </aside>
      </div>`, 'video'));
    } else if (e.kind === 'step') {
      const g = e.guide;
      const st = e.st;
      pages.push(chrome(e.page, `Guide ${g.num} · ${g.title}`, `
      <div class="split">
        <div class="media"><img src="${b64(path.join(guidesDir, 'annotated', `${st.plate}.png`))}" alt="${esc(altById[st.plate] || st.title)}"></div>
        <aside class="copy">
          <div class="cp-kicker"><span class="num">${esc(g.num)}</span> Step ${e.si + 1} of ${g.steps.length} · ${esc(g.category)}</div>
          <h2>${esc(st.title)}</h2>
          <div class="cp-body">${st.paragraphs.map((p) => `<p>${inline(p)}</p>`).join('')}</div>
          ${st.bullets?.length ? `<ul class="facts">${st.bullets.slice(0, 3).map((b) => `<li><strong>${esc(b.label)}</strong><span>${inline(b.desc)}</span></li>`).join('')}</ul>` : ''}
        </aside>
      </div>`, e.id));
    }
  }

  const pdfCss = `
    ${themeCss}
    @page { size: 13.3333in 7.5in; margin: 0; }
    body { -webkit-print-color-adjust: exact; print-color-adjust: exact; background: var(--base); }
    .page { width: 1280px; height: 720px; overflow: hidden; display: flex; flex-direction: column; padding: 24px 38px 20px; break-after: page; background: var(--base); }
    .page:last-child { break-after: auto; }
    .run-head, .run-foot { flex: none; display: flex; align-items: center; justify-content: space-between; font-size: 12.5px; }
    .run-head { height: 30px; padding-bottom: 10px; border-bottom: 1px solid var(--line); margin-bottom: 14px; }
    .rh-brand { display: flex; align-items: center; gap: 8px; font-size: 14.5px; font-weight: 700; }
    .rh-brand img { width: 22px; height: 22px; }
    .rh-sep, .rh-sub { color: var(--secondary); font-weight: 500; }
    .rh-sec, .cp-kicker { color: var(--accent); font: 600 12px var(--mono); text-transform: uppercase; letter-spacing: 0.06em; }
    .page-main { flex: 1; min-height: 0; display: flex; align-items: center; justify-content: center; }
    .run-foot { height: 22px; padding-top: 8px; margin-top: 12px; border-top: 1px solid var(--line); color: var(--secondary); }
    .rf-page { font: 12px var(--mono); }
    .cover { justify-content: center; background: var(--aura), var(--base); }
    .cover-inner { width: 1180px; margin: 0 auto; display: flex; flex-direction: column; gap: 34px; }
    .eyebrow { display: flex; align-items: center; gap: 12px; font: 600 15px var(--mono); text-transform: uppercase; letter-spacing: 0.08em; color: var(--accent); }
    .eyebrow img { width: 34px; height: 34px; }
    .cover h1 { font-family: var(--display); font-size: 66px; letter-spacing: -0.045em; line-height: 1.05; margin: 14px 0; }
    .cover-sub { font-size: 19px; color: var(--body); max-width: 820px; line-height: 1.45; }
    .toc-grid { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px; border-top: 1px solid var(--edge); padding-top: 22px; }
    .toc-item { display: flex; align-items: flex-start; gap: 10px; padding: 12px 14px; background: var(--surface); border: 1px solid var(--line); border-radius: 6px; color: var(--ink); }
    .tn { font: 700 13px var(--mono); color: var(--accent); }
    .toc-item strong { display: block; font-size: 14px; line-height: 1.25; }
    .toc-item small { display: block; font: 11.5px var(--mono); color: var(--secondary); margin-top: 3px; }
    .tp { margin-left: auto; font: 12px var(--mono); color: var(--secondary); white-space: nowrap; }
    .split { width: 100%; height: 100%; display: grid; grid-template-columns: 770px 1fr; gap: 26px; align-items: center; }
    .media { width: 770px; display: flex; align-items: center; justify-content: center; }
    .media img { display: block; width: 770px; height: auto; border-radius: 6px; border: 1px solid var(--edge); }
    .copy { padding: 8px 0 8px 8px; max-height: 580px; overflow: hidden; }
    .cp-kicker { display: flex; align-items: center; gap: 8px; margin-bottom: 8px; }
    .num { background: var(--accent); color: var(--on-accent); padding: 2px 7px; border-radius: 4px; font-weight: 700; }
    .copy h2 { font-family: var(--display); font-size: 26px; letter-spacing: -0.03em; line-height: 1.15; margin-bottom: 12px; }
    .cp-body { display: flex; flex-direction: column; gap: 8px; }
    .cp-body p { font-size: 13.5px; line-height: 1.44; color: var(--body); }
    .facts { list-style: none; margin-top: 12px; }
    .facts li { display: grid; grid-template-columns: 92px 1fr; gap: 8px; padding: 7px 0; border-top: 1px solid var(--line); font-size: 12.5px; line-height: 1.38; color: var(--body); }
    .chap { list-style: none; margin-top: 14px; }
    .chap li { display: flex; gap: 12px; padding: 7px 2px; border-top: 1px solid var(--line); font-size: 13px; color: var(--body); }
    .chap b { font: 600 12px var(--mono); color: var(--accent); }
  `;

  const html = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Everyindex Guides v${esc(data.version)}</title><style>${pdfCss}</style></head><body>${pages.join('\n')}</body></html>`;
  return { html, total };
}

export const PDF_QA_SCRIPT = `
(() => {
  const secs = [...document.querySelectorAll('.page')];
  const imgs = [...document.querySelectorAll('img')];
  const broken = imgs.filter((i) => !i.complete || i.naturalWidth === 0).map((i) => i.alt || i.src.slice(0, 40));
  const issues = [];
  secs.forEach((sec, idx) => {
    const n = idx + 1;
    const sr = sec.getBoundingClientRect();
    if (sec.scrollWidth > sec.clientWidth + 1 || sec.scrollHeight > sec.clientHeight + 1) {
      issues.push({ page: n, kind: 'page-overflow' });
    }
    for (const el of sec.querySelectorAll('.copy, .cp-body, .cover-inner')) {
      if (el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1) {
        issues.push({ page: n, kind: 'clipped', cls: el.className });
      }
    }
    const head = sec.querySelector('.run-head');
    const foot = sec.querySelector('.run-foot');
    if (head && foot) {
      const hr = head.getBoundingClientRect();
      const fr = foot.getBoundingClientRect();
      for (const el of sec.querySelectorAll('.media img, .copy')) {
        const er = el.getBoundingClientRect();
        if (er.top < hr.bottom + 2) issues.push({ page: n, kind: 'hits-head', cls: el.className });
        if (er.bottom > fr.top - 2) issues.push({ page: n, kind: 'hits-foot', cls: el.className });
        if (er.left < sr.left + 16 || er.right > sr.right - 16) issues.push({ page: n, kind: 'hits-edge', cls: el.className });
      }
      const m = sec.querySelector('.media');
      const c = sec.querySelector('.copy');
      if (m && c && m.getBoundingClientRect().right > c.getBoundingClientRect().left - 10) {
        issues.push({ page: n, kind: 'split-overlap' });
      }
    }
  });
  return { pages: secs.length, imgs: imgs.length, broken, issues };
})()`;
