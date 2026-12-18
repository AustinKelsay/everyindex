// Builds the annotated 2x plates from captured eidx output.
// Numbered pins and selection outlines follow the measured output groups.
import { phosphorCss } from './brand.mjs';
import fs from 'node:fs';
import path from 'node:path';

export const PLATE_W = 1440;
export const PLATE_H = 900;

const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

function hlOut(line) {
  let s = esc(line);
  s = s.replace(/^(\[OK +\])/, '<span class="yes">$1</span>');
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
    <header class="bar"><span class="ttl">${esc(title)}</span></header>
    ${body}
  </section>`;
}

function term(title, blocks, { style = '', font = 14, max = 18 } = {}) {
  return win(title, `<div class="term-body" data-max="${max}" style="font-size:${font}px">${blocks.join('')}</div>`, { cls: 'term', style });
}

const BASE_CSS = `
  ${phosphorCss}
  html, body { width: ${PLATE_W}px; height: ${PLATE_H}px; overflow: hidden; }
  body { background: var(--base); }
  .stage { position: absolute; inset: 30px 32px; display: flex; gap: 26px; }
  .col { display: flex; flex-direction: column; gap: 22px; min-width: 0; }
  .win { position: relative; display: flex; flex-direction: column; min-height: 0; border-radius: 4px; overflow: hidden; }
  .bar { height: 40px; font-size: 13px; }
  .ttl { margin: 0 77px; text-align: center; line-height: 1.15; }
  .term-body { flex: 1; min-height: 0; overflow: hidden; padding: 14px 20px 16px;
    font-family: var(--mono); line-height: 1.5; color: var(--body); background: var(--surface); }
  .blk + .blk { margin-top: 0.85em; }
  .ln { white-space: pre-wrap; overflow-wrap: anywhere; position: relative; }
  .ln.cmd { color: var(--ink); }
  .ln.cmd + .ln.out { margin-top: 0.15em; }
  .spotgrp { margin: 16px 0; }
  .spotgrp:first-child { margin-top: 8px; }
  .pr { color: var(--accent); font-weight: 600; }
  .bin { color: var(--ink); font-weight: 700; }
  .flag { color: #9edcfd; white-space: nowrap; }
  .str { color: #dafa9b; }
  .ln.cmd.first { padding-right: 78px; }
  .took { position: absolute; right: 0; top: 0.12em; font-size: 0.82em; color: var(--secondary); padding: 0 7px; border: 1px solid var(--line); border-radius: 999px; line-height: 1.5; }
  .sc { color: var(--accent); }
  .tag { color: #9edcfd; }
  .seg { color: #ffc574; }
  .yes { color: var(--ok); font-weight: 600; }
  .no { color: var(--secondary); }
  .warn { color: #ffc574; font-weight: 600; }
  .hdr { color: #9edcfd; }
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
  const rings = rects.map((c, index) => {
    const pin = '<g transform="translate(' + (c.x - 9) + ' ' + (c.y + c.h / 2) + ')">'
      + '<circle r="13" fill="var(--accent)" stroke="var(--base)" stroke-width="2"/>'
      + '<text fill="var(--base)" font-size="14" font-weight="650" text-anchor="middle" y="5">' + (index + 1) + '</text></g>';
    return '<rect x="' + c.x + '" y="' + c.y + '" width="' + c.w + '" height="' + c.h
      + '" rx="8" fill="rgba(194,255,78,.045)" stroke="var(--accent)" stroke-width="2"/>' + pin;
  }).join('');
  const svg = '<svg class="ov" viewBox="0 0 ' + W + ' ' + H + '" xmlns="http://www.w3.org/2000/svg">' + rings + '</svg>';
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
    const clipped = [...el.querySelectorAll('.ln, .bn, .tt, .pill, .kr')].some(over);
    report.push({ cls: el.className, font: fs, overflow: over(el) || clipped });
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
  .bh, .br { display: grid; grid-template-columns: minmax(0, 1fr) 3.6em 7.5em 2.9em 2.9em; gap: 0.7em; align-items: center; padding: 0.42em 0.6em; border-radius: 4px; }
  .bh { color: var(--secondary); font-size: 0.88em; font-weight: 700; border-bottom: 1px solid var(--line); margin-bottom: 4px; }
  .bh > span { white-space: normal; }
  .bh em { font-style: normal; text-transform: none; letter-spacing: 0; color: #ffc574; font-weight: 600; }
  .br:nth-child(odd) { background: var(--toolbar); }
  .bn { font-family: var(--mono); font-size: 0.96em; color: var(--ink); overflow-wrap: anywhere; }
  .pill { justify-self: start; font-size: 0.85em; font-weight: 700; padding: 2px 9px; border-radius: 999px; }
  .pill.yes { background: var(--tint); color: var(--accent); border: 1px solid var(--tint); }
  .pill.no { background: var(--toolbar); color: var(--body); border: 1px solid var(--line); }
  .track { position: relative; height: 8px; border-radius: 99px; background: var(--edge); overflow: visible; display: block; }
  .fill { position: absolute; left: 0; top: 0; bottom: 0; border-radius: 99px; }
  .fill.yes { background: linear-gradient(90deg, var(--ok), var(--accent)); }
  .fill.no { background: var(--secondary); }
  .mark { position: absolute; left: 80%; top: -4px; bottom: -4px; width: 0; border-left: 1.5px dashed #ffc574; }
  .pv, .cv { font-family: var(--mono); font-size: 0.92em; text-align: right; color: var(--body); }
  .cv { color: var(--secondary); }
  .choice { gap: 7px; padding: 14px 18px; }
  .cr { display: grid; grid-template-columns: 90px minmax(0,1fr) 44px; gap: 12px; align-items: center; }
  .ck { font-family: var(--mono); font-size: 12.5px; color: var(--ink); }
  .cfoot { margin-top: 4px; font-size: 12px; color: var(--secondary); } .cfoot b { color: var(--accent); }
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
  .plist { line-height: 1.32; }
  .plist .xt { color: var(--secondary); }
  .plist .spotgrp { margin: 8px 0; }
`;

function syncCard(session) {
  const f = session.facts;
  const rows = [
    ['Items indexed', `${f.itemsIndexed} across ${f.sources} Sources`, ''],
    ['Idle pass', `${f.sync2Ms} ms, updated=${f.idleUpdated}, indexed=${f.idleIndexed}`, 'inplace'],
    ['Files copied', `${f.filesCopied}`, 'inplace'],
    ['Files modified', `${f.filesModified} (sha1 + mtime, before vs after)`, 'inplace'],
    ['Catalog', `one SQLite file, ${(f.catalogBytes / (1024 * 1024)).toFixed(1)} MB`, ''],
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
  .tr-row { display: grid; grid-template-columns: 4.6em minmax(0, 1fr) 7.4em 10.4em; gap: 0.8em; align-items: center; padding: 0.45em 0.6em; border-radius: 4px; }
  .tr-row.th { color: var(--secondary); font-size: 0.88em; font-weight: 700; border-bottom: 1px solid var(--line); }
  .tn { font-family: var(--mono); color: var(--ink); font-weight: 600; }
  .tt { color: var(--body); }
  .tw { color: var(--body); font-size: 0.92em; }
  .tools .pill.no { color: #ffc574; border-color: rgba(240,201,135,0.4); background: rgba(240,201,135,0.08); }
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
  .kf-img { align-self: center; border-radius: 4px; overflow: hidden; border: 1px solid var(--line); line-height: 0; }
  .kf-img { width: 100%; } .kf-img img { width: 100%; aspect-ratio: 512 / 320; height: auto; display: block; }
  .kf-rows { display: flex; flex-direction: column; gap: 8px; overflow: hidden; }
  .kf-rows { font-size: 13px; } .kr { display: grid; grid-template-columns: 8.6em 1fr; gap: 0.9em; padding: 0.75em 0.95em; border-radius: 4px; background: var(--toolbar); border: 1px solid var(--line); }
  .kr span { color: var(--secondary); font-weight: 600; } .kr b { font-family: var(--mono); font-weight: 400; font-size: 0.96em; color: var(--ink); }
`;

export function plateSpecs(session, captureDir) {
  const S = session.steps;
  const kfUri = `data:image/jpeg;base64,${fs.readFileSync(path.join(captureDir, 'keyframe.jpg')).toString('base64')}`;
  const T = 'zsh · /workspace/everyindex';
  const setup = JSON.parse(S.setup_json.out);
  const hit = JSON.parse(S.raycast.out).matches[0];
  const f = session.facts;
  // Keep illustrated cards readable. The full locators and generated filenames
  // remain available in the captured session.
  const eventLines = S.calendar_peek.out.split(' ---\n').at(-1).split('\n');
  const meeting = hit.snippet.split(' - Calendar/')[0].replace(/^text · txt · /, '');
  const [taskTitle, taskNote] = S.reminders_search.out.split(' - ').at(-1).split(' Status: open ');
  return [
    {
      id: '11-setup',
      alt: 'The dry run lists 12 Source kinds, including live and export choices for Calendar, Reminders and Contacts. The JSON plan starts with all changes disabled.',
      html: page(`
        <div class="col" style="flex: 1.6;">${term('First launch · isolated home', [
          block(S.setup, { roots: { match: /\(live macOS\)/ }, empty: { match: /^No changes/ } }),
        ], { style: 'flex: 1;', max: 21 })}</div>
        <div class="col" style="flex: 1;">${win('eidx setup --dry-run --json · plan', `
          <div class="kf-rows fit sync-rows" data-max="21">
            ${Object.entries(setup.plan).map(([key, value]) => `<div class="kr"><span>${esc(key)}</span><b>${esc(JSON.stringify(value))}</b></div>`).join('')}
            <div class="kr" data-spot="catalog"><span>catalog_exists</span><b>${setup.catalog_exists}</b></div>
          </div>`, { style: 'flex: 1;' })}</div>`, KF_CSS + SYNC_CSS + '.sync-rows .kr { grid-template-columns: 1fr auto; }'),
    },
    {
      id: '12-contacts',
      alt: 'Syncing only Sarah Chen’s vCard connects a phone number in Messages and an email address in Mail. The cabin query finds the red bridge.',
      html: page(`
        <div class="col" style="flex: 1;">${term('desk · one vCard, two handles', [
          block(S.contacts_add), block(S.contacts_sync, { sync: { match: /indexed=1/ } }),
          block(S.contacts_search, { contact: { match: 'all' } }),
        ], { style: 'flex: 1;', max: 21 })}</div>
        <div class="col" style="flex: 1.15;">${term('desk · name, participant and sender', [
          block(S.people_search, { name: { cmd: true, match: 'all' } }),
          block(S.with_search), block(S.from_search, { sender: { cmd: true } }),
        ], { style: 'flex: 1;', max: 21 })}</div>`),
    },
    {
      id: '16-calendar-reminders',
      alt: 'An attendee email connects Sarah to Cabin plans at Red Bridge Café. A separate VTODO export returns File quarterly taxes.',
      html: page(`
        <div class="col" style="flex: 1;">${term('Calendar · events.ics · VEVENT', [
          block(S.calendar_add), block(S.calendar_sync),
          block({ ...S.calendar_search, out: '' }, { name: { cmd: true } }),
        ], { style: 'flex: 1;', max: 21 })}
        ${win('Peek · invitation excerpt', `
          <div class="excerpt fit"><div data-spot="event">
            <h2>${esc(eventLines[0])}</h2>${eventLines.slice(1).map(line => `<p>${esc(line)}</p>`).join('')}
          </div></div>`, { style: 'flex: .85;' })}</div>
        <div class="col" style="flex: 1;">${term('Reminders · tasks.ics · VTODO', [
          block(S.reminders_add), block(S.reminders_sync),
          block({ ...S.reminders_search, out: '' }, { topic: { cmd: true } }),
        ], { style: 'flex: 1;', max: 21 })}
        ${win('Search · task excerpt', `
          <div class="excerpt fit"><div data-spot="task">
            <h2>${esc(taskTitle)}</h2>
            <p>Status: open</p><p>${esc(taskNote)}</p>
          </div></div>`, { style: 'flex: .85;' })}</div>`, `
          .excerpt { flex: 1; display: grid; align-items: center; padding: 34px; font-size: 24px; color: var(--body); }
          .excerpt div { padding: 16px 22px; }
          .excerpt h2 { font-size: 1.5em; color: var(--ink); letter-spacing: -.035em; margin-bottom: 14px; }
          .excerpt p { line-height: 1.48; }
        `),
    },
    {
      id: '17-warm-helpers',
      alt: 'Apple Silicon benchmarks show 17.8 ms for visual search and 34.0 ms for reranked search. Status shows both helpers ready, then none after stop.',
      html: page(`
        <div class="col" style="flex: .83;">${win('Apple Silicon · warm search benchmarks', `
          <div class="metrics fit">
            <div><b>17.8 <small>ms</small></b><p>Visual search · Clipstral</p></div>
            <div><b>34.0 <small>ms</small></b><p>Reranked · Qwen3-VL</p></div>
            <strong>34× to 46× faster</strong>
          </div>`, { style: 'flex: 1;' })}</div>
        <div class="col" style="flex: 1.17;">${term('Local helpers · isolated session', [
          block(S.helper_status, { ready: { match: /ready=true/ } }),
          block(S.helper_stop, { stop: { cmd: true, match: 'all' } }),
          block(S.helper_idle, { idle: { match: 'all' } }),
        ], { style: 'flex: 1;', max: 23 })}</div>`, `
          .term-body { display: flex; flex-direction: column; justify-content: center; }
          .blk + .blk { margin-top: 1.5em; }
          .metrics { flex: 1; display: grid; align-content: center; gap: 58px; padding: 50px; font-size: 28px; }
          .metrics b { font-size: 4em; color: var(--accent); letter-spacing: -.06em; line-height: 1.08; }
          .metrics small { font-size: .55em; }
          .metrics p { margin-top: 12px; color: var(--body); }
          .metrics strong { border-top: 1px solid var(--edge); padding-top: 34px; }
        `),
    },
    {
      id: '18-peer-discovery',
      alt: 'Local discovery shows desk online and studio offline. The online-only view suggests a registration command for desk with a token variable name.',
      html: page(`
        <div class="col" style="flex: 1;">${term('Laptop · simulated Tailnet · local status only', [
          block(S.discover, { machines: { match: /^(desk|studio)/ } }),
          block(S.online, { filter: { cmd: true }, add: { match: /^eidx peer add/ } }),
        ], { style: 'flex: 1;', max: 26 })}</div>`, '.blk + .blk { margin-top: 1.6em; }'),
    },
    {
      id: '13-markdown',
      alt: 'An alias and a wiki-link both find trip.md. Peek shows the original note and the title, alias, tags, heading and link extracted by Sync.',
      html: page(`
        <div class="col" style="flex: 1.1;">${term('Vault · search by alias or link', [
          block(S.vault_add), block(S.vault_sync),
          block(S.vault_alias, { alias: { cmd: true } }), block(S.vault_link, { link: { cmd: true } }),
        ], { style: 'flex: 1;', max: 20 })}</div>
        <div class="col" style="flex: 1;">${term('trip.md · original text and Markdown fields', [
          block(S.vault_peek, { fields: { match: /^(# Cabin weekend|= Pine Hideaway|#cabin|#travel|\[\[Red Bridge\]\])$/ } }),
        ], { style: 'flex: 1;', max: 20 })}</div>`),
    },
    {
      id: '19-office-and-mail',
      alt: 'Pure-Rust Interpreters index .docx and .rtf files with zero external tools, and eidx peek surfaces the verified RFC 5322 outer-header message_id for Apple Mail messages.',
      html: page(`
        <div class="col" style="flex: 1.08;">${term('Docs · pure-Rust Office and RTF Interpreters', [
          block(S.docs_add),
          block(S.docs_sync, { sync: { match: /indexed=2/ } }),
          block(S.docs_docx, { docx: { cmd: true, match: /itinerary\.docx/ } }),
          block(S.docs_rtf, { rtf: { match: /packing\.rtf/ } }),
        ], { style: 'flex: 1;', max: 19 })}</div>
        <div class="col" style="flex: 1;">${term('Catalog v7 · verified outer-header Mail Message-ID', [
          block(S.mail_peek, { msgid: { match: /^message_id:/ } }),
        ], { style: 'flex: 1;', max: 19 })}</div>`),
    },
    {
      id: '14-quick-search',
      alt: 'Illustrated Raycast search using a real remote Match from desk. Return inspects an excerpt. Command-C copies the peer locator and Command-Shift-U copies verified URLs.',
      html: page(`
        <div class="col" style="flex: 1.2;">${win('Raycast · Search Everyindex · illustrated with a captured Match', `
          <div class="quick fit">
            <div class="question" data-spot="query">${esc(S.raycast.display.split('"')[1])}</div>
            <div class="answer" data-spot="result">
              <div><b>Calendar · ${esc(hit.source_name)}</b><span>${esc(hit.peer)}</span></div>
              <p>${esc(meeting)}</p>
            </div>
            <div class="keys"><span><kbd>↵</kbd> Inspect</span><span><kbd>⌘C</kbd> Copy Locator</span><span><kbd>⌘⇧U</kbd> Copy URL</span></div>
          </div>`, { style: 'flex: 1;' })}</div>
        <div class="col" style="flex: 1;">${term('Search by topic, recency or date', [
          block(S.mail_search, { topic: { cmd: true } }), block(S.recent_search),
          block(S.memo_search, { date: { cmd: true } }),
        ], { style: 'flex: 1;', max: 20 })}</div>`, `
          .quick { flex: 1; display: grid; align-content: center; gap: 36px; padding: 40px; font-size: 30px; }
          .question { font-size: 1.2em; font-weight: 600; letter-spacing: -.035em; padding: 18px; }
          .answer { padding: 24px; line-height: 1.32; overflow-wrap: anywhere; }
          .answer div, .keys { display: flex; align-items: center; justify-content: space-between; font-size: .8em; }
          .answer div { color: var(--accent); margin-bottom: 20px; }
          .answer span, kbd { border-radius: 8px; padding: 6px 12px; background: var(--tint); color: var(--accent); }
          .keys { color: var(--body); }
        `),
    },
    {
      id: '15-peer-service',
      alt: 'The launchd preview shows how the service would start at login and stay running. A chronological Mail query returns the desk peer’s Match.',
      html: page(`
        <div class="col" style="flex: 1.3;">${term('macOS · launchd preview · excerpt', [
          block({ ...S.service, out: S.service.out.split('<key>EnvironmentVariables')[0].trimEnd() },
            { token: { match: /token-file|peer\.token/ }, active: { match: /RunAtLoad|KeepAlive|<true\/>/ } }),
        ], { style: 'flex: 1;', max: 19 })}</div>
        <div class="col" style="flex: 1;">${term('Laptop · authenticated loopback peer', [
          block(S.peer_add, {}, { took: false }),
          block(S.peer_status, { up: { match: /^desk/ } }),
          block(S.peer_recent, { mail: { match: /peer:\/\/desk/ } }),
        ], { style: 'flex: 1;', max: 20 })}</div>`, '.term-body { tab-size: 9; }'),
    },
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
      alt: `eidx doctor reports the unified rerank_model cache status. In the full demo, eidx status shows ${f.sources} Sources with per-Source Items, Segments, Interpretations, Embeddings, Decisions, and last sync, all read-only.`,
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
    {
      id: '09-mac-apps',
      alt: 'Five read-only Mac Connectors and their --kind aliases. The desk Catalog lists one synthetic Source per app. Sync indexes one Item in each with zero errors.',
      html: page(`
        <div class="col" style="flex: 1;">${win('Mac apps · eidx source add --kind', `
          <div class="apps fit">
            ${[
              ['Apple Notes', 'apple-notes', 'notes'],
              ['Apple Voice Memos', 'apple-voice-memos', 'voicememos'],
              ['Browser', 'browser', 'ardia, safari, firefox, zen, chrome'],
              ['Apple Messages', 'apple-messages', 'messages, imessage'],
              ['Mail', 'apple-mail', 'mail, thunderbird, mbox, maildir'],
            ].map(([name, kind, aliases]) => `
              <div class="app"><strong>${name}</strong><code>--kind ${kind}</code><span>Also accepts <b>${aliases}</b></span></div>
            `).join('')}
          </div>`, { style: 'flex: 1;' })}</div>
        <div class="col" style="flex: 1.68;">${term('desk · synthetic app data', [
          block(S.app_list, { roots: { match: 'all' } }),
          block(S.app_sync, { sync: { match: /^Synced / } }),
          block(S.app_search, { message: { match: /red bridge/ } }),
        ], { style: 'flex: 1;', max: 19 })}</div>`, `
          .apps { display: grid; padding: 0 32px; flex: 1; grid-template-rows: repeat(5, 1fr); font-size: 20px; }
          .app { display: grid; align-content: center; gap: 10px; }
          .app + .app { border-top: 1px solid var(--edge); }
          .app strong { font-size: 1.32em; letter-spacing: -.03em; }
          .app code { font: 1em var(--mono); color: var(--accent); }
          .app span { color: var(--secondary); font-size: .85em; }
          .app b { font: .95em var(--mono); color: var(--body); }
        `),
    },
    {
      id: '10-tailnet',
      alt: 'Search returns two local recording Segments and a remote Apple Note. Peek shows the note about lighthouse tickets. With desk offline the local Match survives alongside a warning.',
      html: page(`
        <div class="col" style="flex: 1;">${term('Laptop · local recording + desk note · loopback demo', [
          block(S.peer_add, {}, { took: false }),
          block(S.peer_status, { status: { match: /^desk/ } }),
          block(S.peer_search, { remote: { match: /peer:\/\/desk\// } }),
        ], { style: 'flex: 1;', max: 19 })}</div>
        <div class="col" style="flex: 1;">${term('Peek · desk only', [
          block(S.peer_peek, { excerpt: { match: /^Ledger 7742/ } }, { took: false }),
        ], { style: 'flex: 1.32;' })}${term('Same search · desk offline', [
          block(S.peer_offline, { warning: { match: /^warning:/ } }),
        ], { style: 'flex: 1;' })}</div>`, '.term-body { tab-size: 9; }'),
    },
  ];
}
