// Interactive HTML, Markdown companion, and 16:9 PDF page HTML.
import fs from 'node:fs';
import path from 'node:path';
import { drawing } from '../../marketing/assets/diagrams.mjs';
import { signal } from '../../marketing/assets/signal.mjs';
import { mark, phosphorCss } from './brand.mjs';

const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
export const inline = (s) => esc(s)
  .replace(/\*\*(.+?)\*\*/g, '<strong>$1</strong>')
  .replace(/`([^`]+)`/g, '<code>$1</code>');
const pad2 = (n) => String(n).padStart(2, '0');

// ---------------------------------------------------------------- Markdown
export function buildMarkdown(spec) {
  const L = [];
  L.push(`# ${spec.title}`, '');
  L.push(`**${spec.subtitle}**`, '');
  const v = spec.video;
  L.push('Open the interactive version at [`index.html`](index.html) or the widescreen PDF, which ships as a [GitHub release asset](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf).', '');
  L.push(`> ${spec.audience}. ${spec.capturedNote}`, '');
  if (v.chapters.length) {
    L.push('## Walkthrough video', '');
    if (v.poster) L.push(`[![Walkthrough video poster](${v.poster})](${v.poster})`, '');
    L.push(`The ${Math.round(v.duration)}-second walkthrough MP4 (\`${v.file}\`${v.sizeNote ? `, ${v.sizeNote}` : ''}) is kept out of git and generated locally: run \`${v.renderCmd}\` from the repo root, then open [\`index.html\`](index.html) to play it with chapter buttons.${v.sheet ? ` Without rendering, browse the tracked [video contact sheet](${v.sheet}) or the [poster](${v.poster}).` : ''}`, '');
    L.push('| Time | Chapter |', '| --- | --- |');
    for (const c of v.chapters) L.push(`| ${c.label} | ${c.name} |`);
    L.push('');
  }
  L.push('---', '');
  spec.parts.forEach((part, pi) => {
    L.push(`## Part ${pi + 1}: ${part.title}`, '');
    L.push(part.lead, '');
    part.steps.forEach((st) => {
      L.push(`### ${st.num}. ${st.title}`, '');
      L.push(`![${st.alt}](annotated/${st.plate}.png)`, '');
      for (const p of st.paragraphs) L.push(p, '');
      for (const b of st.bullets || []) L.push(`- **${b.label}:** ${b.desc}`);
      if (st.bullets?.length) L.push('');
      if (st.note) L.push(`> **${st.note.kicker}:** ${st.note.text}`, '');
      L.push('```bash', st.cli, '```', '');
    });
    const t = part.table;
    L.push(`### ${t.title}`, '');
    L.push(`| ${t.headers.join(' | ')} |`, `| ${t.headers.map(() => '---').join(' | ')} |`);
    for (const r of t.rows) L.push(`| ${r.join(' | ')} |`);
    L.push('');
    if (t.foot) L.push(t.foot, '');
    L.push('---', '');
  });
  L.push(`## ${spec.promptsTitle}`, '');
  L.push('Connect your Agent with `eidx mcp setup`, then try:', '');
  spec.prompts.forEach((p, i) => L.push(`${i + 1}. **${p.tag}** (${p.sub}): "${p.text}"`));
  L.push('', '---', '');
  L.push(`## ${spec.closing.title}`, '');
  L.push('```bash', spec.closing.command, '```', '');
  L.push('Rebuild this guide with `node guide/build.mjs` (add `--capture` to re-run every `eidx` command).', '');
  return trimLines(L.join('\n'));
}

// Generated files must pass `git diff --check`: no trailing whitespace on any line.
export const trimLines = (text) => text.split('\n').map((l) => l.replace(/[ \t]+$/, '')).join('\n');

