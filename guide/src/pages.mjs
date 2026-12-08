// Interactive HTML, Markdown companion, and 16:9 PDF page HTML.
import fs from 'node:fs';
import path from 'node:path';
import { emblemDataUri, emblemSvg, skyDataUri } from './brand.mjs';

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
    L.push(`The walkthrough MP4 (\`${v.file}\`${v.sizeNote ? `, ${v.sizeNote}` : ''}) is kept out of git and generated locally: run \`${v.renderCmd}\` from the repo root, then open [\`index.html\`](index.html) to play it with chapter buttons.${v.sheet ? ` Without rendering, browse the tracked [video contact sheet](${v.sheet}) or the [poster](${v.poster}).` : ''}`, '');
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
  const night = skyDataUri('twilight', 1600, 900, 7);
  const dawn = skyDataUri('dawn', 1600, 900, 11);
  const nav = spec.parts.map((p, i) => `<a href="#part-${i + 1}">${i + 1}. ${esc(p.nav)}</a>`).join('');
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
      <div class="part-kicker">Part ${pi + 1} of ${spec.parts.length}</div>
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
      <div class="part-kicker">Watch first · 1080p walkthrough</div>
      <h2>The ${Math.round(v.duration)} second tour</h2>
      <p class="lead">See the whole flow, from indexing in place to a read-only MCP server your Agent can search. Jump to any chapter below.</p>
      <div class="video-card">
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
<title>Everyindex · Visual Guide</title>
<link rel="icon" href="${emblemDataUri({ size: 64 })}">
<style>
  @font-face { font-family: "Space Grotesk"; src: url("assets/SpaceGrotesk.ttf") format("truetype"); font-weight: 300 700; }
  :root {
    --bg: #0e1212; --elev: #161d1c; --elev2: #1c2523; --fg: #f3f5f0; --muted: #b7c1b4; --sage: #afc58e;
    --line: rgba(232,240,228,0.14); --line-strong: rgba(232,240,228,0.24);
    --display: "Space Grotesk", -apple-system, system-ui, sans-serif;
    --body: -apple-system, "SF Pro Text", system-ui, "Segoe UI", sans-serif;
    --mono: ui-monospace, "SF Mono", Menlo, Consolas, monospace;
    color-scheme: dark;
  }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html { scroll-behavior: smooth; background: var(--bg); color: var(--fg); }
  body { font-family: var(--body); line-height: 1.58; -webkit-font-smoothing: antialiased; background: var(--bg); }
  a { color: inherit; }
  code { font-family: var(--mono); font-size: 0.86em; background: rgba(175,197,142,0.14); color: #dcebc6; padding: 1px 6px; border-radius: 5px; overflow-wrap: anywhere; }
  .topnav { position: sticky; top: env(safe-area-inset-top, 0px); z-index: 40; height: 60px; padding: 0 20px; display: flex; align-items: center; justify-content: space-between; gap: 14px;
    background: rgba(14,18,18,0.86); backdrop-filter: blur(18px); -webkit-backdrop-filter: blur(18px); border-bottom: 1px solid var(--line); }
  .brand { display: flex; align-items: center; gap: 10px; text-decoration: none; font-family: var(--display); font-weight: 600; font-size: 15.5px; flex: none; }
  .brand svg { width: 28px; height: 28px; }
  .nav { display: flex; gap: 4px; overflow-x: auto; scrollbar-width: none; min-width: 0; }
  .nav a { color: var(--muted); text-decoration: none; font-size: 13.5px; font-weight: 500; padding: 6px 11px; border-radius: 999px; white-space: nowrap; }
  .nav a:hover { color: var(--fg); background: rgba(255,255,255,0.08); }
  .hero { position: relative; padding: 76px 20px 64px; text-align: center; border-bottom: 1px solid var(--line);
    background: linear-gradient(180deg, rgba(8,12,12,0.15) 0%, rgba(10,14,14,0.30) 70%, var(--bg) 100%), url("${night}") center 62% / cover no-repeat; }
  .hero-inner { max-width: 860px; margin: 0 auto; padding: 40px 34px 34px; border-radius: 22px;
    background: linear-gradient(150deg, rgba(255,255,255,0.07), rgba(255,255,255,0.01)), rgba(20,28,27,0.74);
    border: 1px solid rgba(222,236,216,0.20); box-shadow: 0 28px 80px rgba(0,0,0,0.45); backdrop-filter: blur(6px); }
  .hero-mark svg { width: 64px; height: 64px; }
  .eyebrow { margin-top: 16px; font-size: 12.5px; font-weight: 700; letter-spacing: 0.14em; text-transform: uppercase; color: var(--sage); }
  .rule { width: 40px; height: 2px; background: rgba(175,197,142,0.5); margin: 12px auto 18px; }
  .hero h1 { font-family: var(--display); font-size: clamp(32px, 5vw, 52px); font-weight: 600; line-height: 1.05; letter-spacing: -0.025em; margin-bottom: 16px; }
  .hero p { font-size: 17.5px; color: #d5ded2; max-width: 640px; margin: 0 auto 26px; }
  .actions { display: flex; justify-content: center; gap: 10px; flex-wrap: wrap; }
  .btn { display: inline-flex; align-items: center; padding: 11px 20px; border-radius: 999px; font-size: 14.5px; font-weight: 600; text-decoration: none; }
  .btn-primary { background: #f3f5f0; color: #121514; }
  .btn-ghost { background: rgba(255,255,255,0.09); color: #f3f5f0; border: 1px solid rgba(255,255,255,0.22); }
  .btn-ghost:hover { background: rgba(175,197,142,0.18); }
  .pills { margin-top: 22px; display: flex; justify-content: center; gap: 8px; flex-wrap: wrap; }
  .pills a { font-size: 13px; color: #dce5d8; text-decoration: none; padding: 6px 13px; border-radius: 999px; border: 1px solid var(--line-strong); background: rgba(14,18,18,0.45); }
  .pills a:hover { border-color: rgba(175,197,142,0.6); color: #fff; }
  .hero p.captured { margin: 20px auto 0; font-size: 13px; color: #a9b5a6; }
  main { max-width: 1140px; margin: 0 auto; padding: 12px 20px 40px; }
  .part { padding: 40px 0; border-bottom: 1px solid var(--line); scroll-margin-top: 72px; }
  .part-kicker, .kicker { font-size: 12px; font-weight: 700; letter-spacing: 0.11em; text-transform: uppercase; color: var(--sage); margin-bottom: 6px; }
  .part h2 { font-family: var(--display); font-size: clamp(25px, 3.2vw, 34px); font-weight: 600; letter-spacing: -0.02em; line-height: 1.15; margin-bottom: 8px; }
  .lead { font-size: 16.5px; color: var(--muted); max-width: 780px; margin-bottom: 24px; }
  .stack { display: flex; flex-direction: column; gap: 24px; }
  .card { display: grid; grid-template-columns: minmax(0, 1.35fr) minmax(0, 1fr); gap: 28px; align-items: start; padding: 22px; border-radius: 18px;
    background: var(--elev); border: 1px solid var(--line-strong); box-shadow: 0 18px 48px rgba(0,0,0,0.34); scroll-margin-top: 76px; }
  .zoom { position: relative; display: block; width: 100%; border: 0; background: transparent; cursor: zoom-in; padding: 0; }
  .zoom img { width: 100%; height: auto; display: block; border-radius: 12px; border: 1px solid var(--line); }
  .zoom-tag { position: absolute; right: 12px; bottom: 12px; padding: 5px 11px; border-radius: 999px; background: rgba(14,18,18,0.84); border: 1px solid rgba(255,255,255,0.22); color: #f3f5f0; font-size: 12px; font-weight: 600; }
  .zoom:hover .zoom-tag, .zoom:focus-visible .zoom-tag { background: rgba(175,197,142,0.3); }
  .card-copy .kicker { display: flex; align-items: center; gap: 8px; }
  .num { font-family: var(--mono); font-size: 11.5px; color: #0e1212; background: var(--sage); padding: 1px 7px; border-radius: 6px; letter-spacing: 0; }
  .card-copy h3 { font-family: var(--display); font-size: 22px; font-weight: 600; line-height: 1.2; margin: 4px 0 12px; }
  .card-copy p { font-size: 15px; color: #ccd6ca; margin-bottom: 10px; }
  .card-copy strong { color: #f4f7f1; }
  .facts { list-style: none; display: flex; flex-direction: column; gap: 7px; margin: 14px 0; }
  .facts li { display: grid; grid-template-columns: 110px 1fr; gap: 10px; padding: 9px 12px; border-radius: 10px; background: var(--elev2); border: 1px solid var(--line); font-size: 13.8px; color: #cbd5c9; }
  .facts strong { color: #eaf2de; font-weight: 600; }
  .note { margin: 12px 0; padding: 12px 14px; border-radius: 11px; background: rgba(175,197,142,0.10); border: 1px solid rgba(175,197,142,0.34); font-size: 13.8px; color: #dce5d8; }
  .cli { margin-top: 14px; border-radius: 12px; overflow: hidden; border: 1px solid var(--line); background: #0a0f0f; }
  .cli-head { display: flex; justify-content: space-between; align-items: center; padding: 7px 10px 7px 13px; background: #131a19; border-bottom: 1px solid var(--line); font-size: 11px; font-weight: 700; letter-spacing: 0.1em; text-transform: uppercase; color: var(--sage); }
  .cli pre { margin: 0; padding: 12px 14px; overflow-x: auto; font-family: var(--mono); font-size: 12.5px; line-height: 1.55; color: #dfe6dc; }
  .cli pre code { background: none; padding: 0; color: inherit; font-size: inherit; overflow-wrap: normal; }
  .copy { padding: 5px 12px; border-radius: 999px; border: 1px solid var(--line-strong); background: rgba(255,255,255,0.06); color: var(--fg); font: 600 12px var(--body); cursor: pointer; letter-spacing: 0; text-transform: none; }
  .copy:hover { background: rgba(175,197,142,0.2); }
  .ref { margin-top: 24px; padding: 22px; border-radius: 18px; background: var(--elev); border: 1px solid var(--line-strong); }
  .ref h3 { font-family: var(--display); font-size: 20px; font-weight: 600; margin-bottom: 14px; }
  .ref-scroll { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 14px; min-width: 520px; }
  th, td { text-align: left; padding: 11px 14px; border-bottom: 1px solid var(--line); vertical-align: top; }
  th { font-size: 11.5px; text-transform: uppercase; letter-spacing: 0.08em; color: var(--sage); background: rgba(255,255,255,0.03); }
  td { color: #d0d9ce; } td strong { color: #f6f8f2; }
  tr:last-child td { border-bottom: 0; }
  .ref-foot { margin-top: 14px; font-size: 13.5px; color: var(--muted); }
  .video-card { border-radius: 18px; overflow: hidden; background: #0b0e0e; border: 1px solid var(--line-strong); box-shadow: 0 22px 58px rgba(0,0,0,0.44); }
  .player { position: relative; }
  .video-card video { display: block; width: 100%; height: auto; aspect-ratio: 16 / 9; background: #000; }
  .video-card video[hidden], .video-missing[hidden] { display: none; }
  .video-missing { position: relative; aspect-ratio: 16 / 9; background: #000; }
  .video-missing img { display: block; width: 100%; height: 100%; object-fit: cover; }
  .vm-banner { position: absolute; left: 16px; right: 16px; bottom: 16px; display: flex; flex-direction: column; gap: 4px; padding: 12px 16px; border-radius: 12px; background: rgba(14,18,18,0.9); border: 1px solid rgba(175,197,142,0.5); font-size: 14px; color: #dce5d8; }
  .vm-banner strong { color: #f3f5f0; }
  .vm-banner a, .video-links a { color: var(--sage); font-weight: 600; }
  .video-links { display: flex; flex-wrap: wrap; gap: 8px; padding: 10px 16px; border-top: 1px solid var(--line); background: #101615; font-size: 13px; color: var(--muted); }
  .chapters { display: flex; align-items: center; gap: 7px; flex-wrap: wrap; padding: 12px 16px; background: #131918; border-top: 1px solid var(--line); }
  .ch-label { font-size: 11px; font-weight: 700; letter-spacing: 0.1em; text-transform: uppercase; color: var(--sage); margin-right: 4px; }
  .ch { font: 500 12.5px/1 var(--body); padding: 7px 11px; border-radius: 999px; cursor: pointer; border: 1px solid var(--line); background: rgba(255,255,255,0.04); color: #d6dfd2; display: inline-flex; gap: 7px; }
  .ch:hover { background: rgba(175,197,142,0.16); border-color: rgba(175,197,142,0.44); color: #fff; }
  .ch strong { font-family: var(--mono); font-size: 11.5px; color: var(--sage); }
  .prompts { display: grid; grid-template-columns: repeat(auto-fit, minmax(290px, 1fr)); gap: 16px; }
  .prompt { padding: 20px; border-radius: 16px; background: var(--elev); border: 1px solid var(--line-strong); display: flex; flex-direction: column; gap: 12px; }
  .pm-head { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
  .pm-tag { font-size: 12px; font-weight: 700; letter-spacing: 0.08em; text-transform: uppercase; color: var(--sage); }
  .pm-sub { font-family: var(--mono); font-size: 11px; color: #d2e0c4; background: rgba(175,197,142,0.14); padding: 3px 9px; border-radius: 999px; white-space: nowrap; }
  .prompt blockquote { font-size: 14.8px; color: #eef3ea; padding-left: 12px; border-left: 3px solid rgba(175,197,142,0.65); flex: 1; }
  .prompt .copy { align-self: flex-start; }
  .dawn { margin: 8px auto 0; max-width: 1140px; padding: 0 20px 56px; }
  .dawn-inner { border-radius: 24px; padding: 72px 24px; text-align: center; border: 1px solid rgba(70,100,55,0.25);
    background: linear-gradient(180deg, rgba(255,255,255,0.05), rgba(20,30,22,0.10)), url("${dawn}") center 70% / cover no-repeat; }
  .dawn-card { max-width: 600px; margin: 0 auto; padding: 42px 32px; border-radius: 22px; background: rgba(255,255,255,0.80); border: 1px solid rgba(255,255,255,0.9); box-shadow: 0 24px 60px rgba(40,50,30,0.25); color: #20251f; }
  .dawn-card svg { width: 54px; height: 54px; }
  .dawn-eyebrow { margin-top: 12px; font-size: 12.5px; font-weight: 700; letter-spacing: 0.14em; text-transform: uppercase; color: #466437; }
  .dawn-rule { width: 38px; height: 2px; background: rgba(70,100,55,0.5); margin: 12px auto 18px; }
  .dawn-card h2 { font-family: var(--display); font-size: clamp(28px, 4vw, 42px); font-weight: 600; letter-spacing: -0.025em; line-height: 1.1; margin-bottom: 22px; }
  .dawn-cmd { display: inline-flex; align-items: center; gap: 10px; max-width: 100%; padding: 8px 8px 8px 16px; border-radius: 999px; background: #20251f; color: #f3f5f0; }
  .dawn-cmd code { background: none; color: #e7f0da; padding: 0; font-size: 13.5px; overflow-wrap: anywhere; text-align: left; }
  .dawn-cmd .copy { background: rgba(255,255,255,0.12); border-color: rgba(255,255,255,0.25); }
  footer { text-align: center; padding: 26px 20px calc(26px + env(safe-area-inset-bottom, 0px)); color: var(--muted); font-size: 13.5px; border-top: 1px solid var(--line); }
  footer a { color: var(--sage); text-decoration: none; font-weight: 600; }
  dialog#lb { max-width: 96vw; max-height: 94vh; margin: auto; padding: 12px; border-radius: 16px; border: 1px solid var(--line-strong); background: #0e1313; color: var(--fg); }
  dialog#lb::backdrop { background: rgba(0,0,0,0.84); }
  dialog#lb img { max-width: calc(96vw - 26px); max-height: 82vh; display: block; border-radius: 10px; }
  .lb-bar { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin-top: 10px; font-size: 13.5px; color: var(--muted); }
  .lb-close { padding: 6px 14px; border-radius: 999px; border: 1px solid var(--line-strong); background: rgba(255,255,255,0.08); color: var(--fg); cursor: pointer; font: 600 12.5px var(--body); }
  @media (max-width: 900px) { .card { grid-template-columns: minmax(0, 1fr); } }
  @media (max-width: 560px) {
    .vm-banner { position: static; border-radius: 0; border-width: 1px 0 0; }
    .video-missing { aspect-ratio: auto; }
    .video-missing img { height: auto; aspect-ratio: 16 / 9; }
    .brand span { display: none; }
    .hero { padding: 40px 16px 40px; } .hero-inner { padding: 28px 18px; } .hero p { font-size: 16px; }
    main { padding: 8px 16px 32px; } .card { padding: 14px; gap: 18px; } .ref { padding: 16px; }
    .facts li { grid-template-columns: 1fr; gap: 2px; } .dawn { padding: 0 16px 40px; } .dawn-inner { padding: 36px 14px; } .dawn-card { padding: 30px 18px; }
  }
</style>
</head>
<body>
<header class="topnav">
  <a class="brand" href="#top">${emblemSvg({ size: 28 })}<span>Everyindex</span></a>
  <nav class="nav" aria-label="Guide sections">
    ${v.chapters.length || v.exists ? '<a href="#video">Video</a>' : ''}
    ${nav}
    <a href="#prompts">Prompts</a>
  </nav>
</header>
<section class="hero" id="top">
  <div class="hero-inner">
    <div class="hero-mark">${emblemSvg({ size: 64 })}</div>
    <div class="eyebrow">Everyindex · Visual Guide</div>
    <div class="rule"></div>
    <h1>${esc(spec.title)}</h1>
    <p>${esc(spec.subtitle)}</p>
    <div class="actions">
      ${v.chapters.length || v.exists ? '<a class="btn btn-primary" href="#video">Watch the walkthrough</a>' : '<a class="btn btn-primary" href="#part-1">Start reading</a>'}
      <a class="btn btn-ghost" href="https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf">Widescreen PDF</a>
      <a class="btn btn-ghost" href="GUIDE.md">Markdown</a>
    </div>
    <div class="pills">${spec.parts.map((p, i) => `<a href="#part-${i + 1}">Part ${i + 1}: ${esc(p.title)}</a>`).join('')}</div>
    <p class="captured">${inline(spec.capturedNote)}</p>
  </div>
</section>
<main>
  ${videoHtml}
  ${parts}
  ${prompts}
</main>
<section class="dawn" aria-label="Closing">
  <div class="dawn-inner">
    <div class="dawn-card">
      ${emblemSvg({ size: 54, tone: 'day' })}
      <div class="dawn-eyebrow">${esc(spec.closing.eyebrow)}</div>
      <div class="dawn-rule"></div>
      <h2>${esc(spec.closing.title)}</h2>
      <div class="dawn-cmd"><code>${esc(spec.closing.command)}</code><button class="copy" type="button" data-copy="${esc(spec.closing.command)}">Copy</button></div>
    </div>
  </div>
</section>
<footer>Everyindex · Local, private, read-only, agent-first · <a href="GUIDE.md">Markdown</a> · <a href="https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf">PDF</a> · <a href="../README.md">README</a></footer>
<dialog id="lb" aria-label="Enlarged plate"><img id="lb-img" alt=""><div class="lb-bar"><span id="lb-cap"></span><button class="lb-close" type="button">Close</button></div></dialog>
<script>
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
    document.querySelectorAll('.ch[data-seek]').forEach((b) => { b.title = 'Render the MP4 locally to jump to this chapter'; });
  };
  if (vid) {
    vid.addEventListener('error', showMissing);
    const srcEl = vid.querySelector('source');
    if (srcEl) srcEl.addEventListener('error', showMissing);
    if (vid.error) showMissing();
    else if (vid.networkState === HTMLMediaElement.NETWORK_NO_SOURCE) vid.load();
    document.querySelectorAll('.ch[data-seek]').forEach((b) => b.addEventListener('click', () => {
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
export function buildPdfHtml(spec, { guideDir, fontPath }) {
  const font = `data:font/ttf;base64,${fs.readFileSync(fontPath).toString('base64')}`;
  const night = skyDataUri('twilight', 1280, 720, 7);
  const dawn = skyDataUri('dawn', 1280, 720, 11);
  const mark = emblemDataUri({ size: 64 });
  const markDay = emblemDataUri({ size: 64, tone: 'day' });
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
  <section class="page night" ${id ? `id="${id}"` : ''} data-page="${page}">
    <header class="run-head">
      <div class="rh-brand"><img src="${mark}" alt=""><span>EVERYINDEX</span><span class="rh-sep">·</span><span class="rh-sub">VISUAL GUIDE</span></div>
      <div class="rh-sec">${esc(label)}</div>
    </header>
    <div class="page-main">${body}</div>
    <footer class="run-foot"><span>Local, private, read-only, agent-first</span><span class="rf-page">${pad2(page)} / ${pad2(total)}</span></footer>
  </section>`;

  const pages = [];
  pages.push(`
  <section class="page cover" id="cover" data-page="1">
    <div class="cover-grid">
      <div class="cover-hero">
        <img class="cover-logo" src="${mark}" alt="">
        <div class="eyebrow">Everyindex · Visual Guide</div>
        <div class="rule"></div>
        <h1>${esc(spec.title)}</h1>
        <p class="cover-sub">${esc(spec.subtitle)}</p>
        <div class="cover-foot">${esc(spec.audience)}. Real <code>eidx</code> output on a synthetic corpus, captured ${esc(spec.capturedOn)}.</div>
      </div>
      <nav class="toc">
        <div class="toc-kicker">What's inside</div>
        ${toc.map((r) => `<a class="toc-row" href="#${r.id}"><span class="toc-num">${esc(r.num)}</span><span class="toc-txt"><strong>${esc(r.title)}</strong><small>${esc(r.sub)}</small></span><span class="toc-pg">p. ${pad2(r.page)}</span></a>`).join('')}
        <a class="toc-bonus" href="#prompts"><span><strong>Bonus:</strong> ${esc(spec.promptsTitle)}</span><span class="toc-pg">p. ${pad2(promptsPage)}</span></a>
      </nav>
    </div>
  </section>`);

  for (const e of entries) {
    if (e.kind === 'video') {
      pages.push(chrome(e.page, 'Watch first · 1080p walkthrough', `
      <div class="split">
        <div class="media"><div class="poster"><img src="${img(v.posterAbs)}" alt="Walkthrough video poster"><span class="play">▶ Play it in guide/index.html</span></div></div>
        <aside class="copy">
          <div class="cp-kicker">Walkthrough video</div><div class="cp-rule"></div>
          <h2>The ${Math.round(v.duration)} second tour</h2>
          <div class="cp-body"><p>The whole flow in one pass, from indexing in place to a read-only MCP server your Agent can search.</p><p>Render it locally with <code>${esc(v.renderCmd)}</code>, then open <code>guide/index.html</code> to play it with these chapters.</p></div>
          <ul class="chap">${v.chapters.map((c) => `<li><b>${esc(c.label)}</b><span>${esc(c.name)}</span></li>`).join('')}</ul>
        </aside>
      </div>`, 'video'));
    } else if (e.kind === 'step') {
      const st = e.st;
      pages.push(chrome(e.page, `Part ${e.pi + 1} of ${spec.parts.length} · ${e.part.title}`, `
      <div class="split">
        <div class="media"><img class="plate" src="${img(path.join(guideDir, 'annotated', `${st.plate}.png`))}" alt="${esc(st.alt)}"></div>
        <aside class="copy">
          <div class="cp-kicker"><span class="num">${pad2(st.num)}</span> Part ${e.pi + 1} · Step ${e.si + 1} of ${e.part.steps.length}</div><div class="cp-rule"></div>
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
  <section class="page dawn" id="closing" data-page="${total}">
    <div class="back-card">
      <img class="back-logo" src="${markDay}" alt="">
      <div class="back-eyebrow">${esc(spec.closing.eyebrow)}</div>
      <div class="back-rule"></div>
      <h1>${esc(spec.closing.title)}</h1>
      <div class="back-cta">${esc(spec.closing.command)}</div>
    </div>
  </section>`);

  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Everyindex · Visual Guide</title>
<style>
  @font-face { font-family: "Space Grotesk"; src: url("${font}") format("truetype"); font-weight: 300 700; }
  @page { size: 13.3333in 7.5in; margin: 0; }
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body { font-family: -apple-system, "SF Pro Text", system-ui, sans-serif; background: #0e1212; color: #f3f5f0; -webkit-font-smoothing: antialiased; -webkit-print-color-adjust: exact; print-color-adjust: exact; }
  code { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 0.86em; background: rgba(175,197,142,0.15); color: #dcebc6; padding: 1px 5px; border-radius: 4px; }
  .page { width: 1280px; height: 720px; position: relative; overflow: hidden; display: flex; flex-direction: column; padding: 26px 40px 22px; break-after: page; page-break-after: always; }
  .page:last-child { break-after: auto; page-break-after: auto; }
  .night { background: linear-gradient(180deg, rgba(9,13,13,0.86) 0%, rgba(9,13,13,0.80) 60%, rgba(9,13,13,0.70) 100%), url("${night}") center bottom / cover no-repeat; }
  .cover { background: linear-gradient(180deg, rgba(6,9,10,0.30), rgba(6,9,10,0.10) 60%, rgba(6,9,10,0.25)), url("${night}") center / cover no-repeat; padding: 46px 54px; justify-content: center; }
  .dawn { background: linear-gradient(180deg, rgba(255,255,255,0.10), rgba(30,40,25,0.12)), url("${dawn}") center / cover no-repeat; color: #20251f; align-items: center; justify-content: center; }
  .run-head { height: 28px; flex: none; display: flex; align-items: center; justify-content: space-between; padding-bottom: 10px; border-bottom: 1px solid rgba(222,236,216,0.16); margin-bottom: 18px; }
  .rh-brand { display: flex; align-items: center; gap: 8px; font-size: 11px; font-weight: 700; letter-spacing: 0.12em; }
  .rh-brand img { width: 20px; height: 20px; }
  .rh-sep { color: rgba(175,197,142,0.6); } .rh-sub { color: #b7c4b4; font-weight: 600; }
  .rh-sec { font-size: 11.5px; font-weight: 600; letter-spacing: 0.06em; text-transform: uppercase; color: #afc58e; }
  .page-main { flex: 1; min-height: 0; display: flex; align-items: center; justify-content: center; }
  .run-foot { height: 22px; flex: none; display: flex; align-items: center; justify-content: space-between; padding-top: 8px; margin-top: 14px; border-top: 1px solid rgba(222,236,216,0.14); font-size: 11.5px; color: #b4c2b2; }
  .rf-page { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 11px; }
  .cover-grid { width: 100%; display: grid; grid-template-columns: 1.08fr 1fr; gap: 34px; align-items: center; }
  .cover-hero, .toc { border-radius: 22px; background: linear-gradient(150deg, rgba(255,255,255,0.075), rgba(255,255,255,0.015)), rgba(18,26,25,0.80); border: 1px solid rgba(222,236,216,0.22); box-shadow: 0 30px 80px rgba(0,0,0,0.5); }
  .cover-hero { padding: 42px 42px 34px; }
  .cover-logo { width: 60px; height: 60px; margin-bottom: 16px; }
  .eyebrow { font-size: 12.5px; font-weight: 700; letter-spacing: 0.14em; text-transform: uppercase; color: #afc58e; margin-bottom: 12px; }
  .rule { width: 42px; height: 2px; background: rgba(175,197,142,0.5); margin-bottom: 20px; }
  .cover-hero h1 { font-family: "Space Grotesk", sans-serif; font-size: 50px; font-weight: 600; line-height: 1.04; letter-spacing: -0.03em; margin-bottom: 16px; }
  .cover-sub { font-size: 18px; line-height: 1.45; color: #d5ded2; margin-bottom: 22px; }
  .cover-foot { font-size: 12.5px; line-height: 1.5; color: #b7c4b5; padding-top: 14px; border-top: 1px solid rgba(222,236,216,0.14); }
  .toc { padding: 26px 26px 22px; }
  .toc-kicker { font-size: 12px; font-weight: 700; letter-spacing: 0.12em; text-transform: uppercase; color: #afc58e; margin-bottom: 14px; }
  .toc-row { display: flex; align-items: center; gap: 14px; padding: 11px 14px; border-radius: 12px; background: #1f2a28; border: 1px solid rgba(222,236,216,0.14); text-decoration: none; color: #f1f3e9; margin-bottom: 9px; }
  .toc-num { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 12px; color: #afc58e; width: 30px; height: 30px; border-radius: 8px; background: rgba(175,197,142,0.14); display: flex; align-items: center; justify-content: center; flex: none; }
  .toc-txt { flex: 1; display: flex; flex-direction: column; min-width: 0; }
  .toc-txt strong { font-size: 15px; font-weight: 600; line-height: 1.25; }
  .toc-txt small { font-size: 12px; color: #b5c1b3; margin-top: 2px; }
  .toc-pg { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 11.5px; color: #afc58e; flex: none; }
  .toc-bonus { margin-top: 4px; display: flex; align-items: center; justify-content: space-between; padding: 11px 16px; border-radius: 12px; background: rgba(175,197,142,0.14); border: 1px solid rgba(175,197,142,0.36); text-decoration: none; color: #eef4e4; font-size: 14px; }
  .split { width: 100%; height: 100%; display: grid; grid-template-columns: 780px 1fr; gap: 26px; align-items: center; }
  .media { width: 780px; height: 488px; display: flex; align-items: center; justify-content: center; }
  .media img.plate, .poster img { display: block; width: 780px; height: 487.5px; border-radius: 14px; border: 1px solid rgba(222,236,216,0.22); box-shadow: 0 24px 64px rgba(0,0,0,0.5); object-fit: cover; }
  .poster { position: relative; display: block; width: 780px; height: 438.75px; }
  .poster img { height: 438.75px; }
  .play { position: absolute; left: 18px; bottom: 18px; padding: 9px 16px; border-radius: 999px; background: rgba(14,18,18,0.82); border: 1.5px solid rgba(175,197,142,0.7); color: #e7f0da; font-size: 14px; font-weight: 600; }
  .copy { padding: 24px 24px 22px; border-radius: 20px; background: linear-gradient(150deg, rgba(255,255,255,0.065), rgba(255,255,255,0.01)), rgba(20,28,27,0.88); border: 1px solid rgba(222,236,216,0.2); box-shadow: 0 22px 56px rgba(0,0,0,0.42); max-height: 590px; overflow: hidden; }
  .cp-kicker { display: flex; align-items: center; gap: 8px; font-size: 11px; font-weight: 700; letter-spacing: 0.12em; text-transform: uppercase; color: #afc58e; margin-bottom: 9px; }
  .cp-kicker code { text-transform: none; letter-spacing: 0; }
  .num { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 11px; color: #0e1212; background: #afc58e; padding: 1px 6px; border-radius: 5px; letter-spacing: 0; }
  .cp-rule { width: 34px; height: 2px; background: rgba(175,197,142,0.5); margin-bottom: 13px; }
  .copy h2 { font-family: "Space Grotesk", sans-serif; font-size: 25px; font-weight: 600; line-height: 1.14; letter-spacing: -0.02em; margin-bottom: 12px; }
  .cp-body { display: flex; flex-direction: column; gap: 8px; }
  .cp-body p { font-size: 13.4px; line-height: 1.5; color: #cdd7ca; }
  .cp-body strong { color: #f6f8f2; font-weight: 600; }
  .facts { list-style: none; margin-top: 12px; display: flex; flex-direction: column; gap: 6px; }
  .facts li { display: grid; grid-template-columns: 92px 1fr; gap: 8px; padding: 7px 10px; border-radius: 9px; background: #1f2a28; border: 1px solid rgba(222,236,216,0.12); font-size: 12.2px; line-height: 1.4; color: #c9d3c6; }
  .facts strong { color: #eaf2de; font-weight: 600; }
  .side-note { margin-top: 11px; padding: 10px 12px; border-radius: 10px; background: linear-gradient(150deg, rgba(175,197,142,0.15), rgba(34,46,43,0.88)); border: 1px solid rgba(175,197,142,0.38); }
  .sn-kicker { font-size: 10px; font-weight: 700; letter-spacing: 0.1em; text-transform: uppercase; color: #afc58e; margin-bottom: 3px; }
  .side-note p { font-size: 12px; line-height: 1.42; color: #dbe4d7; }
  .chap { list-style: none; margin-top: 14px; display: grid; grid-template-columns: 1fr 1fr; gap: 6px; }
  .chap li { display: flex; gap: 8px; padding: 7px 10px; border-radius: 9px; background: #1f2a28; border: 1px solid rgba(222,236,216,0.12); font-size: 12.4px; color: #d4ddd1; }
  .chap b { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-weight: 400; color: #afc58e; }
  .table-wrap { width: 100%; display: flex; flex-direction: column; align-items: center; gap: 18px; }
  .table-head { text-align: center; } .table-head .cp-kicker { justify-content: center; }
  .table-head h2 { font-family: "Space Grotesk", sans-serif; font-size: 34px; font-weight: 600; letter-spacing: -0.025em; }
  .table-surface { width: 100%; max-width: 1100px; border-radius: 18px; overflow: hidden; background: linear-gradient(150deg, rgba(255,255,255,0.065), rgba(255,255,255,0.01)), rgba(20,28,27,0.9); border: 1px solid rgba(222,236,216,0.2); box-shadow: 0 22px 56px rgba(0,0,0,0.4); }
  .table-surface table { width: 100%; border-collapse: collapse; }
  .table-surface th, .table-surface td { text-align: left; padding: 9px 18px; border-bottom: 1px solid rgba(222,236,216,0.12); vertical-align: top; }
  .table-surface tr:last-child td { border-bottom: 0; }
  .table-surface th { font-size: 11.5px; font-weight: 700; text-transform: uppercase; letter-spacing: 0.09em; color: #afc58e; background: rgba(175,197,142,0.08); }
  .table-surface td { font-size: 14px; line-height: 1.45; color: #cfd8cc; }
  .table-surface td strong { color: #f6f8f2; }
  .table-foot { font-size: 14px; color: #dce5d8; text-align: center; max-width: 960px; }
  .prompts-wrap { width: 100%; display: flex; flex-direction: column; gap: 16px; }
  .prompts-head h2 { font-family: "Space Grotesk", sans-serif; font-size: 32px; font-weight: 600; letter-spacing: -0.024em; }
  .pgrid { display: grid; grid-template-columns: 1fr 1fr; gap: 13px; }
  .p-card { padding: 16px 20px; border-radius: 15px; background: linear-gradient(150deg, rgba(255,255,255,0.065), rgba(255,255,255,0.01)), rgba(20,28,27,0.88); border: 1px solid rgba(222,236,216,0.2); }
  .p-meta { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
  .p-tag { font-size: 11.5px; font-weight: 700; letter-spacing: 0.09em; text-transform: uppercase; color: #afc58e; }
  .p-pill { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 10.5px; color: #d6e4c8; background: rgba(175,197,142,0.14); border: 1px solid rgba(175,197,142,0.28); padding: 2px 9px; border-radius: 999px; }
  .p-card blockquote { font-size: 13.8px; line-height: 1.48; color: #eef3ea; padding-left: 13px; border-left: 3px solid rgba(175,197,142,0.65); }
  .back-card { width: 680px; padding: 50px 54px; border-radius: 22px; text-align: center; background: rgba(255,255,255,0.84); border: 1px solid rgba(255,255,255,0.95); box-shadow: 0 30px 70px rgba(40,50,30,0.28); }
  .back-logo { width: 58px; height: 58px; margin-bottom: 14px; }
  .back-eyebrow { font-size: 13px; font-weight: 700; letter-spacing: 0.14em; text-transform: uppercase; color: #466437; margin-bottom: 12px; }
  .back-rule { width: 38px; height: 2px; background: rgba(70,100,55,0.52); margin: 0 auto 20px; }
  .back-card h1 { font-family: "Space Grotesk", sans-serif; font-size: 48px; font-weight: 600; line-height: 1.08; letter-spacing: -0.028em; color: #20251f; margin-bottom: 28px; white-space: nowrap; }
  .back-cta { display: inline-block; padding: 13px 28px; border-radius: 999px; background: #20251f; color: #eef4e4; font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 16px; }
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
