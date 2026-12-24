// Renders 20 crisp 2x annotated plates (1440x900) from real captured `eidx` output
// in the calm Obsidian / Sage / Slate palette (zero neon lime).
import fs from 'node:fs';
import path from 'node:path';
import { themeCss } from './brand.mjs';

export const PLATE_W = 1440;
export const PLATE_H = 900;

const esc = (s) =>
  String(s)
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');

function hlOut(line) {
  let s = esc(line);
  s = s.replace(/^(\[OK +\])/, '<span class="yes">$1</span>');
  s = s.replace(/^(\[INFO +\])/, '<span class="hdr">$1</span>');
  s = s.replace(/^(\[WARN +\])/, '<span class="warn">$1</span>');
  s = s.replace(/^\[(\d+\.\d+)\]/, '<span class="sc">[$1]</span>');
  s = s.replace(/\(([a-z0-9_-]+:[a-z_]+)\)/, '<span class="tag">($1)</span>');
  s = s.replace(/(#\d+-\d+)(\s\[\d+ms\.\.\d+ms\])?/g, '<span class="seg">$1$2</span>');
  s = s.replace(/=(yes)\b/g, '=<span class="yes">$1</span>');
  s = s.replace(/=(no)\b/g, '=<span class="no">$1</span>');
  s = s.replace(/(indexed=[1-9]\d*)/g, '<span class="yes">$1</span>');
  s = s.replace(/(updated=0)\b/g, '<span class="hdr">$1</span>');
  s = s.replace(/(&quot;readOnlyHint&quot;:true|&quot;destructiveHint&quot;:false)/g, '<span class="yes">$1</span>');
  s = s.replace(/(&quot;readOnlyHint&quot;:false)/g, '<span class="warn">$1</span>');
  s = s.replace(/(loaded=false)/g, '<span class="hdr">$1</span>');
  s = s.replace(/(&quot;Synced&quot;)/g, '<span class="yes">$1</span>');
  s = s.replace(/^(=== PRIVACY BOUNDARY WARNING.*===)$/, '<span class="warn">$1</span>');
  s = s.replace(/^(---.*---)$/, '<span class="hdr">$1</span>');
  return s;
}

function hlCmd(line) {
  let s = esc(line);
  s = s.replace(/(~\/&quot;.*?&quot;|&quot;.*?&quot;|'[^']*')/g, '<span class="str">$1</span>');
  s = s.replace(/(^|\s)(--?[a-z][a-z0-9-]*)/g, '$1<span class="flag">$2</span>');
  s = s.replace(/^(eidx|cp)\b/, '<span class="bin">$1</span>');
  s = s.replace(/(\|\s+|^\s*)(jq|grep|head)\b/, '$1<span class="bin">$2</span>');
  s = s.replace(/^(EOF)$/, '<span class="hdr">$1</span>');
  return s;
}

function secs(ms) {
  return ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(2)} s`;
}

function block(step, spots = {}, { prompt = 'eidx %', took = true } = {}) {
  const cmdLines = step.display.split('\n');
  const outLines = step.out ? step.out.split('\n') : [];
  const cmdSpot = Object.entries(spots).find(([, v]) => v.cmd)?.[0];
  const cmdMatch = (l) => Object.entries(spots).find(([, v]) => v.cmdMatch instanceof RegExp && v.cmdMatch.test(l))?.[0];
  const rows = [];
  cmdLines.forEach((l, i) => {
    const pre = i === 0 ? `<span class="pr">${esc(prompt)}</span> ` : '';
    const badge = i === 0 && took && typeof step.ms === 'number' ? `<span class="took">${secs(step.ms)}</span>` : '';
    rows.push({
      spot: cmdSpot || cmdMatch(l),
      html: `<div class="ln cmd${i === 0 && took ? ' first' : ''}">${pre}${hlCmd(l)}${badge}</div>`,
    });
  });
  outLines.forEach((l) => {
    const sp = Object.entries(spots).find(([, v]) => v.match === 'all' || (v.match instanceof RegExp && v.match.test(l)))?.[0];
    rows.push({ spot: sp, html: `<div class="ln out">${l ? hlOut(l) : '&nbsp;'}</div>` });
  });
  let html = '';
  for (let i = 0; i < rows.length;) {
    const sp = rows[i].spot;
    let j = i;
    let inner = '';
    while (j < rows.length && rows[j].spot === sp) inner += rows[j++].html;
    html += sp ? `<div class="spotgrp" data-spot="${sp}">${inner}</div>` : inner;
    i = j;
  }
  return `<div class="blk">${html}</div>`;
}

function win(title, body, { cls = '', style = '' } = {}) {
  return `<section class="win ${cls}" style="${style}">
    <header class="bar"><span class="ttl">${esc(title)}</span></header>
    ${body}
  </section>`;
}

function term(title, blocks, { style = '', font = 14, max = 18 } = {}) {
  return win(
    title,
    `<div class="term-body" data-max="${max}" style="font-size:${font}px">${blocks.join('')}</div>`,
    { cls: 'term', style },
  );
}

const BASE_CSS = `
  ${themeCss}
  html, body { width: ${PLATE_W}px; height: ${PLATE_H}px; overflow: hidden; }
  body { background: var(--base); }
  .stage { position: absolute; inset: 30px 32px; display: flex; gap: 24px; }
  .col { display: flex; flex-direction: column; gap: 20px; min-width: 0; }
  .win { position: relative; display: flex; flex-direction: column; min-height: 0; border-radius: 8px; overflow: hidden; }
  .bar { height: 40px; font-size: 13px; }
  .ttl { margin: 0 76px; text-align: center; line-height: 1.15; }
  .term-body {
    flex: 1; min-height: 0; overflow: hidden; padding: 14px 20px 16px;
    font-family: var(--mono); line-height: 1.48; color: var(--body); background: var(--surface);
  }
  .blk + .blk { margin-top: 0.85em; }
  .ln { white-space: pre-wrap; overflow-wrap: anywhere; position: relative; }
  .ln.cmd { color: var(--ink); font-weight: 500; }
  .ln.cmd + .ln.out { margin-top: 0.16em; }
  .spotgrp { margin: 14px 0; }
  .spotgrp:first-child { margin-top: 6px; }
  .pr { color: var(--accent); font-weight: 700; }
  .bin { color: var(--ink); font-weight: 700; }
  .flag { color: var(--slate); white-space: nowrap; }
  .str { color: #b7dfc4; }
  .ln.cmd.first { padding-right: 78px; }
  .took {
    position: absolute; right: 0; top: 0.12em; font-size: 0.8em; color: var(--secondary);
    padding: 0 7px; border: 1px solid var(--line); border-radius: 999px; line-height: 1.5;
  }
  .sc { color: var(--accent); font-weight: 600; }
  .tag { color: var(--slate); }
  .seg { color: var(--amber); font-weight: 600; }
  .yes { color: var(--ok); font-weight: 600; }
  .no { color: var(--secondary); }
  .warn { color: var(--amber); font-weight: 600; }
  .hdr { color: var(--slate); }
  svg.ov { position: absolute; left: 0; top: 0; width: ${PLATE_W}px; height: ${PLATE_H}px; pointer-events: none; }
`;

export const SPOT_SCRIPT = `
(() => {
  const PAD = 7;
  const groups = {};
  for (const el of document.querySelectorAll('[data-spot]')) {
    const r = el.getBoundingClientRect();
    const k = el.dataset.spot;
    const g = groups[k];
    groups[k] = g
      ? { l: Math.min(g.l, r.left), t: Math.min(g.t, r.top), r: Math.max(g.r, r.right), b: Math.max(g.b, r.bottom) }
      : { l: r.left, t: r.top, r: r.right, b: r.bottom };
  }
  const rects = Object.entries(groups).map(([id, g]) => ({
    id, x: g.l - PAD, y: g.t - PAD, w: g.r - g.l + PAD * 2, h: g.b - g.t + PAD * 2,
  }));
  const W = ${PLATE_W}, H = ${PLATE_H};
  const rings = rects.map((c, index) => {
    const pin = '<g transform="translate(' + (c.x - 9) + ' ' + (c.y + c.h / 2) + ')">'
      + '<circle r="13" fill="#7ec296" stroke="#0c0f10" stroke-width="2"/>'
      + '<text fill="#09120d" font-size="13.5" font-weight="700" text-anchor="middle" y="4.8">' + (index + 1) + '</text></g>';
    return '<rect x="' + c.x + '" y="' + c.y + '" width="' + c.w + '" height="' + c.h
      + '" rx="8" fill="rgba(126,194,150,0.06)" stroke="#7ec296" stroke-width="1.8"/>' + pin;
  }).join('');
  const svg = '<svg class="ov" viewBox="0 0 ' + W + ' ' + H + '" xmlns="http://www.w3.org/2000/svg">' + rings + '</svg>';
  document.body.insertAdjacentHTML('beforeend', svg);
  return rects;
})()`;

export const FIT_SCRIPT = `
(() => {
  const report = [];
  const over = (el) => el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1;
  for (const el of document.querySelectorAll('.term-body, .fit')) {
    let fs = parseFloat(getComputedStyle(el).fontSize);
    const max = parseFloat(el.dataset.max || (el.classList.contains('term-body') ? 18 : fs));
    while (!over(el) && fs < max) { fs += 0.25; el.style.fontSize = fs + 'px'; }
    const tight = (e) => {
      const children = [...e.children];
      if (!children.length) return over(e);
      const bottom = Math.max(...children.map((c) => c.getBoundingClientRect().bottom));
      return over(e) || (e.classList.contains('term-body') && bottom > e.getBoundingClientRect().bottom - 14);
    };
    while (tight(el) && fs > 10.0) { fs -= 0.25; el.style.fontSize = fs + 'px'; }
    const clipped = [...el.querySelectorAll('.ln, .bn, .tt, .pill, .kr')].some(over);
    report.push({ cls: el.className, font: fs, overflow: over(el) || clipped });
  }
  return report;
})()`;

function page(body, extraCss = '') {
  return `<!doctype html><html><head><meta charset="utf-8"><style>${BASE_CSS}${extraCss}</style></head><body><div class="stage">${body}</div></body></html>`;
}

const KF_CSS = `
  .kf { flex: 1; display: flex; flex-direction: column; justify-content: center; gap: 20px; padding: 20px; min-height: 0; }
  .kf-img { align-self: center; border-radius: 6px; overflow: hidden; border: 1px solid var(--edge); line-height: 0; width: 100%; }
  .kf-img img { width: 100%; aspect-ratio: 512 / 320; height: auto; display: block; }
  .kf-rows { display: flex; flex-direction: column; gap: 8px; overflow: hidden; font-size: 13px; }
  .kr { display: grid; grid-template-columns: 8.6em 1fr; gap: 0.9em; padding: 0.72em 0.95em; border-radius: 6px; background: var(--toolbar); border: 1px solid var(--line); }
  .kr span { color: var(--secondary); font-weight: 600; }
  .kr b { font-family: var(--mono); font-weight: 400; font-size: 0.95em; color: var(--ink); }
`;

const SYNC_CSS = `
  .sync-rows { flex: 1; padding: 20px; justify-content: center; gap: 12px; }
  .sync-rows .kr { grid-template-columns: 8.2em 1fr; }
`;

const BOARD_CSS = `
  .board { flex: 1; min-height: 0; padding: 10px 16px 12px; font-size: 13px; display: flex; flex-direction: column; gap: 2px; overflow: hidden; }
  .bh, .br { display: grid; grid-template-columns: minmax(0, 1fr) 3.6em 7.5em 2.9em 2.9em; gap: 0.7em; align-items: center; padding: 0.42em 0.6em; border-radius: 4px; }
  .bh { color: var(--secondary); font-size: 0.88em; font-weight: 700; border-bottom: 1px solid var(--line); margin-bottom: 4px; }
  .bh em { font-style: normal; color: var(--amber); font-weight: 600; }
  .br:nth-child(odd) { background: var(--toolbar); }
  .bn { font-family: var(--mono); font-size: 0.95em; color: var(--ink); overflow-wrap: anywhere; }
  .pill { justify-self: start; font-size: 0.84em; font-weight: 700; padding: 2px 9px; border-radius: 999px; }
  .pill.yes { background: var(--tint); color: var(--accent); border: 1px solid var(--tint-border); }
  .pill.no { background: var(--toolbar); color: var(--body); border: 1px solid var(--line); }
  .track { position: relative; height: 8px; border-radius: 99px; background: var(--edge); overflow: visible; display: block; }
  .fill { position: absolute; left: 0; top: 0; bottom: 0; border-radius: 99px; }
  .fill.yes { background: linear-gradient(90deg, var(--ok), var(--accent)); }
  .fill.no { background: var(--secondary); }
  .mark { position: absolute; left: 80%; top: -4px; bottom: -4px; width: 0; border-left: 1.5px dashed var(--amber); }
  .pv, .cv { font-family: var(--mono); font-size: 0.92em; text-align: right; color: var(--body); }
  .cv { color: var(--secondary); }
  .choice { gap: 7px; padding: 14px 18px; }
  .cr { display: grid; grid-template-columns: 90px minmax(0, 1fr) 44px; gap: 12px; align-items: center; }
  .ck { font-family: var(--mono); font-size: 12.5px; color: var(--ink); }
  .cfoot { margin-top: 4px; font-size: 12px; color: var(--secondary); }
  .cfoot b { color: var(--accent); }
`;

const TOOLS_CSS = `
  .tools { gap: 6px; padding: 12px 16px 14px; }
  .tr-row { display: grid; grid-template-columns: 4.8em minmax(0, 1fr) 7.4em 10.6em; gap: 0.8em; align-items: center; padding: 0.45em 0.6em; border-radius: 4px; }
  .tr-row.th { color: var(--secondary); font-size: 0.88em; font-weight: 700; border-bottom: 1px solid var(--line); }
  .tn { font-family: var(--mono); color: var(--ink); font-weight: 600; }
  .tt { color: var(--body); }
  .tw { color: var(--body); font-size: 0.92em; }
  .tools .pill.no { color: var(--amber); border-color: rgba(226, 184, 109, 0.4); background: rgba(226, 184, 109, 0.09); }
`;

function boardCard(session) {
  const rows = session.board.map((r) => {
    const pct = (r.pYes * 100).toFixed(0);
    return `<div class="br"${r.outcome === 'yes' && r.confidence >= 0.8 ? ' data-spot="board"' : ''}>
      <span class="bn">${esc(r.name)}</span>
      <span class="pill ${r.outcome}">${r.outcome}</span>
      <span class="track"><span class="fill ${r.outcome}" style="width:${pct}%"></span><span class="mark"></span></span>
      <span class="pv">${r.pYes.toFixed(2)}</span>
      <span class="cv">${r.confidence.toFixed(2)}</span>
    </div>`;
  }).join('');
  const c = session.choice;
  const choiceRows = Object.entries(c.probabilities)
    .sort((a, b) => b[1] - a[1])
    .map(([k, v]) => `
      <div class="cr"><span class="ck">${esc(k)}</span><span class="track"><span class="fill ${k === c.outcome ? 'yes' : 'no'}" style="width:${(v * 100).toFixed(1)}%"></span></span><span class="pv">${v.toFixed(2)}</span></div>`)
    .join('');
  return `
    ${win(`triage --json · is_throwaway_clutter · ${session.clefModel} · 0.80 synthetic bar`, `
      <div class="board fit" data-max="14.2">
        <div class="bh"><span class="bn">Item in screens</span><span>Call</span><span>P(yes) <em>· 0.80 bar</em></span><span></span><span class="cv">Conf</span></div>
        ${rows}
      </div>`, { style: 'flex: 1 1 auto;' })}
    ${win('triage --json --no-persist · bucket · choice', `
      <div class="board choice fit">
        ${choiceRows}
        <div class="cfoot">outcome <b>${esc(c.outcome)}</b> · confidence ${c.confidence.toFixed(2)}</div>
      </div>`, { style: 'flex: none;' })}`;
}

function keyframeCard(session, kfUri) {
  const k = session.keyframe;
  const ocr = session.steps.peek_keyframe.out.match(/total_chars=(\d+)/)?.[1];
  const tr = session.steps.peek_transcript?.out.match(/total_chars=(\d+)/)?.[1];
  const trRange = session.steps.peek_transcript?.out.match(/range=(\d+)ms\.\.(\d+)ms\]/);
  const rows = [
    ['Locator', `#${k.locator.split('#')[1]} (one 15 s Segment)`],
    ['Keyframe', `${k.width}x${k.height} ${k.mime_type}, ${(k.byte_len / 1024).toFixed(1)} KB @ ${k.timestamp_ms} ms`],
    ['Segment OCR', `${ocr} chars across early, middle and late frames`],
    tr ? ['Transcript', `${tr} chars, ${trRange[1]} to ${trRange[2]} ms`] : null,
  ].filter(Boolean);
  return win('keyframe.jpg · peek --json', `
    <div class="kf">
      <div class="kf-img" data-spot="frame"><img src="${kfUri}" alt="keyframe"></div>
      <div class="kf-rows fit" data-max="16.5">${rows.map(([a, b]) => `<div class="kr"><span>${esc(a)}</span><b>${esc(b)}</b></div>`).join('')}</div>
    </div>`, { style: 'flex: 1 1 auto;' });
}

function toolsCard(session) {
  const writes = { search: 'nothing', peek: 'nothing', triage: 'Catalog Decisions only' };
  const rows = session.mcp.tools.map((t) => `
      <div class="tr-row" data-spot="tools">
        <span class="tn">${esc(t.name)}</span>
        <span class="tt">${esc(t.title)}</span>
        <span class="pill ${t.readOnly ? 'yes' : 'no'}">${t.readOnly ? 'read-only' : 'Catalog write'}</span>
        <span class="tw">${esc(writes[t.name] || '')}</span>
      </div>`).join('');
  return win('tools/list · everyindex MCP server', `
    <div class="board tools fit" data-max="15">
      <div class="tr-row th"><span>Tool</span><span>Title</span><span>Hint</span><span>Writes</span></div>
      ${rows}
      <div class="cfoot">destructiveHint=false on every tool · <b>0 tools move, rename, delete, or write Source files</b></div>
    </div>`, { style: 'flex: none;' });
}

export function plateSpecs(session, captureDir) {
  const S = session.steps;
  const kfUri = `data:image/jpeg;base64,${fs.readFileSync(path.join(captureDir, 'keyframe.jpg')).toString('base64')}`;
  const T = 'zsh · /workspace/everyindex';
  const f = session.facts;
  const hit = JSON.parse(S.raycast.out).matches[0];
  const meeting = hit.snippet.split(' - Calendar/')[0].replace(/^text · txt · /, '');
  const eventLines = S.calendar_peek.out.split(' ---\n').at(-1).split('\n');
  const [taskTitle, taskNote] = S.reminders_search.out.split(' - ').at(-1).split(' Status: open ');

  return [
    {
      id: '01-setup-and-config',
      alt: 'eidx setup --dry-run previews all Source kinds with all writes unchecked, while eidx config stores loopback model settings in mode 0600 config.toml.',
      html: page(`
        <div class="col" style="flex: 1.32;">${term('First launch · eidx setup --dry-run', [
          block({ ...S.setup, out: S.setup.out.split('\n').slice(0, 21).join('\n') }, {
            roots: { match: /\(live macOS\)/ },
          }),
        ], { style: 'flex: 1;', max: 19 })}</div>
        <div class="col" style="flex: 1;">${term('~/.config/everyindex/config.toml · mode 0600', [
          block(S.config_path),
          block(S.config_show, { cfg: { match: /semantic_url|triage_url/ } }),
          block(S.config_get, { get: { match: 'all' } }),
        ], { style: 'flex: 1;', max: 19 })}</div>`),
    },
    {
      id: '02-sources-and-sync',
      alt: `eidx source add registers ${f.sources} Sources in place, first sync indexes ${f.itemsIndexed} Items, idle sync skips all ${f.idleSkipped} in ${f.sync2Ms} ms with 0 copied and 0 modified.`,
      html: page(`
        <div class="col" style="flex: 1.55;">${term(T, [
          block(S.add_screens, { reg: { match: 'all' } }),
          block(S.add_notes), block(S.add_recordings), block(S.add_art),
          block(S.sync1),
          block(S.sync2, { idle: { cmd: true, match: 'all' } }),
        ], { style: 'flex: 1;', font: 14 })}</div>
        <div class="col" style="flex: 1;">${win('in-place SHA-1 check · isolated HOME', `
          <div class="kf-rows fit sync-rows" data-max="17">
            <div class="kr"><span>Items indexed</span><b>${f.itemsIndexed} across ${f.sources} Sources</b></div>
            <div class="kr" data-spot="inplace"><span>Idle pass</span><b>${f.sync2Ms} ms, updated=${f.idleUpdated}, indexed=${f.idleIndexed}</b></div>
            <div class="kr" data-spot="inplace"><span>Files copied</span><b>${f.filesCopied}</b></div>
            <div class="kr" data-spot="inplace"><span>Files modified</span><b>${f.filesModified} (sha1 + mtime verified)</b></div>
            <div class="kr"><span>Catalog</span><b>one SQLite file, ${(f.catalogBytes / (1024 * 1024)).toFixed(1)} MB</b></div>
          </div>`, { style: 'flex: 1;' })}</div>`, KF_CSS + SYNC_CSS),
    },
    {
      id: '03-doctor-and-status',
      alt: `eidx doctor verifies the cached unified Qwen3-VL reranker, and eidx status reports ${f.sources} Sources and ${f.itemsIndexed} active Items with zero stale entries.`,
      html: page(term(T, [
        block(S.doctor, { models: { match: /rerank_model|rerank_helper/ } }),
        block(S.status, { tbl: { match: /^(SOURCE|screens|notes|recordings|art) / }, roots: { match: /^Roots|^  [a-z]+ +~\// } }),
      ], { style: 'flex: 1;', font: 14.5 })),
    },
    {
      id: '04-maintenance',
      alt: `eidx source remove drops Catalog rows while leaving files on disk, eidx compact reclaims ${f.compactReclaimed}, and eidx completions prints shell completion scripts.`,
      html: page(`
        <div class="col" style="flex: 1.55;">${term(T, [
          block(S.source_remove, { rm: { match: 'all' } }),
          block(S.compact, { cp: { match: 'all' } }),
          block(S.completions),
        ], { style: 'flex: 1;', font: 14 })}</div>
        <div class="col" style="flex: 1;">${win('what maintenance touches', `
          <div class="kf-rows fit sync-rows" data-max="17">
            <div class="kr" data-spot="gone"><span>Removed</span><b>${f.removedItems} Items cleared from Catalog</b></div>
            <div class="kr" data-spot="gone"><span>Source files</span><b>still on disk, untouched</b></div>
            <div class="kr" data-spot="cmp"><span>Reclaimed</span><b>${f.compactReclaimed} via FTS5 + VACUUM + WAL</b></div>
            <div class="kr"><span>Catalog</span><b>${f.catalogBefore} -> ${f.catalogAfter}</b></div>
            <div class="kr"><span>Completions</span><b>zsh, bash, fish, elvish, PowerShell</b></div>
          </div>`, { style: 'flex: 1;' })}</div>`, KF_CSS + SYNC_CSS),
    },
    {
      id: '05-hybrid-search',
      alt: 'eidx search fuses lexical OCR, PDF text, Clipstral visual similarity, video Segments, Whisper transcripts, and --image look-alike retrieval.',
      html: page(term(T, [
        block(S.search_text, { seg: { match: /#(?:15000-30000|30000-45000) \[/ } }),
        block(S.search_visual, { vis: { match: /ocean_lighthouse_art\.png/ } }),
        block(S.search_speech, { tr: { match: /\(recordings:transcript\)/ } }),
        block(S.search_image, { img: { cmd: true, match: /ocean_lighthouse_art/ } }),
      ], { style: 'flex: 1;', font: 15 })),
    },
    {
      id: '06-bounded-peek',
      alt: 'Multi-frame OCR matches Aurora Billing Ledger 7742 across video Segments, while eidx peek returns the bounded OCR excerpt, 960x600 Segment 2 keyframe, and transcript.',
      html: page(`
        <div class="col" style="flex: 1.25;">${term(T, [
          block(S.search_ocr, { early: { match: /#15000-30000 / } }),
          block(S.peek_keyframe, { peek: { match: /^(keyframe:|--- ocr)/ }, slide: { match: /^AURORA BILLING LEDGER/ } }),
          S.peek_transcript ? block(S.peek_transcript, { trw: { match: /^--- transcript/ } }) : '',
        ], { style: 'flex: 1;', font: 14 })}</div>
        <div class="col" style="flex: 1;">${keyframeCard(session, kfUri)}</div>`, KF_CSS),
    },
    {
      id: '07-warm-helpers',
      alt: 'Warm MLX helpers on Apple Silicon stay resident over owner-only Unix sockets, achieving 17.8 ms visual search and 34.0 ms reranked search.',
      html: page(`
        <div class="col" style="flex: 0.86;">${win('Apple Silicon · warm search benchmarks', `
          <div class="metrics fit">
            <div><b>17.8 <small>ms</small></b><p>Visual search · Clipstral MLX</p></div>
            <div><b>34.0 <small>ms</small></b><p>Reranked · Qwen3-VL-Reranker-2B</p></div>
            <strong>34× to 46× faster than cold startup</strong>
          </div>`, { style: 'flex: 1;' })}</div>
        <div class="col" style="flex: 1.14;">${term('Local warm helpers · owner-only Unix sockets', [
          block(S.helper_status, { ready: { match: /ready=true/ } }),
          block(S.helper_stop, { stop: { cmd: true, match: 'all' } }),
          block(S.helper_idle, { idle: { match: 'all' } }),
        ], { style: 'flex: 1;', max: 21 })}</div>`, `
          .term-body { display: flex; flex-direction: column; justify-content: center; }
          .blk + .blk { margin-top: 1.4em; }
          .metrics { flex: 1; display: grid; align-content: center; gap: 48px; padding: 44px; font-size: 25px; }
          .metrics b { font-family: var(--mono); font-size: 3.4em; color: var(--accent); letter-spacing: -0.05em; line-height: 1.08; }
          .metrics small { font-size: 0.52em; }
          .metrics p { margin-top: 10px; color: var(--body); }
          .metrics strong { border-top: 1px solid var(--edge); padding-top: 28px; color: var(--ink); font-size: 0.92em; }
        `),
    },
    {
      id: '08-contacts-calendar-reminders',
      alt: 'Contacts vCard resolution connects Sarah Chen to Messages, Mail, and Calendar events at Red Bridge Café, alongside VTODO Reminders.',
      html: page(`
        <div class="col" style="flex: 1.05;">${term('Contacts + Messages + Mail resolution', [
          block(S.contacts_sync, { sync: { match: /indexed=1/ } }),
          block(S.people_search, { name: { cmd: true, match: 'all' } }),
          block(S.from_search),
        ], { style: 'flex: 1;', max: 19 })}</div>
        <div class="col" style="flex: 1;">${win('Calendar · Peek invitation excerpt', `
          <div class="excerpt fit"><div data-spot="event">
            <h2>${esc(eventLines[0])}</h2>${eventLines.slice(1).map((line) => `<p>${esc(line)}</p>`).join('')}
          </div></div>`, { style: 'flex: 1;' })}
        ${win('Reminders · VTODO search excerpt', `
          <div class="excerpt fit"><div data-spot="task">
            <h2>${esc(taskTitle)}</h2>
            <p>Status: open</p><p>${esc(taskNote)}</p>
          </div></div>`, { style: 'flex: 0.85;' })}</div>`, `
          .excerpt { flex: 1; display: grid; align-items: center; padding: 28px; font-size: 21px; color: var(--body); }
          .excerpt div { padding: 14px 18px; }
          .excerpt h2 { font-size: 1.4em; color: var(--ink); letter-spacing: -0.03em; margin-bottom: 10px; }
          .excerpt p { line-height: 1.46; }
        `),
    },
    {
      id: '09-raycast-quick-search',
      alt: 'Raycast Search Everyindex renders captured remote matches with bounded peek inspection, locator copy, and verified URL copy shortcuts.',
      html: page(`
        <div class="col" style="flex: 1.18;">${win('Raycast · Search Everyindex · illustrated from captured JSON Match', `
          <div class="quick fit">
            <div class="question" data-spot="query">${esc(S.raycast.display.split('"')[1])}</div>
            <div class="answer" data-spot="result">
              <div><b>Calendar · ${esc(hit.source_name)}</b><span>${esc(hit.peer)}</span></div>
              <p>${esc(meeting)}</p>
            </div>
            <div class="keys"><span><kbd>Return</kbd> Inspect</span><span><kbd>Cmd+C</kbd> Locator</span><span><kbd>Cmd+Shift+U</kbd> Verified URL</span></div>
          </div>`, { style: 'flex: 1;' })}</div>
        <div class="col" style="flex: 1;">${term('Natural-language app and date queries', [
          block(S.mail_search, { topic: { cmd: true } }),
          block(S.recent_search),
          block(S.memo_search, { date: { cmd: true } }),
        ], { style: 'flex: 1;', max: 19 })}</div>`, `
          .quick { flex: 1; display: grid; align-content: center; gap: 32px; padding: 36px; font-size: 26px; }
          .question { font-size: 1.15em; font-weight: 600; letter-spacing: -0.03em; padding: 16px 20px; border: 1px solid var(--edge); border-radius: 8px; background: var(--toolbar); }
          .answer { padding: 22px; line-height: 1.35; overflow-wrap: anywhere; border: 1px solid var(--line); border-radius: 8px; background: var(--surface-raised); }
          .answer div, .keys { display: flex; align-items: center; justify-content: space-between; font-size: 0.78em; }
          .answer div { color: var(--accent); margin-bottom: 16px; }
          .answer span, kbd { border-radius: 6px; padding: 4px 10px; background: var(--tint); border: 1px solid var(--tint-border); color: var(--accent); font-family: var(--mono); }
          .keys { color: var(--body); }
        `),
    },
    {
      id: '10-executor-discover-sync',
      alt: 'eidx executor discover inspects confirmed read-only app tools, sync indexes the mapping locally, and eidx peek returns executor_ref for Agent handoff.',
      html: page(`
        <div class="col" style="flex: 1;">${term('Executor discovery & read-only sync', [
          block(S.executor_discover, { apps: { match: /ledger|github|plaid/ } }),
          block(S.executor_discover_ledger, { tool: { match: /"tool":/ } }),
          block(S.executor_sync, { synced: { match: /"indexed":/ } }),
        ], { style: 'flex: 1;', max: 18 })}</div>
        <div class="col" style="flex: 1.08;">${term('eidx peek · executor_ref handoff to Executor', [
          block(S.executor_search),
          block(S.executor_peek_json, { ref: { match: /"executor_ref"|"app":|"id":/ } }),
        ], { style: 'flex: 1;', max: 17 })}</div>`),
    },
    {
      id: '11-office-and-mail',
      alt: 'Pure-Rust Interpreters index Office (.docx), RTF, HTML, and OpenDocument (.odt) files in place, while Mail Peek surfaces verified RFC 5322 Message-ID provenance.',
      html: page(`
        <div class="col" style="flex: 1.08;">${term('Pure-Rust Office, ODF, RTF & HTML Interpreters', [
          block(S.docs_sync),
          block(S.docs_docx, { docx: { cmd: true, match: /itinerary\.docx/ } }),
          block(S.docs_rtf),
          block(S.seed_search_html, { html: { match: /field-guide\.html/ } }),
          block(S.seed_search_odt, { odt: { match: /budget-notes\.odt/ } }),
        ], { style: 'flex: 1;', max: 18 })}</div>
        <div class="col" style="flex: 0.96;">${term('Catalog v7 · verified outer-header Mail Message-ID', [
          block(S.mail_peek, { msgid: { match: /^message_id:/ } }),
        ], { style: 'flex: 1;', max: 19 })}</div>`),
    },
    {
      id: '12-markdown-vault',
      alt: 'Obsidian frontmatter aliases and wiki-links find trip.md, and eidx peek returns both original Markdown text and structured extracted fields.',
      html: page(`
        <div class="col" style="flex: 1.08;">${term('Vault · search by alias or wiki-link', [
          block(S.vault_add), block(S.vault_sync),
          block(S.vault_alias, { alias: { cmd: true } }),
          block(S.vault_link, { link: { cmd: true } }),
        ], { style: 'flex: 1;', max: 19 })}</div>
        <div class="col" style="flex: 1;">${term('trip.md · original text and Markdown fields', [
          block(S.vault_peek, { fields: { match: /^(# Cabin weekend|= Pine Hideaway|#cabin|#travel|\[\[Red Bridge\]\])$/ } }),
        ], { style: 'flex: 1;', max: 19 })}</div>`),
    },
    {
      id: '13-mac-apps',
      alt: 'Five built-in Mac app Connectors use read-only private SQLite snapshots and in-place file readers with zero mutation.',
      html: page(`
        <div class="col" style="flex: 1;">${win('Mac apps · eidx source add --kind', `
          <div class="apps fit">
            ${[
              ['Apple Notes', 'apple-notes', 'notes'],
              ['Apple Voice Memos', 'apple-voice-memos', 'voicememos'],
              ['Browser (11 browsers)', 'browser', 'ardia, safari, firefox, zen, chrome, arc'],
              ['Apple Messages', 'apple-messages', 'messages, imessage'],
              ['Mail', 'apple-mail', 'mail, thunderbird, mbox, maildir'],
            ].map(([name, kind, aliases]) => `
              <div class="app"><strong>${name}</strong><code>--kind ${kind}</code><span>Aliases: <b>${aliases}</b></span></div>
            `).join('')}
          </div>`, { style: 'flex: 1;' })}</div>
        <div class="col" style="flex: 1.55;">${term('desk · isolated synthetic app fixtures', [
          block(S.app_list, { roots: { match: 'all' } }),
          block(S.app_sync, { sync: { match: /^Synced / } }),
          block(S.app_search, { message: { match: /red bridge/ } }),
        ], { style: 'flex: 1;', max: 18 })}</div>`, `
          .apps { display: grid; padding: 0 28px; flex: 1; grid-template-rows: repeat(5, 1fr); font-size: 18px; }
          .app { display: grid; align-content: center; gap: 8px; }
          .app + .app { border-top: 1px solid var(--edge); }
          .app strong { font-size: 1.24em; letter-spacing: -0.02em; }
          .app code { font: 0.96em var(--mono); color: var(--accent); justify-self: start; }
          .app span { color: var(--secondary); font-size: 0.84em; }
          .app b { font: 0.95em var(--mono); color: var(--body); }
        `),
    },
    {
      id: '14-chats-and-reading',
      alt: 'Seeded Kindle clippings, Apple Books annotations, portable bookmark exports, and WhatsApp/Telegram/Slack/Signal chat exports sync and search cleanly offline.',
      html: page(`
        <div class="col" style="flex: 1;">${term('Reading highlights & bookmarks · seed workspace', [
          block(S.seed_sync, { sync: { match: /^Synced '(kindle|apple-books|bookmarks)'/ } }),
          block(S.seed_search_kindle, { k: { match: /LSM-trees/ } }),
          block(S.seed_search_books, { b: { match: /data-ink/ } }),
          block(S.seed_search_bookmarks),
        ], { style: 'flex: 1;', max: 17.5 })}</div>
        <div class="col" style="flex: 1;">${term('Portable chat exports · WhatsApp / Telegram / Slack / Signal', [
          block(S.seed_add_chats),
          block(S.seed_search_chats, { chat: { cmd: true, match: /Sarah Chen/ } }),
        ], { style: 'flex: 1;', max: 18.5 })}</div>`),
    },
    {
      id: '15-mcp-and-privacy',
      alt: 'eidx mcp setup prints the Privacy boundary notice and client JSON, while eidx mcp serve exposes exactly search, peek, and triage with zero destructive tools.',
      html: page(`
        <div class="col" style="flex: 1;">${term(T, [
          block(S.mcp_setup, { priv: { match: /PRIVACY BOUNDARY|^Privacy boundary:/ } }),
        ], { style: 'flex: 1;', font: 13.5 })}</div>
        <div class="col" style="flex: 1.08;">${term(T, [
          block(S.mcp_serve, { list: { match: /^\{"name"/ } }),
        ], { style: 'flex: 1;', font: 13 })}${toolsCard(session)}</div>`, BOARD_CSS + TOOLS_CSS),
    },
    {
      id: '16-clef-triage',
      alt: `Clef evaluates screenshots with calibrated probabilities, ${f.clutterSelected} of ${f.screensEvaluated} clear the synthetic 0.80 bar, and eidx search --decision filters stored Decisions.`,
      html: page(`
        <div class="col" style="flex: 1;">${boardCard(session)}</div>
        <div class="col" style="flex: 1.12;">${term(T, [
          block(S.triage_select, { sel: { match: /=yes/ } }),
          block(S.triage_choice),
          block(S.search_decision, { dec: { cmd: true, match: 'all' } }),
        ], { style: 'flex: 1;', font: 13 })}</div>`, BOARD_CSS),
    },
    {
      id: '17-tailnet-peers',
      alt: 'eidx peer discover lists simulated Tailnet hosts, federated search returns local and desk matches together, remote peek fetches bounded text, and offline peers degrade cleanly.',
      html: page(`
        <div class="col" style="flex: 1;">${term('Discovery & federated search · loopback peer demo', [
          block(S.online, { add: { match: /^eidx peer add/ } }),
          block(S.peer_status, { status: { match: /^desk/ } }),
          block(S.peer_search, { remote: { match: /peer:\/\/desk\// } }),
        ], { style: 'flex: 1;', max: 18.5 })}</div>
        <div class="col" style="flex: 1;">${term('Remote Peek · desk only', [
          block(S.peer_peek, { excerpt: { match: /^Ledger 7742/ } }, { took: false }),
        ], { style: 'flex: 1.25;' })}${term('Same query · desk offline', [
          block(S.peer_offline, { warning: { match: /^warning:/ } }),
        ], { style: 'flex: 1;' })}</div>`, '.term-body { tab-size: 9; }'),
    },
    {
      id: '18-directory-overlay-suggest',
      alt: 'eidx directory overlay reads general and isolated financials.sqlite Catalogs completely offline, while eidx directory suggest emits compact inbox suggestions.',
      html: page(`
        <div class="col" style="flex: 1;">${term('eidx directory overlay · offline read-only + financials.sqlite', [
          block({
            ...S.directory_overlay,
            out: S.directory_overlay.out.replace(/\[\n\s+"([^"]+)",\n\s+"([^"]+)"\n\s+\]/g, '["$1", "$2"]'),
          }, { fin: { match: /"financials:Checking"|"Balance"|"Available"|"executorRef"/ } }),
        ], { style: 'flex: 1;', max: 16.5 })}</div>
        <div class="col" style="flex: 1.05;">${term('eidx directory suggest · inbox & Directory v1 drafts', [
          block(S.directory_suggest_inbox, { sug: { match: /field-toolkit|code-review|Operations Ledger/ } }),
        ], { style: 'flex: 1;', max: 18 })}</div>`),
    },
    {
      id: '19-watch-launchd-systemd',
      alt: 'eidx watch reacts to filesystem events in seconds, eidx launchd writes a macOS LaunchAgent, and eidx systemd print outputs Linux systemd --user service and timer units.',
      html: page(`
        <div class="col" style="flex: 1.06;">${term('Event-driven watch + macOS LaunchAgent', [
          block(S.watch, { listen: { match: /^watch: listening/ }, watch: { match: /^\[watch #2 events\]/ } }),
          block(S.launchd, { ld: { match: /^Installed LaunchAgent/ } }),
        ], { style: 'flex: 1;', max: 17.5 })}</div>
        <div class="col" style="flex: 1;">${term('Linux systemd --user · everyindex-sync.{service,timer}', [
          block(S.systemd_print, { timer: { match: /OnUnitInactiveSec|IOSchedulingClass|Nice=/ } }),
        ], { style: 'flex: 1;', max: 17 })}</div>`),
    },
    {
      id: '20-local-http-models',
      alt: 'All five loopback HTTP model URLs and ?auth=omlx live in one mode 0600 config.toml, verified offline by eidx doctor.',
      html: page(`
        <div class="col" style="flex: 1;">${term('Loopback HTTP models + authenticated oMLX in config.toml', [
          block(S.config_set_semantic),
          block(S.config_set_triage, { omlx: { cmd: true } }),
          block(S.config_show, { urls: { match: /127\.0\.0\.1/ } }),
        ], { style: 'flex: 1;', max: 18 })}</div>
        <div class="col" style="flex: 1.05;">${term('eidx doctor · loopback HTTP model diagnostics', [
          block(S.doctor_http, { checks: { match: /semantic|rerank|visual|speech|triage|ocr/ } }),
        ], { style: 'flex: 1;', max: 18 })}</div>`),
    },
  ];
}