// ---------------------------------------------------------------- HTML
export function buildHtml(spec) {
  const nav = spec.parts.map((part, i) =>
    `<a href="#part-${i + 1}">${esc(part.nav)}</a>`).join('');
  const steps = spec.parts.flatMap(part => part.steps);
  const example = steps.find(step => step.plate === '03-bounded-peek');
  const titles = ['Set up your Catalog', 'Search by name or scene', 'Stay read-only'];
  const chapters = spec.parts.map((part, i) => `
    <a href="#part-${i + 1}" class="chapter-link">
      ${drawing(i + 1)}
      <span><small>Part ${pad2(i + 1)}</small>${esc(titles[i])}</span>
      <b aria-hidden="true">↗</b>
    </a>`).join('');
  const v = spec.video;

  const parts = spec.parts.map((part, pi) => {
    const cards = part.steps.map((st) => `
      <article class="card" id="step-${st.num}">
        <div class="card-media">
          <button class="zoom" type="button" data-src="annotated/${st.plate}.png" data-cap="${esc(`${st.num}. ${st.title}`)}" aria-label="Enlarge ${esc(st.title)}">
            <img src="annotated/${st.plate}.png" loading="lazy" width="1440" height="900" alt="${esc(st.alt)}">
            <span class="zoom-tag">Enlarge</span>
          </button>
        </div>
        <div class="card-copy">
          <div class="kicker"><span class="num">${pad2(st.num)}</span> Part ${pi + 1} · Step ${st.idx + 1} of ${part.steps.length}</div>
          <h3>${esc(st.title)}</h3>
          ${st.paragraphs.map((p) => `<p>${inline(p)}</p>`).join('')}
          ${st.bullets?.length ? `<ul class="facts">${st.bullets.map((b) => `<li><strong>${esc(b.label)}</strong><span>${inline(b.desc)}</span></li>`).join('')}</ul>` : ''}
          ${st.note ? `<div class="note"><strong>${esc(st.note.kicker)}:</strong> ${inline(st.note.text)}</div>` : ''}
          <div class="cli">
            <div class="cli-head"><span>Run it</span><button class="copy" type="button" data-copy="${esc(st.cli)}">Copy</button></div>
            <pre><code>${esc(st.cli)}</code></pre>
          </div>
        </div>
      </article>`).join('');
    const t = part.table;
    return `
    <section class="part" id="part-${pi + 1}">
      <div class="part-kicker">Part ${pad2(pi + 1)} &nbsp; / &nbsp; ${pad2(spec.parts.length)}</div>
      <h2>${esc(part.title)}</h2>
      <p class="lead">${inline(part.lead)}</p>
      <div class="stack">${cards}</div>
      <div class="ref">
        <div class="kicker">Quick reference</div>
        <h3>${esc(t.title)}</h3>
        <div class="ref-scroll"><table>
          <thead><tr>${t.headers.map((h) => `<th>${esc(h)}</th>`).join('')}</tr></thead>
          <tbody>${t.rows.map((r) => `<tr>${r.map((c) => `<td>${inline(c)}</td>`).join('')}</tr>`).join('')}</tbody>
        </table></div>
        ${t.foot ? `<p class="ref-foot">${inline(t.foot)}</p>` : ''}
      </div>
    </section>`;
  }).join('');

  const videoHtml = v.chapters.length || v.exists ? `
    <section class="part" id="video">
      <div class="part-kicker">Walkthrough &nbsp; / &nbsp; 1080p</div>
      <h2>The ${Math.round(v.duration)}-second tour</h2>
      <p class="lead">Find a meeting in Raycast, discover your Tailnet and see how fast a warm local search can be.</p>
      <div class="video-card">
        <div class="tour">
          <div class="player">
            <video id="guide-video" controls playsinline preload="metadata"${v.poster ? ` poster="${esc(v.poster)}"` : ''} src="${esc(v.src)}" aria-label="Everyindex walkthrough video"></video>
            <div class="video-missing" id="video-missing" hidden>
              ${v.poster ? `<img src="${esc(v.poster)}" alt="Walkthrough video poster" width="1920" height="1080">` : ''}
              <div class="vm-banner" role="status">
                <strong>Video not rendered yet.</strong>
                <span>The walkthrough MP4${v.sizeNote ? ` (${esc(v.sizeNote)})` : ''} is kept out of git. Run <code>${esc(v.renderCmd)}</code> from the repo root to render it locally${v.sheet ? `, or browse the <a href="${esc(v.sheet)}">video contact sheet</a>` : ''}.</span>
              </div>
            </div>
          </div>
          <div class="chapters" aria-label="Video chapters">
            <span class="ch-label">Chapters</span>
            ${v.chapters.map((c) => `<button class="ch" type="button" data-seek="${c.t}"><strong>${esc(c.label)}</strong>${esc(c.name)}</button>`).join('')}
          </div>
        </div>
        ${v.sheet ? `<div class="video-links"><a href="${esc(v.sheet)}">Video contact sheet</a><span>·</span><a href="${esc(v.poster || v.sheet)}">Poster</a><span>·</span><span>MP4 generated locally with <code>${esc(v.renderCmd)}</code></span></div>` : ''}
      </div>
    </section>` : '';

  const prompts = `
    <section class="part" id="prompts">
      <div class="part-kicker">Try it with your Agent</div>
      <h2>${esc(spec.promptsTitle)}</h2>
      <p class="lead">Connect any MCP Agent with <code>eidx mcp setup</code>, then paste one of these.</p>
      <div class="prompts">
        ${spec.prompts.map((p, i) => `
        <div class="prompt">
          <div class="pm-head"><span class="pm-tag">${i + 1}. ${esc(p.tag)}</span><span class="pm-sub">${esc(p.sub)}</span></div>
          <blockquote>${esc(p.text)}</blockquote>
          <button class="copy" type="button" data-copy="${esc(p.text)}">Copy prompt</button>
        </div>`).join('')}
      </div>
    </section>`;

  return trimLines(`<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Everyindex · ${esc(spec.shortTitle)}</title>
<link rel="icon" href="${mark}">
<script>
  const themeKey = 'everyindex.guide.theme';
  function applyTheme(value) {
    document.documentElement.dataset.theme = ['light', 'system'].includes(value) ? value : 'dark';
  }
  try { applyTheme(localStorage.getItem(themeKey)); } catch { applyTheme('dark'); }
</script>
<style>
${phosphorCss}
${fs.readFileSync(new URL('./guide.css', import.meta.url), 'utf8')}
</style>
</head>
<body>
<header class="topnav">
 <div class="rail">
  <a class="brand" href="#top"><img src="${mark}" alt=""><span>Everyindex</span></a>
  <nav class="nav" aria-label="Guide sections">
    ${v.chapters.length || v.exists ? '<a href="#video">Tour</a>' : ''}
    ${nav}
    <a href="#prompts">Prompts</a>
  </nav>
  <details class="contents">
    <summary>Contents</summary>
    <div class="steps">
      ${v.chapters.length ? '<a href="#video">Walkthrough</a>' : ''}
      ${steps.map(st => `<a href="#step-${st.num}"><small>${pad2(st.num)}</small>${esc(st.title)}</a>`).join('')}
      <a href="#prompts">Agent prompts</a>
    </div>
  </details>
  <select aria-label="Guide theme" id="theme">
    <option value="dark">Dark</option>
    <option value="light">Light</option>
    <option value="system">System</option>
  </select>
 </div>
</header>
<section class="hero" id="top">
  <div class="hero-inner">
    <div class="eyebrow">${esc(spec.shortTitle)}</div>
    <h1>Everyindex</h1>
    <p>${esc(spec.subtitle)}</p>
    <div class="actions">
      ${v.chapters.length || v.exists ? `<a class="btn btn-primary" href="#video"><span aria-hidden="true">▶</span> Watch ${Math.round(v.duration)}s tour</a>` : '<a class="btn btn-primary" href="#part-1">Start reading</a>'}
      <a class="btn btn-ghost" href="https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf">PDF ↗</a>
      <a class="btn btn-ghost" href="GUIDE.md">Markdown ↗</a>
    </div>
  </div>
  <a class="sample" href="#step-${example.num}" aria-label="See how Everyindex found Ledger 7742 in the recording at 12 seconds">
    ${signal()}
    <span class="locator"><span>“ledger 7742”</span> → product_demo_clip.mp4</span>
  </a>
</section>
<nav class="chapter-links" aria-label="Explore the three parts">${chapters}</nav>
<main>
  ${videoHtml}
  <p class="captured">${inline(spec.capturedNote)}</p>
  ${parts}
  ${prompts}
</main>
<section class="closing" aria-label="Closing">
  <div class="eyebrow">${esc(spec.closing.eyebrow)}</div>
  <img src="${mark}" alt="">
  <h2>${esc(spec.closing.title)}</h2>
  <div class="closing-cmd panel"><code>${esc(spec.closing.command)}</code><button class="copy" type="button" data-copy="${esc(spec.closing.command)}">Copy</button></div>
</section>
<footer>Everyindex · Local, private, read-only, agent-first · <a href="GUIDE.md">Markdown</a> · <a href="https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf">PDF</a> · <a href="../README.md">README</a></footer>
<dialog class="panel" id="lb" aria-label="Enlarged plate"><img id="lb-img" alt=""><div class="lb-bar"><span id="lb-cap"></span><button class="lb-close" type="button">Close</button></div></dialog>
<script>
  const theme = document.getElementById('theme');
  theme.value = document.documentElement.dataset.theme;
  theme.addEventListener('change', () => {
    applyTheme(theme.value);
    try { localStorage.setItem(themeKey, theme.value); } catch { /* Storage may be disabled. */ }
  });
  const contents = document.querySelector('.contents');
  document.addEventListener('click', (event) => {
    if (!contents.contains(event.target) || event.target.closest('a')) contents.open = false;
  });
  document.addEventListener('keydown', (event) => {
    if (event.key === 'Escape' && contents.open) {
      contents.open = false;
      contents.querySelector('summary').focus();
    }
  });
  const links = [...document.querySelectorAll('.nav a')];
  let lastSection;
  const trackSection = () => {
    const active = links.filter((a) => a.offsetWidth && document.querySelector(a.hash).getBoundingClientRect().top <= 110).at(-1);
    if (lastSection === active) return;
    lastSection = active;
    for (const a of links) {
      if (a === active) a.setAttribute('aria-current', 'location');
      else a.removeAttribute('aria-current');
    }
  };
  window.addEventListener('scroll', trackSection, { passive: true });
  window.addEventListener('resize', trackSection);
  trackSection();

  const lb = document.getElementById('lb');
  const lbImg = document.getElementById('lb-img');
  const lbCap = document.getElementById('lb-cap');
  document.querySelectorAll('.zoom').forEach((b) => b.addEventListener('click', () => {
    lbImg.src = b.dataset.src; lbImg.alt = b.querySelector('img').alt; lbCap.textContent = b.dataset.cap || ''; lb.showModal();
  }));
  lb.querySelector('.lb-close').addEventListener('click', () => lb.close());
  lb.addEventListener('click', (e) => { if (e.target === lb) lb.close(); });
  document.querySelectorAll('.copy').forEach((b) => b.addEventListener('click', async () => {
    const label = b.textContent;
    try { await navigator.clipboard.writeText(b.dataset.copy || ''); b.textContent = 'Copied'; }
    catch { b.textContent = 'Select and copy'; }
    setTimeout(() => { b.textContent = label; }, 1400);
  }));
  const vid = document.getElementById('guide-video');
  const missing = document.getElementById('video-missing');
  let vidFailed = false;
  // The MP4 is gitignored: in a fresh checkout it 404s, so swap in the tracked poster and a render hint.
  const showMissing = () => {
    if (vidFailed || !vid || !missing) return;
    vidFailed = true;
    vid.hidden = true;
    missing.hidden = false;
    document.querySelectorAll('.ch[data-seek]').forEach((b) => { b.removeAttribute('aria-current'); b.title = 'Render the MP4 locally to jump to this chapter'; });
  };
  if (vid) {
    const chapters = [...document.querySelectorAll('.ch[data-seek]')];
    vid.addEventListener('timeupdate', () => {
      if (vidFailed) return;
      // Media timestamps can land a microsecond before the chapter's millisecond boundary.
      const timeMs = Math.round(vid.currentTime * 1000);
      const active = chapters.filter((b) => Math.round(Number(b.dataset.seek) * 1000) <= timeMs).at(-1);
      for (const b of chapters) {
        if (b === active) b.setAttribute('aria-current', 'time');
        else b.removeAttribute('aria-current');
      }
    });
    vid.addEventListener('error', showMissing);
    const srcEl = vid.querySelector('source');
    if (srcEl) srcEl.addEventListener('error', showMissing);
    if (vid.error) showMissing();
    else if (vid.networkState === HTMLMediaElement.NETWORK_NO_SOURCE) vid.load();
    chapters.forEach((b) => b.addEventListener('click', () => {
      if (vidFailed) { missing.scrollIntoView({ block: 'nearest' }); return; }
      const t = Number(b.dataset.seek || 0);
      const go = () => { try { vid.currentTime = t; } catch {} vid.play().catch(() => {}); };
      if (vid.readyState >= 1) go(); else { vid.addEventListener('loadedmetadata', go, { once: true }); vid.load(); }
    }));
  }
</script>
</body>
</html>
`);
}

