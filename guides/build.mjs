#!/usr/bin/env node
// EveryIndex modular 7-guide portal builder & automated QA runner.
//
//   CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/build.mjs
//   CHROME_BIN="$HOME/.local/bin/ardia-automation" node guides/build.mjs --capture
//
// Outputs:
//   guides/annotated/*.png       (20 crisp 2x annotated real-capture plates)
//   guides/index.html            (searchable 7-guide portal + hero product walkthrough video)
//   guides/README.md             (portal Markdown companion)
//   guides/<slug>/index.html     (7 focused task-oriented guides)
//   guides/<slug>/GUIDE.md       (7 Markdown companions)
//   guides/everyindex-guides.pdf (16:9 widescreen PDF, gitignored)
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { runCapture } from './src/capture.mjs';
import { launchArdia } from './src/chrome.mjs';
import { buildGuidesData, videoSpec } from './src/guides-data.mjs';
import { FIT_SCRIPT, PLATE_H, PLATE_W, plateSpecs, SPOT_SCRIPT } from './src/plates.mjs';
import {
  buildGuideHtml,
  buildGuideMarkdown,
  buildPdfHtml,
  buildPortalHtml,
  buildPortalMarkdown,
  PDF_QA_SCRIPT,
} from './src/portal.mjs';

const GUIDES_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(GUIDES_DIR, '..');
const CAPTURES = path.join(GUIDES_DIR, 'captures');
const ANNOTATED = path.join(GUIDES_DIR, 'annotated');
const VIDEO_ASSETS = path.join(GUIDES_DIR, 'video/assets');
const PDF_OUT = path.join(GUIDES_DIR, 'everyindex-guides.pdf');
const args = new Set(process.argv.slice(2));
const qaShotsArg = process.argv.find((a) => a.startsWith('--qa-shots='));
const QA_SHOTS_DIR = qaShotsArg ? path.resolve(qaShotsArg.slice('--qa-shots='.length)) : null;

const log = (m) => process.stdout.write(`${m}\n`);
const RH = os.homedir();

