#!/usr/bin/env node
// Everyindex visual guide builder.
//
//   node guide/build.mjs            # reuse guide/captures/session.json (or capture if missing)
//   node guide/build.mjs --capture  # re-run every eidx command against a temp Catalog first
//
// Outputs: guide/annotated/*.png, guide/index.html, guide/GUIDE.md,
//          guide/everyindex-guide.pdf
// Requires: Node 22+ (global WebSocket), Ardia, jq. Capture also needs
//           target/release/eidx, sqlite3, uv, whisper-cli, Ollama with the Clef model, and a
//           Whisper GGML model under ~/.cache/eidx-guide/whisper/ (see src/capture.mjs).
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { runCapture } from './src/capture.mjs';
import { launchArdia } from './src/chrome.mjs';
import { guideSpec, videoSpec } from './src/content.mjs';
import { buildHtml, buildMarkdown, buildPdfHtml, PDF_QA_SCRIPT } from './src/pages.mjs';
import { FIT_SCRIPT, PLATE_H, PLATE_W, plateSpecs, SPOT_SCRIPT } from './src/plates.mjs';

const GUIDE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(GUIDE, '..');
const CAPTURES = path.join(GUIDE, 'captures');
const ANNOTATED = path.join(GUIDE, 'annotated');
const PDF_NAME = 'everyindex-guide.pdf';
const PDF_OUT = path.join(GUIDE, PDF_NAME);
// Pre-rebrand output; removed so only one PDF ships.
const OLD_PDF = path.join(GUIDE, 'organize-everything-guide.pdf');
const args = new Set(process.argv.slice(2));

const log = (m) => process.stdout.write(`${m}\n`);