// ---------------------------------------------------------------- PDF
export function buildPdfHtml(spec, { guideDir }) {
  const img = (p) => `data:image/png;base64,${fs.readFileSync(p).toString('base64')}`;
  const v = spec.video;

  // Page map.
  const entries = [];
  let pg = 2;
  const toc = [];
  const hasVideo = Boolean(v.posterAbs && v.chapters.length);
  if (hasVideo) { entries.push({ kind: 'video', page: pg }); toc.push({ num: '▶', title: 'Walkthrough video', sub: `${v.chapters.length} chapters, 1080p`, page: pg, id: 'video' }); pg++; }
  spec.parts.forEach((part, pi) => {
    toc.push({ num: pad2(pi + 1), title: part.title, sub: part.short, page: pg, id: `part-${pi + 1}` });
    part.steps.forEach((st, si) => entries.push({ kind: 'step', page: pg++, part, pi, st, si, id: si === 0 ? `part-${pi + 1}` : '' }));
    entries.push({ kind: 'table', page: pg++, part, pi });
  });
  const promptsPage = pg++;
  entries.push({ kind: 'prompts', page: promptsPage });
  const total = pg;

  const chrome = (page, label, body, id = '') => `
  <section class="page" ${id ? `id="${id}"` : ''} data-page="${page}">
    <header class="run-head">
      <div class="rh-brand"><img src="${mark}" alt=""><span>Everyindex</span><span class="rh-sep">·</span><span class="rh-sub">Visual Guide</span></div>
      <div class="rh-sec">${esc(label)}</div>
    </header>
    <div class="page-main">${body}</div>
    <footer class="run-foot"><span>Everyindex · ${esc(spec.shortTitle)}</span><span class="rf-page">${pad2(page)} / ${pad2(total)}</span></footer>
  </section>`;

  const pages = [];
  pages.push(`
  <section class="page cover" id="cover" data-page="1">
    <div class="cover-grid">
      <div class="cover-hero">
        <div class="eyebrow"><img src="${mark}" alt=""> ${esc(spec.shortTitle)}</div>
        <h1>Everyindex</h1>
        <p class="cover-sub">${esc(spec.subtitle)}</p>
        <div class="cover-foot">${esc(spec.audience)}. Real <code>eidx</code> output on a synthetic corpus, captured ${esc(spec.capturedOn)}.</div>
      </div>
      ${signal()}
      <nav class="toc">
        ${toc.map((r) => `<a class="toc-row" href="#${r.id}"><span class="toc-num">${esc(r.num)}</span><span class="toc-txt"><strong>${esc(r.title)}</strong><small>${esc(r.sub)}</small></span><span class="toc-pg">p. ${pad2(r.page)}</span></a>`).join('')}
        <a class="toc-bonus" href="#prompts"><span class="toc-num">+</span><span class="toc-txt"><strong>${esc(spec.promptsTitle)}</strong></span><span class="toc-pg">p. ${pad2(promptsPage)}</span></a>
      </nav>
    </div>
  </section>`);

  for (const e of entries) {
    if (e.kind === 'video') {
      pages.push(chrome(e.page, 'Watch first · 1080p walkthrough', `
      <div class="split">
        <div class="media"><div class="poster"><img src="${img(v.posterAbs)}" alt="Walkthrough video poster"><span class="play">▶ Play it in guide/index.html</span></div></div>
        <aside class="copy">
          <div class="cp-kicker">Walkthrough video</div>
          <h2>The ${Math.round(v.duration)}-second tour</h2>
          <div class="cp-body"><p>Find Sarah’s meeting in Raycast and discover Tailnet peers.</p><p>Render it locally with <code>${esc(v.renderCmd)}</code>, then open <code>guide/index.html</code> to play it with these chapters.</p></div>
          <ul class="chap">${v.chapters.map((c) => `<li><b>${esc(c.label)}</b><span>${esc(c.name)}</span></li>`).join('')}</ul>
        </aside>
      </div>`, 'video'));
    } else if (e.kind === 'step') {
      const st = e.st;
      pages.push(chrome(e.page, `Part ${e.pi + 1} of ${spec.parts.length} · ${e.part.title}`, `
      <div class="split">
        <div class="media"><img class="plate" src="${img(path.join(guideDir, 'annotated', `${st.plate}.png`))}" alt="${esc(st.alt)}"></div>
        <aside class="copy">
          <div class="cp-kicker"><span class="num">${pad2(st.num)}</span> Part ${e.pi + 1} · Step ${e.si + 1} of ${e.part.steps.length}</div>
          <h2>${esc(st.title)}</h2>
          <div class="cp-body">${st.paragraphs.map((p) => `<p>${inline(p)}</p>`).join('')}</div>
          ${st.bullets?.length ? `<ul class="facts">${st.bullets.map((b) => `<li><strong>${esc(b.label)}</strong><span>${inline(b.desc)}</span></li>`).join('')}</ul>` : ''}
          ${st.note ? `<div class="side-note"><div class="sn-kicker">${esc(st.note.kicker)}</div><p>${inline(st.note.text)}</p></div>` : ''}
        </aside>
      </div>`, e.id));
    } else if (e.kind === 'table') {
      const t = e.part.table;
      pages.push(chrome(e.page, `Part ${e.pi + 1} of ${spec.parts.length} · Reference`, `
      <div class="table-wrap">
        <div class="table-head"><div class="cp-kicker">Part ${e.pi + 1} · Quick reference</div><h2>${esc(t.title)}</h2></div>
        <div class="table-surface"><table>
          <thead><tr>${t.headers.map((h) => `<th>${esc(h)}</th>`).join('')}</tr></thead>
          <tbody>${t.rows.map((r) => `<tr>${r.map((c) => `<td>${inline(c)}</td>`).join('')}</tr>`).join('')}</tbody>
        </table></div>
        ${t.foot ? `<p class="table-foot">${inline(t.foot)}</p>` : ''}
      </div>`));
    } else if (e.kind === 'prompts') {
      pages.push(chrome(e.page, 'Try it with your Agent', `
      <div class="prompts-wrap">
        <div class="prompts-head"><div class="cp-kicker">Paste into any MCP Agent</div><h2>${esc(spec.promptsTitle)}</h2></div>
        <div class="pgrid">${spec.prompts.map((p, i) => `
          <div class="p-card"><div class="p-meta"><span class="p-tag">${i + 1}. ${esc(p.tag)}</span><span class="p-pill">${esc(p.sub)}</span></div><blockquote>${esc(p.text)}</blockquote></div>`).join('')}
        </div>
      </div>`, 'prompts'));
    }
  }

  pages.push(`
  <section class="page closing" id="closing" data-page="${total}">
    <div class="back-card">
      <div class="eyebrow">${esc(spec.closing.eyebrow)}</div>
      ${signal('back')}
      <h1>${esc(spec.closing.title)}</h1>
      <div class="back-cta">${esc(spec.closing.command)}</div>
    </div>
  </section>`);

  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Everyindex · ${esc(spec.shortTitle)}</title>
<style>
${phosphorCss}
${fs.readFileSync(new URL('./print.css', import.meta.url), 'utf8')}
</style></head><body>${pages.join('\n')}</body></html>`;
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
    if (sec.scrollWidth > sec.clientWidth + 1 || sec.scrollHeight > sec.clientHeight + 1) issues.push({ page: n, kind: 'page-overflow' });
    for (const el of sec.querySelectorAll('.copy, .cp-body, .table-surface, .p-card, .cover-hero, .toc, .back-card')) {
      if (el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1) issues.push({ page: n, kind: 'clipped', cls: el.className });
    }
    const head = sec.querySelector('.run-head');
    const foot = sec.querySelector('.run-foot');
    if (head && foot) {
      const hr = head.getBoundingClientRect();
      const fr = foot.getBoundingClientRect();
      for (const el of sec.querySelectorAll('.media img, .copy, .table-surface, .p-card, .table-head, .prompts-head')) {
        const er = el.getBoundingClientRect();
        if (er.top < hr.bottom + 2) issues.push({ page: n, kind: 'hits-head', cls: el.className });
        if (er.bottom > fr.top - 2) issues.push({ page: n, kind: 'hits-foot', cls: el.className });
        if (er.left < sr.left + 16 || er.right > sr.right - 16) issues.push({ page: n, kind: 'hits-edge', cls: el.className });
      }
      const m = sec.querySelector('.media');
      const c = sec.querySelector('.copy');
      if (m && c && m.getBoundingClientRect().right > c.getBoundingClientRect().left - 10) issues.push({ page: n, kind: 'split-overlap' });
    }
  });
  return { pages: secs.length, imgs: imgs.length, broken, issues };
})()`;
