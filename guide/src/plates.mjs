// Builds the annotated 2x plates from captured eidx output.
// Each plate is a real-output terminal (plus product-data cards) on obsidian;
// spotlight cutouts and sage rings are measured from the live DOM.
import fs from 'node:fs';
import path from 'node:path';

export const PLATE_W = 1440;
export const PLATE_H = 900;

const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

function hlOut(line) {
  let s = esc(line);
  s = s.replace(/^\[(\d+\.\d+)\]/, '<span class="sc">[$1]</span>');
  s = s.replace(/\(([a-z_]+:[a-z_]+)\)/, '<span class="tag">($1)</span>');
  s = s.replace(/(#\d+-\d+)(\s\[\d+ms\.\.\d+ms\])?/g, '<span class="seg">$1$2</span>');
  s = s.replace(/=(yes)\b/g, '=<span class="yes">$1</span>');
  s = s.replace(/=(no)\b/g, '=<span class="no">$1</span>');
  s = s.replace(/(indexed=[1-9]\d*)/g, '<span class="yes">$1</span>');
  s = s.replace(/(updated=0)\b/g, '<span class="hdr">$1</span>');
  s = s.replace(/(&quot;readOnlyHint&quot;:true|&quot;destructiveHint&quot;:false)/g, '<span class="yes">$1</span>');
  s = s.replace(/(&quot;readOnlyHint&quot;:false)/g, '<span class="warn">$1</span>');
  s = s.replace(/(loaded=false)/g, '<span class="hdr">$1</span>');
  s = s.replace(/^(=== PRIVACY BOUNDARY WARNING.*===)$/, '<span class="warn">$1</span>');
  s = s.replace(/^(---.*---)$/, '<span class="hdr">$1</span>');
  return s;
}

function hlCmd(line) {
  let s = esc(line);
  s = s.replace(/(~\/&quot;.*?&quot;|&quot;.*?&quot;)/g, '<span class="str">$1</span>');
  s = s.replace(/(^|\s)(--?[a-z][a-z0-9-]*)/g, '$1<span class="flag">$2</span>');
  s = s.replace(/^(eidx|cp)\b/, '<span class="bin">$1</span>');
  s = s.replace(/(\|\s+|^\s*)(jq)\b/, '$1<span class="bin">$2</span>');
  s = s.replace(/^(EOF)$/, '<span class="hdr">$1</span>');
  return s;
}

function secs(ms) {
  return ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(2)} s`;
}

// spots: { [spotId]: { cmd?: bool, match?: RegExp | 'all' } } for this step
function block(step, spots = {}, { prompt = 'everyindex %', took = true } = {}) {
  const cmdLines = step.display.split('\n');
  const outLines = step.out ? step.out.split('\n') : [];
  const cmdSpot = Object.entries(spots).find(([, v]) => v.cmd)?.[0];
  const cmdMatch = (l) => Object.entries(spots).find(([, v]) => v.cmdMatch instanceof RegExp && v.cmdMatch.test(l))?.[0];
  const rows = [];
  cmdLines.forEach((l, i) => {
    const pre = i === 0 ? `<span class="pr">${esc(prompt)}</span> ` : '';
    const badge = i === 0 && took ? `<span class="took">${secs(step.ms)}</span>` : '';
    rows.push({ spot: cmdSpot || cmdMatch(l), html: `<div class="ln cmd${i === 0 && took ? ' first' : ''}">${pre}${hlCmd(l)}${badge}</div>` });
  });
  outLines.forEach((l) => {
    const sp = Object.entries(spots).find(([, v]) => v.match === 'all' || (v.match instanceof RegExp && v.match.test(l)))?.[0];
    rows.push({ spot: sp, html: `<div class="ln out">${l ? hlOut(l) : '&nbsp;'}</div>` });
  });
  // Consecutive lines with the same spot share one spaced group so rings sit in clear gutters.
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
    <header class="bar"><i class="d r"></i><i class="d y"></i><i class="d g"></i><span class="ttl">${esc(title)}</span></header>
    ${body}
  </section>`;
}

function term(title, blocks, { style = '', font = 14, max = 18 } = {}) {
  return win(title, `<div class="term-body" data-max="${max}" style="font-size:${font}px">${blocks.join('')}</div>`, { cls: 'term', style });
}

const BASE_CSS = `
  * { box-sizing: border-box; margin: 0; padding: 0; }
  html, body { width: ${PLATE_W}px; height: ${PLATE_H}px; overflow: hidden; }
  body { background: radial-gradient(1200px 700px at 85% -10%, rgba(175,197,142,0.10), transparent 60%),
    radial-gradient(900px 600px at 0% 110%, rgba(110,140,120,0.10), transparent 60%), #0e1212;
    font-family: -apple-system, "SF Pro Text", system-ui, sans-serif; color: #f3f5f0; -webkit-font-smoothing: antialiased; }
  .stage { position: absolute; inset: 30px 32px; display: flex; gap: 22px; }
  .col { display: flex; flex-direction: column; gap: 22px; min-width: 0; }
  .win { position: relative; display: flex; flex-direction: column; min-height: 0; border-radius: 13px; overflow: hidden;
    background: #0a0f0f; border: 1px solid rgba(232,240,228,0.16); box-shadow: 0 22px 60px rgba(0,0,0,0.55), inset 0 1px 0 rgba(255,255,255,0.04); }
  .bar { flex: none; height: 34px; display: flex; align-items: center; gap: 8px; padding: 0 14px; position: relative;
    background: linear-gradient(180deg, #1c2423, #161d1c); border-bottom: 1px solid rgba(232,240,228,0.10); }
  .d { width: 12px; height: 12px; border-radius: 50%; display: inline-block; }
  .d.r { background: #e2655c; } .d.y { background: #dcae4f; } .d.g { background: #6fae5f; }
  .ttl { position: absolute; left: 0; right: 0; text-align: center; font-size: 12.5px; font-weight: 600; color: #b7c1b4; letter-spacing: 0.01em; pointer-events: none; }
  .term-body { flex: 1; min-height: 0; overflow: hidden; padding: 14px 18px 16px;
    font-family: ui-monospace, "SF Mono", Menlo, monospace; line-height: 1.5; color: #c9d3c6; }
  .blk + .blk { margin-top: 0.85em; }
  .ln { white-space: pre-wrap; overflow-wrap: anywhere; position: relative; }
  .ln.cmd { color: #f3f5f0; }
  .ln.cmd + .ln.out { margin-top: 0.15em; }
  .spotgrp { margin: 12px 0; }
  .spotgrp:first-child { margin-top: 8px; }
  .pr { color: #afc58e; font-weight: 600; }
  .bin { color: #d9e8c2; font-weight: 700; }
  .flag { color: #9fb38c; }
  .str { color: #e8cf9a; }
  .ln.cmd.first { padding-right: 78px; }
  .took { position: absolute; right: 0; top: 0.12em; font-size: 0.82em; color: #7f8c7c; padding: 0 7px; border: 1px solid rgba(232,240,228,0.12); border-radius: 999px; line-height: 1.5; }
  .sc { color: #afc58e; }
  .tag { color: #8fb3ad; }
  .seg { color: #f0c987; }
  .yes { color: #b9d98f; font-weight: 600; }
  .no { color: #8d9a89; }
  .warn { color: #f0c987; font-weight: 600; }
  .hdr { color: #8fb3ad; }
  svg.ov { position: absolute; left: 0; top: 0; width: ${PLATE_W}px; height: ${PLATE_H}px; pointer-events: none; }
`;

const SPOT_SCRIPT = `
(() => {
  const PAD = 7;
  const groups = {};
  for (const el of document.querySelectorAll('[data-spot]')) {
    const r = el.getBoundingClientRect();
    const k = el.dataset.spot;
    const g = groups[k];
    groups[k] = g ? { l: Math.min(g.l, r.left), t: Math.min(g.t, r.top), r: Math.max(g.r, r.right), b: Math.max(g.b, r.bottom) }
                  : { l: r.left, t: r.top, r: r.right, b: r.bottom };
  }
  const rects = Object.entries(groups).map(([id, g]) => ({ id, x: g.l - PAD, y: g.t - PAD, w: g.r - g.l + PAD * 2, h: g.b - g.t + PAD * 2 }));
  const W = ${PLATE_W}, H = ${PLATE_H};
  const cut = rects.map((c) => '<rect x="' + c.x.toFixed(1) + '" y="' + c.y.toFixed(1) + '" width="' + c.w.toFixed(1) + '" height="' + c.h.toFixed(1) + '" rx="10" fill="black"/>').join('');
  const rings = rects.map((c) => {
    const a = 'x="' + c.x.toFixed(1) + '" y="' + c.y.toFixed(1) + '" width="' + c.w.toFixed(1) + '" height="' + c.h.toFixed(1) + '" rx="10" fill="none"';
    return '<rect ' + a + ' stroke="rgba(175,197,142,0.34)" stroke-width="7"/><rect ' + a + ' stroke="#afc58e" stroke-width="2.6"/>';
  }).join('');
  const svg = '<svg class="ov" viewBox="0 0 ' + W + ' ' + H + '" xmlns="http://www.w3.org/2000/svg"><defs><mask id="m"><rect width="' + W + '" height="' + H + '" fill="white"/>' + cut + '</mask></defs>'
    + '<rect width="' + W + '" height="' + H + '" fill="rgba(7,11,11,0.62)" mask="url(#m)"/>' + rings + '</svg>';
  document.body.insertAdjacentHTML('beforeend', svg);
  return rects;
})()`;

// Shrinks each terminal's font until its content fits; returns fit report.
export const FIT_SCRIPT = `
(() => {
  const report = [];
  const over = (el) => el.scrollHeight > el.clientHeight + 1 || el.scrollWidth > el.clientWidth + 1;
  for (const el of document.querySelectorAll('.term-body, .fit')) {
    let fs = parseFloat(getComputedStyle(el).fontSize);
    const max = parseFloat(el.dataset.max || (el.classList.contains('term-body') ? 18 : fs));
    // Grow to fill the window, then step back until nothing clips.
    while (!over(el) && fs < max) { fs += 0.25; el.style.fontSize = fs + 'px'; }
    const tight = (e) => {
      const bottom = Math.max(...[...e.children].map((c) => c.getBoundingClientRect().bottom));
      return over(e) || (e.classList.contains('term-body') && bottom > e.getBoundingClientRect().bottom - 14);
    };
    while (tight(el) && fs > 10.5) { fs -= 0.25; el.style.fontSize = fs + 'px'; }
    report.push({ cls: el.className, font: fs, overflow: over(el) });
  }
  return report;
})()`;

export { SPOT_SCRIPT };

function page(body, extraCss = '') {
  return `<!doctype html><html><head><meta charset="utf-8"><style>${BASE_CSS}${extraCss}</style></head><body><div class="stage">${body}</div></body></html>`;
}

function boardCard(session) {
  const rows = session.board.map((r, i) => {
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
  const choiceRows = Object.entries(c.probabilities).sort((a, b) => b[1] - a[1]).map(([k, v]) => `
      <div class="cr"><span class="ck">${esc(k)}</span><span class="track"><span class="fill ${k === c.outcome ? 'yes' : 'no'}" style="width:${(v * 100).toFixed(1)}%"></span></span><span class="pv">${v.toFixed(2)}</span></div>`).join('');
  return `
    ${win(`triage --json · is_throwaway_clutter · ${session.clefModel} · 0.80 is a synthetic demo bar`, `
      <div class="board fit" data-max="14.5">
        <div class="bh"><span class="bn">Item in screens</span><span>Call</span><span>P(yes) <em>· 0.80 bar</em></span><span></span><span class="cv">Conf</span></div>
        ${rows}
      </div>`, { style: 'flex: 1 1 auto;' })}
    ${win('triage --json --no-persist · bucket · choice', `
      <div class="board choice fit">
        ${choiceRows}
        <div class="cfoot">outcome <b>${esc(c.outcome)}</b> · confidence ${c.confidence.toFixed(2)}</div>
      </div>`, { style: 'flex: none;' })}`;
}

const BOARD_CSS = `
  .board { flex: 1; min-height: 0; padding: 10px 16px 12px; font-size: 13px; display: flex; flex-direction: column; gap: 2px; overflow: hidden; }
  .bh, .br { display: grid; grid-template-columns: minmax(0, 1fr) 3.6em 7.5em 2.9em 2.9em; gap: 0.7em; align-items: center; padding: 0.42em 0.6em; border-radius: 8px; }
  .bh { color: #8d9a89; font-size: 0.82em; text-transform: uppercase; letter-spacing: 0.08em; font-weight: 700; border-bottom: 1px solid rgba(232,240,228,0.08); margin-bottom: 4px; }
  .bh > span { white-space: nowrap; overflow: visible; }
  .bh em { font-style: normal; text-transform: none; letter-spacing: 0; color: #f0c987; font-weight: 600; }
  .br:nth-child(odd) { background: rgba(255,255,255,0.02); }
  .bn { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 0.96em; color: #dfe6dc; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .pill { justify-self: start; font-size: 0.85em; font-weight: 700; padding: 2px 9px; border-radius: 999px; }
  .pill.yes { background: rgba(175,197,142,0.20); color: #cfe6a9; border: 1px solid rgba(175,197,142,0.45); }
  .pill.no { background: rgba(255,255,255,0.05); color: #9aa697; border: 1px solid rgba(232,240,228,0.12); }
  .track { position: relative; height: 8px; border-radius: 99px; background: rgba(255,255,255,0.06); overflow: visible; display: block; }
  .fill { position: absolute; left: 0; top: 0; bottom: 0; border-radius: 99px; }
  .fill.yes { background: linear-gradient(90deg, #7f9a63, #afc58e); }
  .fill.no { background: rgba(183,193,180,0.35); }
  .mark { position: absolute; left: 80%; top: -4px; bottom: -4px; width: 0; border-left: 1.5px dashed #f0c987; }
  .pv, .cv { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 0.92em; text-align: right; color: #c9d3c6; }
  .cv { color: #8d9a89; }
  .choice { gap: 7px; padding: 14px 18px; }
  .cr { display: grid; grid-template-columns: 90px minmax(0,1fr) 44px; gap: 12px; align-items: center; }
  .ck { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-size: 12.5px; color: #dfe6dc; }
  .cfoot { margin-top: 4px; font-size: 12px; color: #8d9a89; } .cfoot b { color: #cfe6a9; }
`;

function plistCard(session) {
  const lines = session.plist.trimEnd().split('\n');
  let spot = null;
  const html = lines.map((l) => {
    const key = l.match(/<key>([^<]+)<\/key>/)?.[1];
    if (key) spot = /^(WatchPaths|StartInterval)$/.test(key) ? 'plist' : null;
    else if (/^\s*<key>|^\s*<\/dict>/.test(l)) spot = null;
    let t = esc(l);
    t = t.replace(/(&lt;\/?(?:key|string|integer|array|dict|plist)[^&]*&gt;)/g, '<span class="xt">$1</span>');
    t = t.replace(/(&lt;key&gt;<\/span>)([^&]+)(<span)/, '$1<span class="flag">$2</span>$3');
    return `<div class="ln"${spot ? ` data-spot="${spot}"` : ''}>${t || '&nbsp;'}</div>`;
  });
  // Consecutive spotted lines share one group so the ring wraps them as a block.
  let out = '';
  for (let i = 0; i < html.length;) {
    const m = html[i].match(/ data-spot="(\w+)"/);
    if (!m) { out += html[i++]; continue; }
    let inner = '';
    while (i < html.length && html[i].includes(` data-spot="${m[1]}"`)) inner += html[i++].replace(` data-spot="${m[1]}"`, '');
    out += `<div class="spotgrp" data-spot="${m[1]}">${inner}</div>`;
  }
  return win('~/Library/LaunchAgents/com.everyindex.sync.plist', `<div class="term-body plist" data-max="15" style="font-size:12px">${out}</div>`, { cls: 'term', style: 'flex: 1;' });
}

const PLIST_CSS = `
  .plist .xt { color: #6f7d6c; }
  .plist .spotgrp { margin: 8px 0; }
`;

function syncCard(session) {
  const f = session.facts;
  const rows = [
    ['Items indexed', `${f.itemsIndexed} across ${f.sources} Sources`, ''],
    ['Idle pass', `${f.sync2Ms} ms, updated=${f.idleUpdated}, indexed=${f.idleIndexed}`, 'inplace'],
    ['Files copied', `${f.filesCopied}`, 'inplace'],
    ['Files modified', `${f.filesModified} (sha1 + mtime, before vs after)`, 'inplace'],
    ['Catalog', `one SQLite file, ${(f.catalogBytes / 1e6).toFixed(1)} MB`, ''],
  ];
  return win('in-place check · temp HOME', `
    <div class="kf-rows fit sync-rows" data-max="17">${rows.map(([a, b, sp]) => `<div class="kr"${sp ? ` data-spot="${sp}"` : ''}><span>${esc(a)}</span><b>${esc(b)}</b></div>`).join('')}</div>`, { style: 'flex: 1 1 auto;' });
}

const SYNC_CSS = `
  .sync-rows { flex: 1; padding: 22px; justify-content: center; gap: 14px; }
  .sync-rows .kr { grid-template-columns: 7.6em 1fr; }
`;

function maintCard(session) {
  const f = session.facts;
  const rows = [
    ['Removed', `${f.removedItems} Items from the Catalog`, 'gone'],
    ['Source files', `${f.scratchFileKept ? 'still on disk' : 'GONE'}, untouched`, 'gone'],
    ['Reclaimed', `${f.compactReclaimed} by compact`, 'cmp'],
    ['Catalog', `${f.catalogBefore} to ${f.catalogAfter}, still one SQLite file`, ''],
    ['Completions', 'zsh, bash, fish, elvish, PowerShell', ''],
  ];
  return win('what each command touches · temp HOME', `
    <div class="kf-rows fit sync-rows" data-max="17">${rows.map(([a, b, sp]) => `<div class="kr"${sp ? ` data-spot="${sp}"` : ''}><span>${esc(a)}</span><b>${esc(b)}</b></div>`).join('')}</div>`, { style: 'flex: 1 1 auto;' });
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

const TOOLS_CSS = `
  .tools { gap: 6px; padding: 12px 16px 14px; }
  .tr-row { display: grid; grid-template-columns: 4.6em minmax(0, 1fr) 7.4em 10.4em; gap: 0.8em; align-items: center; padding: 0.45em 0.6em; border-radius: 8px; }
  .tr-row.th { color: #8d9a89; font-size: 0.82em; text-transform: uppercase; letter-spacing: 0.08em; font-weight: 700; border-bottom: 1px solid rgba(232,240,228,0.08); }
  .tn { font-family: ui-monospace, "SF Mono", Menlo, monospace; color: #dfe6dc; font-weight: 600; }
  .tt { color: #b7c1b4; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .tw { color: #c9d3c6; font-size: 0.92em; }
  .tools .pill.no { color: #f0c987; border-color: rgba(240,201,135,0.4); background: rgba(240,201,135,0.08); }
`;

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
  return win(`keyframe.jpg · peek --json`, `
    <div class="kf">
      <div class="kf-img" data-spot="frame"><img src="${kfUri}" alt="keyframe"></div>
      <div class="kf-rows fit" data-max="17">${rows.map(([a, b]) => `<div class="kr"><span>${esc(a)}</span><b>${esc(b)}</b></div>`).join('')}</div>
    </div>`, { style: 'flex: 1 1 auto;' });
}

const KF_CSS = `
  .kf { flex: 1; display: flex; flex-direction: column; justify-content: center; gap: 22px; padding: 22px; min-height: 0; }
  .kf-img { align-self: center; border-radius: 10px; overflow: hidden; border: 1px solid rgba(232,240,228,0.16); line-height: 0; }
  .kf-img { width: 100%; } .kf-img img { width: 100%; aspect-ratio: 512 / 320; height: auto; display: block; }
  .kf-rows { display: flex; flex-direction: column; gap: 8px; overflow: hidden; }
  .kf-rows { font-size: 13px; } .kr { display: grid; grid-template-columns: 8.6em 1fr; gap: 0.9em; padding: 0.75em 0.95em; border-radius: 9px; background: rgba(255,255,255,0.03); border: 1px solid rgba(232,240,228,0.08); }
  .kr span { color: #8d9a89; font-weight: 600; } .kr b { font-family: ui-monospace, "SF Mono", Menlo, monospace; font-weight: 400; font-size: 0.96em; color: #dfe6dc; }
`;

export function plateSpecs(session, captureDir) {
  const S = session.steps;
  const kfUri = `data:image/jpeg;base64,${fs.readFileSync(path.join(captureDir, 'keyframe.jpg')).toString('base64')}`;
  const T = 'zsh · /workspace/everyindex';
  const f = session.facts;
  return [
    {
      id: '01-sources-and-sync',
      alt: `eidx source add registers ${f.sources} Sources in place, a first sync indexes ${f.itemsIndexed} Items, and an idle sync skips all ${f.idleSkipped} in ${f.sync2Ms} ms with 0 files copied and 0 files modified.`,
      html: page(`
        <div class="col" style="flex: 1.62;">${term(T, [
          block(S.add_screens, { reg: { match: 'all' } }),
          block(S.add_notes), block(S.add_recordings), block(S.add_art),
          block(S.sync1),
          block(S.sync2, { idle: { cmd: true, match: 'all' } }),
        ], { style: 'flex: 1;', font: 14 })}</div>
        <div class="col" style="flex: 1;">${syncCard(session)}</div>`, KF_CSS + SYNC_CSS),
    },
    {
      id: '02-hybrid-search',
      alt: 'eidx search fuses OCR, PDF text, Clipstral visual similarity, video Segments, and a Whisper transcript into compact Matches, and --image finds look-alike pictures.',
      html: page(term(T, [
        block(S.search_text, { seg: { match: /#(?:15000-30000|30000-45000) \[/ } }),
        block(S.search_visual, { vis: { match: /ocean_lighthouse_art\.png - / } }),
        block(S.search_speech, { tr: { match: /\(recordings:transcript\)/ } }),
        block(S.search_image, { img: { cmd: true, match: /^\[[\d.]+\] \(art:visual\) ~\/Pictures\/Art\/ocean_lighthouse_art/ } }),
      ], { style: 'flex: 1;', font: 15 })),
    },
    {
      id: '03-bounded-peek',
      alt: 'The first Segment contains Ledger 7742 in its multi-frame OCR even though the midpoint keyframe shows the dashboard.',
      html: page(`
        <div class="col" style="flex: 1.25;">${term(T, [
          block(S.search_ocr, { early: { match: /#0-15000 / } }),
          block(S.peek_keyframe, { peek: { match: /^(keyframe:|--- ocr)/ }, slide: { match: /^AURORA BILLING LEDGER/ } }),
          S.peek_transcript ? block(S.peek_transcript, { trw: { match: /^--- transcript/ } }) : '',
        ], { style: 'flex: 1;', font: 14.5 })}</div>
        <div class="col" style="flex: 1;">${keyframeCard(session, kfUri)}</div>`, KF_CSS),
    },
    {
      id: '04-clef-triage',
      alt: `Clef triage scores every screenshot with a calibrated yes or no Decision, ${f.clutterSelected} of ${f.screensEvaluated} clear the synthetic 0.80 demo bar, and eidx search --decision filters Matches by that stored Decision.`,
      html: page(`
        <div class="col" style="flex: 1;">${boardCard(session)}</div>
        <div class="col" style="flex: 1.12;">${term(T, [
          block(S.triage_select, { sel: { match: /=yes/ } }),
          block(S.triage_choice),
          block(S.search_decision, { dec: { cmd: true, match: 'all' } }),
        ], { style: 'flex: 1;', font: 13 })}</div>`, BOARD_CSS),
    },
    {
      id: '05-watch-and-launchd',
      alt: 'eidx watch listens for filesystem events, a new screenshot lands, one events tick indexes it, and eidx launchd install --no-load writes a real com.everyindex.sync LaunchAgent with WatchPaths and a 300 s fallback.',
      html: page(`
        <div class="col" style="flex: 1.08;">${term(T, [
          block(S.watch, { listen: { match: /^watch: listening/ }, drop: { cmdMatch: /^cp / }, watch: { match: /^\[watch #2 events\]/ } }),
          block(S.launchd, { ld: { match: /^Installed LaunchAgent/ } }),
        ], { style: 'flex: 1;', font: 14 })}</div>
        <div class="col" style="flex: 1;">${plistCard(session)}</div>`, PLIST_CSS),
    },
    {
      id: '06-mcp-and-privacy',
      alt: 'eidx mcp setup prints the Privacy boundary warning and a client config, and a real tools/list call over stdio shows only search, peek, and triage, with no tool that changes files.',
      html: page(`
        <div class="col" style="flex: 1;">${term(T, [
          block(S.mcp_setup, { priv: { match: /PRIVACY BOUNDARY|^Privacy boundary:/ } }),
        ], { style: 'flex: 1;', font: 13.5 })}</div>
        <div class="col" style="flex: 1.08;">${term(T, [
          block(S.mcp_serve, { list: { match: /^\{"name"/ } }),
        ], { style: 'flex: 1;', font: 13 })}${toolsCard(session)}</div>`, BOARD_CSS + TOOLS_CSS),
    },
    {
      id: '07-doctor-and-status',
      alt: `eidx doctor shows rerank_model and visual_rerank_model with download hints. In the full demo, eidx status shows ${f.sources} Sources with per-Source Items, Segments, Interpretations, Embeddings, Decisions, and last sync, all read-only.`,
      html: page(term(T, [
        block(S.doctor, { models: { match: /rerank_model|^\s+hint:/ } }),
        block(S.status, { tbl: { match: /^(SOURCE|screens|notes|recordings|art) / }, roots: { match: /^Roots|^  [a-z]+ +~\// } }),
      ], { style: 'flex: 1;', font: 14 })),
    },
    {
      id: '08-maintenance',
      alt: `eidx source remove drops one Source from the Catalog and leaves its files on disk, eidx compact reclaims ${f.compactReclaimed} of Catalog space, and eidx completions prints a zsh completion script.`,
      html: page(`
        <div class="col" style="flex: 1.55;">${term(T, [
          block(S.source_remove, { rm: { match: 'all' } }),
          block(S.compact, { cp: { match: 'all' } }),
          block(S.completions),
        ], { style: 'flex: 1;', font: 14 })}</div>
        <div class="col" style="flex: 1;">${maintCard(session)}</div>`, KF_CSS + SYNC_CSS),
    },
  ];
}