// Forbidden in any authored or rendered text.
const RH = os.homedir();
function assertClean(label, text) {
  const checks = [
    [/—/, 'em-dash'],
    [new RegExp(RH.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), 'real home path'],
    [/\/Users\//, '/Users/ path'],
    [/\/tmp\/(?:eidx|oe)-guide-|\/private\/tmp|\/var\/folders\//, 'temp path'],
    [/\.local\/share\/(?!everyindex\/)/, 'real data dir outside the temp Catalog'],
    [/\bfinite\b/i, 'Finite branding'],
    [/organize[- ]?everything/i, 'old Organize Everything brand'],
    [/(^|[\s`"'(>$])oe\s+(?:--|source|sync|search|peek|triage|watch|launchd|mcp|plan|undo)\b/m, 'old oe command'],
    [/\boe-eval\b|\/oe\b/, 'old oe binary'],
    [/\bundo\b/i, 'undo (Everyindex is read-only)'],
    [/policy\.toml|plan (?:propose|execute|journal)|approval policy|action plan/i, 'Action plan or Approval policy'],
  ];
  for (const [re, what] of checks) {
    const m = text.match(re);
    if (m) throw new Error(`Copy QA failed (${label}): contains ${what} near "${text.slice(Math.max(0, m.index - 40), m.index + 40)}"`);
  }
}

// Generated text files must pass `git diff --check`.
function assertNoTrailingWhitespace(label, text) {
  const bad = text.split('\n').map((l, i) => [i + 1, l]).filter(([, l]) => /[ \t]$/.test(l));
  if (bad.length) throw new Error(`Whitespace QA failed (${label}): trailing whitespace on line(s) ${bad.slice(0, 5).map(([n]) => n).join(', ')}`);
}

// The printed PDF must carry no URI annotation that points at this machine
// (file://, /var/folders, /Users, /tmp). Internal #page links are fine.
function assertPdfLinksClean(pdf) {
  let uris = [];
  const r = spawnSync('pdfinfo', ['-url', pdf], { encoding: 'utf8' });
  if (r.status === 0) {
    uris = r.stdout.split('\n').slice(1).map((l) => l.trim().split(/\s+/).slice(2).join(' ')).filter(Boolean);
  } else {
    // No poppler: scan the raw PDF for /URI actions instead.
    const raw = fs.readFileSync(pdf, 'latin1');
    uris = [...raw.matchAll(/\/URI\s*\(([^)]*)\)/g)].map((m) => m[1]);
  }
  const bad = uris.filter((u) => /^file:|\/var\/folders\/|\/Users\/|\/private\/|\/tmp\//i.test(u) || u.includes(RH));
  if (bad.length) throw new Error(`PDF link QA failed: host-specific URI annotation(s): ${bad.join(', ')}`);
  return { uris: uris.length, via: r.status === 0 ? 'pdfinfo -url' : 'raw /URI scan' };
}

async function main() {
  fs.mkdirSync(CAPTURES, { recursive: true });
  fs.mkdirSync(ANNOTATED, { recursive: true });
  // 1. Real captures.
  const sessionPath = path.join(CAPTURES, 'session.json');
  let session;
  if (args.has('--capture') || !fs.existsSync(sessionPath)) {
    log('[1/5] Capturing real eidx output against a temp HOME + Catalog over evals/corpus/ ...');
    session = await runCapture({ repo: REPO, outDir: CAPTURES });
  } else {
    log('[1/5] Reusing guide/captures/session.json (pass --capture to re-run eidx)');
    session = JSON.parse(fs.readFileSync(sessionPath, 'utf8'));
  }
  assertClean('captures/session.json', JSON.stringify(session));

  const video = videoSpec(REPO);
  const spec = guideSpec(session, video);
  const plates = plateSpecs(session, CAPTURES);
  const altById = Object.fromEntries(plates.map((p) => [p.id, p.alt]));
  let n = 0;
  spec.parts.forEach((part) => part.steps.forEach((st, idx) => { st.num = ++n; st.idx = idx; st.alt = altById[st.plate]; }));

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'eidx-guide-build-'));
  const browser = await launchArdia();
  try {
    // Keep the tab alive between navigations. Closing the last Ardia tab ends the session.
    const page = await browser.newPage();
    // 2. Plates.
    log('[2/5] Rendering 2x spotlight plates ...');
    const spots = {};
    for (const p of plates) {
      await page.setViewport(PLATE_W, PLATE_H, 2);
      const file = path.join(tmp, `${p.id}.html`);
      fs.writeFileSync(file, p.html);
      await page.goto(file);
      const fit = await page.eval(FIT_SCRIPT);
      const over = fit.filter((f) => f.overflow);
      if (over.length) throw new Error(`Plate ${p.id} clips text: ${JSON.stringify(over)}`);
      const text = await page.eval('document.body.innerText');
      assertClean(`plate ${p.id}`, text);
      const rects = await page.eval(SPOT_SCRIPT);
      if (!rects.length) throw new Error(`Plate ${p.id} has no spotlight targets`);
      for (const r of rects) {
        if (r.x < 0 || r.y < 0 || r.x + r.w > PLATE_W || r.y + r.h > PLATE_H) throw new Error(`Plate ${p.id} ring ${r.id} leaves the canvas`);
      }
      if (page.errors.length) throw new Error(`Plate ${p.id} JS errors: ${page.errors.join('; ')}`);
      await page.screenshot(path.join(ANNOTATED, `${p.id}.png`), PLATE_W, PLATE_H);
      spots[p.id] = { fonts: fit.map((f) => f.font), rings: rects.map((r) => ({ id: r.id, x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.w), h: Math.round(r.h) })) };
      log(`  ${p.id}.png  rings=${rects.length}  fonts=${fit.map((f) => f.font).join('/')}`);
    }
    fs.writeFileSync(path.join(ANNOTATED, 'spots.json'), JSON.stringify(spots, null, 2) + '\n');
    // Drop plates from earlier guide versions so only the current plates ship.
    for (const f of fs.readdirSync(ANNOTATED)) {
      if (f.endsWith('.png') && !spots[f.slice(0, -4)]) { fs.rmSync(path.join(ANNOTATED, f)); log(`  removed stale plate ${f}`); }
    }

    // 3. Markdown + HTML.
    log('[3/5] Writing GUIDE.md and index.html ...');
    const md = buildMarkdown(spec);
    assertClean('GUIDE.md', md);
    assertNoTrailingWhitespace('GUIDE.md', md);
    fs.writeFileSync(path.join(GUIDE, 'GUIDE.md'), md);
    const html = buildHtml(spec);
    assertClean('index.html', html);
    assertNoTrailingWhitespace('index.html', html);
    fs.writeFileSync(path.join(GUIDE, 'index.html'), html);
    log('  GUIDE.md + index.html: copy-clean, 0 trailing-whitespace lines');

    // 4. PDF.
    log('[4/5] Printing 16:9 PDF ...');
    const { html: pdfHtml, total } = buildPdfHtml(spec, { guideDir: GUIDE });
    assertClean('PDF', pdfHtml.replace(/data:[^"')]+/g, ''));
    const pdfFile = path.join(tmp, 'pdf.html');
    fs.writeFileSync(pdfFile, pdfHtml);
    await page.setViewport(1280, 720, 1);
    await page.goto(pdfFile);
    const qa = await page.eval(PDF_QA_SCRIPT);
    if (qa.broken.length) throw new Error(`PDF broken images: ${qa.broken.join(', ')}`);
    if (qa.issues.length) throw new Error(`PDF layout issues: ${JSON.stringify(qa.issues)}`);
    if (qa.pages !== total) throw new Error(`PDF page count ${qa.pages} != ${total}`);
    if (page.errors.length) throw new Error(`PDF JS errors: ${page.errors.join('; ')}`);
    await page.pdf(PDF_OUT);
    if (fs.existsSync(OLD_PDF)) { fs.rmSync(OLD_PDF); log('  removed the stale pre-rebrand PDF'); }
    const links = assertPdfLinksClean(PDF_OUT);
    const pdfText = spawnSync('pdftotext', ['-layout', PDF_OUT, '-'], { encoding: 'utf8' });
    if (pdfText.status === 0) assertClean('PDF text layer', pdfText.stdout);
    log(`  ${PDF_NAME}  ${total} pages, ${qa.imgs} images, 0 layout issues${pdfText.status === 0 ? ', text layer copy-clean' : ''}`);
    log(`  link QA (${links.via}): ${links.uris} URI annotation(s), 0 file:// or host paths`);

    // 5. Interactive HTML QA at desktop and phone widths.
    log('[5/5] QA on index.html ...');
    for (const [w, h] of [[1440, 900], [390, 844]]) {
      await page.setViewport(w, h, 1);
      await page.goto(path.join(GUIDE, 'index.html'));
      const r = await page.eval(`(async () => {
        const imgs = [...document.images].filter((i) => i.getAttribute('src'));
        imgs.forEach((i) => { i.loading = 'eager'; });
        await Promise.all(imgs.map((i) => i.complete && i.naturalWidth ? 1 : new Promise((res) => { i.onload = i.onerror = res; if (i.complete) res(); })));
        const broken = imgs.filter((i) => !i.naturalWidth).map((i) => i.getAttribute('src'));
        const overflowX = document.documentElement.scrollWidth > window.innerWidth + 1;
        const clipped = [...document.querySelectorAll('.cli pre, .card-copy, .nav, .closing-cmd')]
          .filter((el) => el.scrollWidth > el.clientWidth + 1).map((el) => el.className || el.tagName);
        document.querySelector('.zoom').click();
        const lbOpen = document.getElementById('lb').open;
        const lbImgOk = await new Promise((res) => { const i = document.getElementById('lb-img'); if (i.complete && i.naturalWidth) res(true); else { i.onload = () => res(true); i.onerror = () => res(false); } });
        document.querySelector('.lb-close').click();
        const wide = [...document.querySelectorAll('body *')].filter((el) => {
          const b = el.getBoundingClientRect();
          return b.width > 0 && b.right > window.innerWidth + 1 && !el.closest('.ref-scroll, .cli pre, .nav');
        }).map((el) => el.className || el.tagName).slice(0, 5);
        return { images: imgs.length, broken, overflowX, wide, clipped, lbOpen, lbImgOk, chapters: document.querySelectorAll('.ch').length, copies: document.querySelectorAll('.copy').length };
      })()`);
      if (r.broken.length || r.overflowX || r.wide.length || r.clipped.length || !r.lbOpen || !r.lbImgOk || page.errors.length) {
        throw new Error(`index.html QA failed at ${w}x${h}: ${JSON.stringify({ ...r, errors: page.errors })}`);
      }
      log(`  ${w}x${h}: ${r.images} images, 0 broken, no horizontal overflow, lightbox ok, ${r.chapters} chapter buttons, ${r.copies} copy buttons`);
      // Present-MP4 check (when MP4 exists locally): video stays visible and reaches metadata; fallback stays hidden.
      if (r.chapters && video.exists) {
        const ok = await page.eval(`(async () => {
          const vid = document.getElementById('guide-video');
          const missing = document.getElementById('video-missing');
          await new Promise((res) => { const t = setTimeout(res, 4000); const tick = () => { if (vid.readyState >= 1 || !missing.hidden) { clearTimeout(t); res(); } else setTimeout(tick, 50); }; tick(); });
          const vidDisplay = getComputedStyle(vid).display;
          const vidHeight = vid.getBoundingClientRect().height;
          const missingDisplay = getComputedStyle(missing).display;
          const missingHeight = missing.getBoundingClientRect().height;
          return { readyState: vid.readyState, vidVisible: !vid.hidden && vidDisplay !== 'none' && vidHeight > 0, missingHidden: missing.hidden && missingDisplay === 'none' && missingHeight === 0, vidDisplay, vidHeight, missingDisplay, missingHeight };
        })()`);
        if (ok.readyState < 1 || !ok.vidVisible || !ok.missingHidden || page.errors.length) {
          throw new Error(`index.html present-MP4 QA failed at ${w}x${h}: ${JSON.stringify({ ...ok, errors: page.errors })}`);
        }
        await page.eval(`(async () => {
          const vid = document.getElementById('guide-video');
          vid.muted = true;
          for (const chapter of document.querySelectorAll('.ch[data-seek]')) {
            const seeked = new Promise((resolve, reject) => {
              const timer = setTimeout(() => reject(new Error('Seek timed out at ' + chapter.dataset.seek)), 4000);
              vid.addEventListener('seeked', () => { clearTimeout(timer); resolve(); }, { once: true });
            });
            chapter.click();
            vid.pause();
            await seeked;
            if (Math.round(vid.currentTime * 1000) !== Math.round(Number(chapter.dataset.seek) * 1000)
              || document.querySelector('.ch[aria-current="time"]') !== chapter) {
              throw new Error('Incorrect video chapter at ' + chapter.dataset.seek);
            }
          }
        })()`);
        log(`  ${w}x${h}: all ${r.chapters} chapter seeks and highlights verified`);
        log(`  ${w}x${h}: present-MP4 player visible (readyState=${ok.readyState}, height=${Math.round(ok.vidHeight)}px), fallback hidden`);
      }
      // Fresh-checkout fallback: the MP4 is gitignored, so force a missing source and
      // confirm the tracked poster and render banner replace the player.
      if (r.chapters) {
        const fb = await page.eval(`(async () => {
          const vid = document.getElementById('guide-video');
          const missing = document.getElementById('video-missing');
          vid.src = 'missing-walkthrough-' + Date.now() + '.mp4';
          await new Promise((res) => { const t = setTimeout(res, 4000); const tick = () => { if (!missing.hidden) { clearTimeout(t); res(); } else setTimeout(tick, 50); }; tick(); });
          const img = missing.querySelector('img');
          if (img) await new Promise((res) => { if (img.complete) res(); else { img.onload = img.onerror = res; } });
          const overflowX = document.documentElement.scrollWidth > window.innerWidth + 1;
          const vidDisplay = getComputedStyle(vid).display;
          const vidHeight = vid.getBoundingClientRect().height;
          const missingHeight = missing.getBoundingClientRect().height;
          return { shown: !missing.hidden, vidHidden: vid.hidden && vidDisplay === 'none' && vidHeight === 0, vidDisplay, vidHeight, missingHeight, posterOk: !img || img.naturalWidth > 0, banner: missing.innerText.includes('kept out of git'), sheet: !!missing.querySelector('a[href*="contact-sheet"]'), chapters: document.querySelectorAll('.ch').length, overflowX };
        })()`);
        if (!fb.shown || !fb.vidHidden || fb.missingHeight <= 0 || !fb.posterOk || !fb.banner || (video.sheet && !fb.sheet) || fb.chapters !== r.chapters || fb.overflowX || page.errors.length) {
          throw new Error(`index.html missing-MP4 fallback QA failed at ${w}x${h}: ${JSON.stringify({ ...fb, errors: page.errors })}`);
        }
        log(`  ${w}x${h}: missing-MP4 fallback shows poster + render banner${video.sheet ? ' + contact sheet' : ''}, ${fb.chapters} chapters kept`);
      }
    }
    log(`  video: mp4 ${video.exists ? 'present' : 'NOT present at build time'}, poster ${video.poster || 'missing'}, ${video.chapters.length} chapters from ${video.chapterSource || 'nowhere'}`);
  } finally {
    await browser.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  log('Done.');
}

main().catch((e) => {
  console.error(e.stack || e.message);
  process.exit(1);
});