function assertClean(label, text) {
  const checks = [
    [/—/, 'em-dash'],
    [new RegExp(RH.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')), 'real home path'],
    [/\/Users\//, '/Users/ path'],
    [/\/tmp\/(?:eidx|oe)-guide-|\/private\/tmp|\/var\/folders\//, 'temp path'],
    [/\bfinite\b/i, 'Finite branding'],
    [/organize[- ]?everything/i, 'legacy Organize Everything brand'],
    [/(^|[\s`"'(>$])oe\s+(?:--|source|sync|search|peek|triage|watch|launchd|mcp|plan|undo)\b/m, 'legacy oe command'],
    [/\boe-eval\b|\/oe\b/, 'legacy oe binary'],
    [/\bundo\b/i, 'undo (Everyindex is read-only)'],
    [/policy\.toml|plan (?:propose|execute|journal)|approval policy|action plan/i, 'retired Action plan / Approval policy'],
  ];
  for (const [re, what] of checks) {
    const m = text.match(re);
    if (m) {
      throw new Error(
        `Copy QA failed (${label}): contains ${what} near "${text.slice(Math.max(0, m.index - 40), m.index + 40)}"`,
      );
    }
  }
}

function assertNoTrailingWhitespace(label, text) {
  const bad = text
    .split('\n')
    .map((l, i) => [i + 1, l])
    .filter(([, l]) => /[ \t]$/.test(l));
  if (bad.length) {
    throw new Error(`Whitespace QA failed (${label}): trailing whitespace on line(s) ${bad.slice(0, 5).map(([n]) => n).join(', ')}`);
  }
}

function assertPdfLinksClean(pdf) {
  let uris = [];
  const r = spawnSync('pdfinfo', ['-url', pdf], { encoding: 'utf8' });
  if (r.status === 0) {
    uris = r.stdout
      .split('\n')
      .slice(1)
      .map((l) => l.trim().split(/\s+/).slice(2).join(' '))
      .filter(Boolean);
  } else {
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
  if (QA_SHOTS_DIR) fs.mkdirSync(QA_SHOTS_DIR, { recursive: true });

  const sessionPath = path.join(CAPTURES, 'session.json');
  let session;
  if (args.has('--capture') || !fs.existsSync(sessionPath)) {
    log('[1/6] Running real eidx capture against isolated synthetic fixtures ...');
    session = await runCapture({ repo: REPO, outDir: CAPTURES, videoAssetsDir: VIDEO_ASSETS });
  } else {
    log('[1/6] Reusing guides/captures/session.json (pass --capture to re-run eidx)');
    session = JSON.parse(fs.readFileSync(sessionPath, 'utf8'));
  }
  assertClean('guides/captures/session.json', JSON.stringify(session));

  const video = videoSpec(GUIDES_DIR);
  const data = buildGuidesData(session, video);
  const plates = plateSpecs(session, CAPTURES);
  const altById = Object.fromEntries(plates.map((p) => [p.id, p.alt]));

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'eidx-guides-build-'));
  const browser = await launchArdia();
  log(`  Ardia browser: ${browser.executable}`);
  try {
    const page = await browser.newPage();

    // 2. Render 2x annotated plates.
    log(`[2/6] Rendering ${plates.length} 2x annotated plates ...`);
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
        if (r.x < 0 || r.y < 0 || r.x + r.w > PLATE_W || r.y + r.h > PLATE_H) {
          throw new Error(`Plate ${p.id} ring ${r.id} leaves canvas: ${JSON.stringify(r)}`);
        }
      }
      if (page.errors.length) throw new Error(`Plate ${p.id} JS errors: ${page.errors.join('; ')}`);
      await page.screenshot(path.join(ANNOTATED, `${p.id}.png`), PLATE_W, PLATE_H);
      spots[p.id] = {
        fonts: fit.map((f) => f.font),
        rings: rects.map((r) => ({ id: r.id, x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.w), h: Math.round(r.h) })),
      };
      log(`  ${p.id}.png  rings=${rects.length}  fonts=${fit.map((f) => f.font).join('/')}`);
    }
    fs.writeFileSync(path.join(ANNOTATED, 'spots.json'), JSON.stringify(spots, null, 2) + '\n');
    for (const f of fs.readdirSync(ANNOTATED)) {
      if (f.endsWith('.png') && !spots[f.slice(0, -4)]) {
        fs.rmSync(path.join(ANNOTATED, f));
      }
    }

    // 3. Generate portal + 7 modular guides (HTML + Markdown).
    log('[3/6] Writing guides/index.html, guides/README.md, and 7 modular guides ...');
    const portalHtml = buildPortalHtml(data);
    const portalMd = buildPortalMarkdown(data);
    assertClean('guides/index.html', portalHtml.replace(/data:[^"')]+/g, ''));
    assertNoTrailingWhitespace('guides/index.html', portalHtml);
    assertClean('guides/README.md', portalMd);
    assertNoTrailingWhitespace('guides/README.md', portalMd);
    fs.writeFileSync(path.join(GUIDES_DIR, 'index.html'), portalHtml);
    fs.writeFileSync(path.join(GUIDES_DIR, 'README.md'), portalMd);

    for (let i = 0; i < data.guides.length; i++) {
      const g = data.guides[i];
      const gDir = path.join(GUIDES_DIR, g.slug);
      fs.mkdirSync(gDir, { recursive: true });
      const gHtml = buildGuideHtml(data, g, i, altById);
      const gMd = buildGuideMarkdown(data, g, altById);
      assertClean(`guides/${g.slug}/index.html`, gHtml.replace(/data:[^"')]+/g, ''));
      assertNoTrailingWhitespace(`guides/${g.slug}/index.html`, gHtml);
      assertClean(`guides/${g.slug}/GUIDE.md`, gMd);
      assertNoTrailingWhitespace(`guides/${g.slug}/GUIDE.md`, gMd);
      fs.writeFileSync(path.join(gDir, 'index.html'), gHtml);
      fs.writeFileSync(path.join(gDir, 'GUIDE.md'), gMd);
      log(`  guides/${g.slug}/{index.html,GUIDE.md} (${g.steps.length} plate${g.steps.length === 1 ? '' : 's'})`);
    }

    // 4. Print 16:9 widescreen PDF + geometric anti-overlap QA.
    log('[4/6] Printing 16:9 widescreen PDF + geometric anti-overlap QA ...');
    const { html: pdfHtml, total } = buildPdfHtml(data, { guidesDir: GUIDES_DIR, altById });
    assertClean('PDF HTML', pdfHtml.replace(/data:[^"')]+/g, ''));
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
    const links = assertPdfLinksClean(PDF_OUT);
    const pdfText = spawnSync('pdftotext', ['-layout', PDF_OUT, '-'], { encoding: 'utf8' });
    if (pdfText.status === 0) assertClean('PDF text layer', pdfText.stdout);
    log(`  everyindex-guides.pdf: ${total} pages, ${qa.imgs} images, 0 layout issues, ${links.uris} URIs clean (${links.via})`);

    for (const chapter of video.chapters) {
      if (!chapter.href) continue;
      const [file, anchor] = chapter.href.split('#');
      if (!fs.readFileSync(path.join(GUIDES_DIR, file), 'utf8').includes('id="' + anchor + '"')) {
        throw new Error('Missing chapter destination: ' + chapter.href);
      }
    }

    // 5. Ardia desktop (1440x900) + mobile (390x844) QA on portal.
    log('[5/6] Ardia QA on guides/index.html (1440x900 & 390x844) ...');
    for (const [w, h, mobile] of [[1440, 900, false], [390, 844, true]]) {
      await page.setViewport(w, h, 1, mobile);
      await page.goto(path.join(GUIDES_DIR, 'index.html'));
      const r = await page.eval(`(async () => {
        await document.fonts.ready;
        const imgs = [...document.images].filter((i) => i.getAttribute('src') && !i.closest('[hidden]'));
        const broken = imgs.filter((i) => !i.naturalWidth).map((i) => i.getAttribute('src'));
        const overflowX = document.documentElement.scrollWidth > window.innerWidth + 1;
        const input = document.getElementById('guide-search');
        input.value = 'executor';
        input.dispatchEvent(new Event('input'));
        const matchedExec = [...document.querySelectorAll('.guide-card')].filter((c) => !c.hidden).length;
        input.value = '';
        input.dispatchEvent(new Event('input'));
        const allCount = [...document.querySelectorAll('.guide-card')].filter((c) => !c.hidden).length;
        return {
          images: imgs.length,
          broken,
          overflowX,
          scrollWidth: document.documentElement.scrollWidth,
          innerWidth: window.innerWidth,
          matchedExec,
          allCount,
          chapters: document.querySelectorAll('.ch[data-seek]').length,
        };
      })()`);
      if (r.broken.length || r.overflowX || r.matchedExec < 1 || r.allCount !== 7 || page.errors.length) {
        throw new Error(`Portal QA failed at ${w}x${h}: ${JSON.stringify({ ...r, errors: page.errors })}`);
      }
      if (QA_SHOTS_DIR) {
        await page.screenshot(path.join(QA_SHOTS_DIR, `portal-${w}x${h}.png`), w, h);
      }
      if (video.exists && r.chapters) {
        const ok = await page.eval(`(async () => {
          const vid = document.getElementById('guide-video');
          const missing = document.getElementById('video-missing');
          await new Promise((res) => {
            const t = setTimeout(res, 4000);
            const tick = () => { if (vid.readyState >= 1 || !missing.hidden) { clearTimeout(t); res(); } else setTimeout(tick, 50); };
            tick();
          });
          vid.muted = true;
          for (const ch of document.querySelectorAll('.ch[data-seek]')) {
            const seeked = new Promise((resolve, reject) => {
              const timer = setTimeout(() => reject(new Error('Seek timeout at ' + ch.dataset.seek)), 4000);
              vid.addEventListener('seeked', () => { clearTimeout(timer); resolve(); }, { once: true });
            });
            ch.click();
            vid.pause();
            await seeked;
          }
          return { readyState: vid.readyState, vidVisible: !vid.hidden && vid.getBoundingClientRect().height > 0, missingHidden: missing.hidden };
        })()`);
        if (ok.readyState < 1 || !ok.vidVisible || !ok.missingHidden) {
          throw new Error(`Portal present-MP4 QA failed at ${w}x${h}: ${JSON.stringify(ok)}`);
        }
      }
      // Fresh-checkout missing-MP4 fallback check.
      if (r.chapters) {
        const fb = await page.eval(`(async () => {
          const vid = document.getElementById('guide-video');
          const missing = document.getElementById('video-missing');
          vid.src = 'missing-explainer-' + Date.now() + '.mp4';
          await new Promise((res) => {
            const t = setTimeout(res, 4000);
            const tick = () => { if (!missing.hidden) { clearTimeout(t); res(); } else setTimeout(tick, 50); };
            tick();
          });
          const img = missing.querySelector('img');
          if (img && !img.complete) await new Promise((res) => { img.onload = img.onerror = res; });
          const views = new Set();
          for (const ch of document.querySelectorAll('.ch[data-seek]')) {
            ch.click();
            if (ch.getAttribute('aria-current') !== 'time' ||
                document.getElementById('chapter-caption-text').textContent !== ch.dataset.takeaway) {
              throw new Error('Chapter selection did not update at ' + ch.dataset.seek);
            }
            if (document.getElementById('chapter-guide').getAttribute('href') !== ch.dataset.guide) {
              throw new Error('Guide link did not follow the chapter at ' + ch.dataset.seek);
            }
            if (img) views.add(getComputedStyle(img).transform);
          }
          return { views: views.size, shown: !missing.hidden, vidHidden: vid.hidden, posterOk: !img || img.naturalWidth > 0, overflowX: document.documentElement.scrollWidth > window.innerWidth + 1 };
        })()`);
        if ((video.sheet && fb.views !== r.chapters) || !fb.shown || !fb.vidHidden || !fb.posterOk || fb.overflowX || page.errors.length) {
          throw new Error(`Portal fallback QA failed at ${w}x${h}: ${JSON.stringify({ ...fb, errors: page.errors })}`);
        }
      }
      log(`  portal ${w}x${h}: OK (${r.allCount} guides, search filter=${r.matchedExec}, ${r.chapters} video chapters, scrollWidth=${r.scrollWidth}<=${r.innerWidth}, 0 errors)`);
    }

    // 6. Ardia desktop (1440x900) + mobile (390x844) QA on all 7 guide pages.
    log('[6/6] Ardia QA across all 7 guide pages (1440x900 & 390x844) ...');
    for (const g of data.guides) {
      const target = path.join(GUIDES_DIR, g.slug, 'index.html');
      for (const [w, h, mobile] of [[1440, 900, false], [390, 844, true]]) {
        await page.setViewport(w, h, 1, mobile);
        await page.goto(target);
        const r = await page.eval(`(async () => {
          await document.fonts.ready;
          const imgs = [...document.images].filter((i) => i.getAttribute('src'));
          const broken = imgs.filter((i) => !i.naturalWidth).map((i) => i.getAttribute('src'));
          const overflowX = document.documentElement.scrollWidth > window.innerWidth + 1;
          document.querySelector('.zoom').click();
          const lbOpen = document.getElementById('lb').open;
          const lbImg = document.getElementById('lb-img');
          const lbOk = await new Promise((res) => { if (lbImg.complete && lbImg.naturalWidth) res(true); else { lbImg.onload = () => res(true); lbImg.onerror = () => res(false); } });
          document.querySelector('.lb-close').click();
          return { images: imgs.length, broken, overflowX, scrollWidth: document.documentElement.scrollWidth, innerWidth: window.innerWidth, lbOpen, lbOk };
        })()`);
        if (r.broken.length || r.overflowX || !r.lbOpen || !r.lbOk || page.errors.length) {
          throw new Error(`Guide ${g.slug} QA failed at ${w}x${h}: ${JSON.stringify({ ...r, errors: page.errors })}`);
        }
        if (QA_SHOTS_DIR && (g.slug === 'getting-started' || g.slug === 'connecting-apps-with-executor' || g.slug === 'tailnet-and-directory')) {
          await page.screenshot(path.join(QA_SHOTS_DIR, `${g.slug}-${w}x${h}.png`), w, h);
        }
      }
      log(`  ${g.slug}: 1440x900 + 390x844 OK (0 broken images, 0 overflow, lightbox ok, 0 errors)`);
    }
  } finally {
    await browser.close();
    fs.rmSync(tmp, { recursive: true, force: true });
  }
  log('All 7 guides, portal, PDF, and Ardia QA gates passed.');
}

main().catch((err) => {
  console.error(err.stack || err.message);
  process.exit(1);
});
