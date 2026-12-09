// Guide copy. Every number is read from the captured session so the
// plates, HTML, Markdown, and PDF stay in sync with real eidx output.
import fs from 'node:fs';
import path from 'node:path';

import { spawnSync } from 'node:child_process';

function mmss(t) {
  const s = Math.round(t);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

// Duration (and chapters, as a last resort) from the MP4's native metadata.
function probe(mp4) {
  const r = spawnSync('ffprobe', ['-v', 'error', '-show_chapters', '-show_entries', 'format=duration', '-of', 'json', mp4], { encoding: 'utf8' });
  if (r.status !== 0) return null;
  const j = JSON.parse(r.stdout);
  return {
    duration: Number(j.format?.duration || 0),
    chapters: (j.chapters || []).map((c) => ({ t: Number(c.start_time), label: mmss(Number(c.start_time)), name: c.tags?.title || '' })),
  };
}

export const VIDEO_FILE = 'everyindex-explainer.mp4';

export function videoSpec(repo) {
  const out = path.join(repo, 'marketing/out');
  const mp4 = path.join(out, VIDEO_FILE);
  const posterName = ['poster.png', 'preview-03-reveal.png'].find((p) => fs.existsSync(path.join(out, p)));
  const sheetName = fs.existsSync(path.join(out, 'video-contact-sheet.png')) ? 'video-contact-sheet.png' : null;
  const readJson = (f) => { try { return JSON.parse(fs.readFileSync(f, 'utf8')); } catch { return null; } };
  const timing = readJson(path.join(repo, 'marketing/timing.json'));
  const exists = fs.existsSync(mp4);
  const probed = exists ? probe(mp4) : null;
  // 1. marketing/out/chapters.json is tracked in git, so a fresh checkout without
  //    the gitignored MP4 still gets exact chapter times and titles.
  let chapters = [];
  let source = null;
  const manifest = readJson(path.join(out, 'chapters.json'));
  if (Array.isArray(manifest) && manifest.length) {
    chapters = manifest.map((c) => ({ t: Number(c.startSec), label: mmss(Number(c.startSec)), name: c.title }));
    source = 'chapters.json';
  } else if (probed?.chapters.length) {
    // 2. The MP4's own chapter metadata.
    chapters = probed.chapters;
    source = 'mp4';
  } else if (timing) {
    // 3. The scene timing the render is built from.
    const start = Object.fromEntries((timing.scenes || []).map((sc) => [sc.id, sc.start]));
    chapters = (timing.chapters || []).map((c) => ({ t: start[c.startId], label: mmss(start[c.startId]), name: c.title })).filter((c) => c.t != null);
    source = 'timing.json';
  }
  const mb = exists ? Math.round(fs.statSync(mp4).size / 1e6) : null;
  return {
    exists,
    chapterSource: source,
    file: `marketing/out/${VIDEO_FILE}`,
    src: `../marketing/out/${VIDEO_FILE}`,
    sizeNote: mb ? `about ${mb} MB` : null,
    poster: posterName ? `../marketing/out/${posterName}` : null,
    posterAbs: posterName ? path.join(out, posterName) : null,
    sheet: sheetName ? `../marketing/out/${sheetName}` : null,
    renderCmd: 'bun marketing/render.ts',
    duration: probed?.duration || timing?.duration || 0,
    chapters,
  };
}

export function guideSpec(session, video) {
  const f = session.facts;
  const S = session.steps;
  const s1 = (f.sync1Ms / 1000).toFixed(1);
  const mb = (f.catalogBytes / 1e6).toFixed(1);
  const tax = session.board.find((r) => /^Tax Summary/.test(r.name));
  const ocrChars = S.peek_keyframe.out.match(/total_chars=(\d+)/)?.[1];
  const kfKb = (session.keyframe.byte_len / 1024).toFixed(0);
  const choiceP = session.choice.probabilities[session.choice.outcome].toFixed(2);
  const lookAlike = S.search_image.out.match(/^\[(\d\.\d+)\] \([a-z]+:visual\) \S*?([^/\s]+\.png)/m);
  const filesLine = f.filesCopied === 0 && f.filesModified === 0 && f.sourcesUnchanged
    ? `0 copied, 0 modified. One Catalog file of ${mb} MB.`
    : `${f.filesCopied} copied, ${f.filesModified} modified. Sources unchanged: ${f.sourcesUnchanged ? 'yes' : 'no'}.`;
  const tools = session.mcp.tools.map((t) => t.name);

  return {
    title: 'Everyindex, Visually',
    shortTitle: 'Visual Guide',
    subtitle: 'Index every file, photo, screenshot, and recording in place. Find anything by words, visuals, speech, or Clef Decisions. Strictly read-only.',
    audience: 'For Mac users and the AI Agents they trust to read their files',
    capturedNote: `Every plate is real \`eidx\` output, captured on ${session.capturedOn} against the synthetic \`evals/corpus/\` in a throwaway Catalog.`,
    video,
    parts: [
      {
        nav: 'Connect',
        title: 'Connect & Index in Place',
        short: 'Sources, Interpreters, incremental sync',
        lead: 'Point `eidx` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside. Your files are never copied, moved, or modified.',
        steps: [
          {
            plate: '01-sources-and-sync',
            title: 'Register Sources, then sync',
            paragraphs: [
              '`eidx source add` registers a folder as a **Source**. Your files stay exactly where they are. The Catalog records where each **Item** lives and what it contains.',
              '`eidx sync` runs local **Interpreters** on new or changed Items. Run it again and every unchanged Item is skipped in milliseconds.',
            ],
            bullets: [
              { label: 'First pass', desc: `${f.itemsIndexed} Items across ${f.sources} Sources in ${s1} s` },
              { label: 'Idle pass', desc: `${f.idleSkipped} skipped, updated=${f.idleUpdated}, in ${f.sync2Ms} ms` },
              { label: 'Your files', desc: filesLine },
            ],
            note: { kicker: 'More Sources', text: 'iCloud Drive, Apple Photos (including local previews and video stills for iCloud-only items, with zero downloads), and rclone remotes work the same way with `--kind icloud-drive`, `--kind apple-photos`, or `--kind rclone`.' },
            cli: [S.add_screens.display, S.sync1.display].join('\n'),
          },
          {
            plate: '07-doctor-and-status',
            title: 'Check health, then read the totals',
            paragraphs: [
              '`eidx doctor` checks local tools, permissions, the helper lockfile, and Catalog health without creating a Catalog. A missing optional tool is a warning with a hint.',
              '`eidx status` prints Catalog totals, a per-Source table, and each Source root. It only reads.',
            ],
            bullets: [
              { label: 'Doctor', desc: `${f.doctorWarnings} optional warnings here (rclone and an Apple Photos library), every required tool OK` },
              { label: 'Status', desc: `${f.sources} Sources, ${f.itemsIndexed} active Items, 0 stale` },
            ],
            note: { kicker: 'Per Source', text: 'ITEMS, STALE, INDEXED, SEGMENTS, INTERPRETATIONS, EMBEDDINGS, DECISIONS, and LAST SYNC.' },
            cli: [S.doctor.display, S.status.display].join('\n'),
          },
        ],
        table: {
          title: 'Interpreters at a glance',
          headers: ['Interpreter', 'Reads', 'Gives your Agent'],
          rows: [
            ['**Apple Vision OCR**', 'Screenshots, photos, video keyframes', 'Exact words inside images'],
            ['**pdftotext**', 'PDFs', 'Page text'],
            ['**Semantic text** (`qwen3-embedding:0.6b`)', 'Stored text, OCR, PDFs, transcripts', 'Meaning-based text search, on by default via Ollama'],
            ['**Clipstral MLX**', 'Images and 15 s video Segments', 'Visual meaning, so a scene query finds a picture with no words'],
            ['**Whisper** (`whisper-cli`)', 'Speech in audio and video', 'Timestamped transcripts'],
            ['**Media facts** (`ffprobe` / Photos DB)', 'Images, video, audio', 'Dimensions, duration, sound, and format filters'],
            ['**Clef** via Ollama', 'Items you choose to triage', 'Calibrated Decisions (Part 2)'],
          ],
          foot: 'Every Interpreter runs on this Mac. Indexing never uploads, copies, or modifies an Item.',
        },
      },
      {
        nav: 'Search',
        title: 'Hybrid Search, Bounded Peek & Clef Triage',
        short: 'Two-stage eyes and calibrated Decisions',
        lead: 'Your Agent looks in two steps. **Search** returns small **Matches**. **Peek** opens one Match with a bounded view. **Triage** adds calibrated Decisions you can filter by.',
        steps: [
          {
            plate: '02-hybrid-search',
            title: 'Search words, visuals, and speech at once',
            paragraphs: [
              '`eidx search` fuses exact words, semantic meaning, and `--visual` Clipstral hits, reranks the top text Matches locally, and puts exact duplicate files last.',
              'Video hits return **Segments** (`#15000-30000`). Narrow or list Items with `--kind`, `--has-audio`, `--format`, and `--min-width`.',
            ],
            bullets: [
              { label: 'Visual', desc: 'Clipstral finds the lighthouse art with no matching words' },
              { label: 'Speech', desc: 'A Whisper transcript Match with its exact range' },
              lookAlike ? { label: 'Look-alike', desc: `\`--image\` ranks ${lookAlike[2]} closest at ${lookAlike[1]}` } : null,
            ].filter(Boolean),
            note: { kicker: 'Bounded by design', text: 'Snippets cap at 180 characters and `--limit` defaults to 10.' },
            cli: [S.search_text.display, S.search_image.display].join('\n'),
          },
          {
            plate: '03-bounded-peek',
            title: 'Peek at one Match, not the whole file',
            paragraphs: [
              'Pass any Match locator to `eidx peek` to see stored media facts (dimensions, duration, sound, format) and bounded text excerpts. Add `--keyframe` for one JPEG frame or `--transcript` for a transcript window.',
              'Every view is bounded. Excerpts cap at 1000 characters by default and page with `--offset`. Keyframes default to 512 px.',
            ],
            bullets: [
              { label: 'This Segment', desc: `${ocrChars} OCR characters and one ${kfKb} KB frame` },
              { label: 'Over MCP', desc: 'Keyframes arrive as native image blocks your Agent can see' },
            ],
            cli: S.peek_keyframe.display,
          },
          {
            plate: '04-clef-triage',
            title: 'Triage with calibrated Clef Decisions',
            paragraphs: [
              '`eidx triage` asks Clef a typed question: `noul` for yes or no, `choice` for one of your options, `score` for a number.',
              'Each **Decision** stores its outcome, probabilities, and confidence in the Catalog. `eidx search --decision` filters Matches by it. Decisions never change Items.',
              'The 0.80 bar is a synthetic demo threshold. The Clef eval suite grades at 0.85.',
            ],
            bullets: [
              { label: 'Clutter', desc: `${f.clutterSelected} of ${f.screensEvaluated} screenshots cleared the 0.80 demo bar` },
              tax ? { label: 'Keepers', desc: `The tax summary came back no at ${tax.confidence.toFixed(2)} confidence` } : null,
              { label: 'Choice', desc: `The hotel receipt landed in ${session.choice.outcome} at ${choiceP} probability` },
            ].filter(Boolean),
            note: session.clefModel === 'clef'
              ? { kicker: 'Model', text: 'Shown with the 27B `clef` model. The default is `clef-flash` 9B.' }
              : null,
            cli: [S.triage_select.display, S.search_decision.display].join('\n'),
          },
        ],
        table: {
          title: 'Search, Peek, and Triage at a glance',
          headers: ['Command', 'Returns'],
          rows: [
            ['`eidx search "words"`', 'Compact Matches fusing lexical + semantic text (exact duplicate copies pushed to the end)'],
            ['`eidx --visual search "a scene"`', 'Fuses visual Matches above the 0.18 similarity floor'],
            ['`eidx --visual search --image <file>`', 'Look-alike Images and video Segments'],
            ['`eidx search --kind video --has-audio`', 'Items filtered by kind, sound, format, or minimum dimensions (standalone or with a query)'],
            ['`eidx search --decision key=outcome`', 'Matches filtered by a stored Decision'],
            ['`eidx peek <locator> --keyframe`', 'One bounded JPEG frame'],
            ['`eidx peek <locator> --transcript`', 'One bounded transcript window'],
            ['`eidx triage --source screens --all --question is_clutter --kind noul --instructions "Is this throwaway clutter?" --expect yes --min-confidence 0.85`', 'Calibrated yes or no Decisions at the 0.85 eval bar (also `choice` and `score`)'],
          ],
          foot: 'Matches stay small on purpose. Your Agent peeks only at what it needs.',
        },
      },
      {
        nav: 'Always-on',
        title: 'Always-On Sync, Upkeep & Read-Only MCP',
        short: 'Event-driven watch, launchd, upkeep, and three read-only MCP tools',
        lead: 'Keep the Catalog fresh without thinking about it, then hand it to your Agent through MCP. Every tool reads. None can change a file.',
        steps: [
          {
            plate: '05-watch-and-launchd',
            title: 'Keep the Catalog fresh on its own',
            paragraphs: [
              '`eidx watch` listens for filesystem events (FSEvents) and syncs only the changed Source about 2 s later. A 300 s full pass covers Apple Photos and rclone.',
              'Here it runs in the background while a screenshot is copied in. `--max-runs` bounds the loop, `--debounce-ms` tunes the quiet period, and `--poll --interval-secs N` keeps the old timed loop.',
              '`eidx launchd install` writes a LaunchAgent that syncs on `WatchPaths` changes with a 300 s `StartInterval` fallback. `--no-load` only writes the plist. `launchd status` and `uninstall` manage it.',
            ],
            bullets: [
              { label: 'Listening', desc: `${f.sources} Source roots, an \`initial\` tick skips all ${f.idleSkipped} Items` },
              { label: 'New file', desc: `The \`events\` tick synced only \`screens\`: indexed=${f.watchIndexed}` },
              { label: 'LaunchAgent', desc: `\`com.everyindex.sync\` watches all ${f.sources} Source folders` },
            ],
            cli: [S.watch.display, S.launchd.display].join('\n'),
          },
          {
            plate: '08-maintenance',
            title: 'Remove a Source, compact the Catalog, add completions',
            paragraphs: [
              '`eidx source remove <NAME>` drops a Source and its Catalog entries. Your files are never touched. Here a throwaway `scratch` Source was added just for this step.',
              '`eidx compact` runs an FTS5 optimize, a VACUUM, and a WAL truncate, then reports the bytes it reclaimed. `eidx completions <shell>` prints a completion script for bash, elvish, fish, powershell, or zsh.',
            ],
            bullets: [
              { label: 'Removed', desc: `${f.removedItems} Items cleared from the Catalog, and the scratch file was still on disk afterward` },
              { label: 'Reclaimed', desc: `${f.compactReclaimed} (${f.catalogBefore} to ${f.catalogAfter})` },
              { label: 'Version', desc: `\`eidx --version\` prints \`${f.version}\`` },
            ],
            note: { kicker: 'Install completions', text: 'Pipe the script to a file on your shell path, for example `eidx completions zsh > ~/.zfunc/_eidx`.' },
            cli: [S.source_remove.display, S.compact.display, S.completions.display].join('\n'),
          },
          {
            plate: '06-mcp-and-privacy',
            title: 'Hand the Catalog to your Agent, read-only',
            paragraphs: [
              '`eidx mcp setup` prints the **Privacy boundary** warning and a ready MCP client config.',
              `\`eidx mcp serve\` speaks standard MCP over stdio and lists exactly ${tools.length} tools: ${tools.map((t) => `\`${t}\``).join(', ')}. None can move, rename, delete, or write a Source file. \`triage\` only stores Decisions in the Catalog.`,
            ],
            bullets: [
              { label: 'Read-only', desc: '`search` and `peek` carry `readOnlyHint: true`' },
              { label: 'Destructive', desc: '`destructiveHint: false` on every tool' },
            ],
            note: { kicker: 'Privacy boundary', text: 'A cloud model connected as your Agent receives whatever search, peek, and triage return (Matches, excerpts, keyframes, transcripts, and Decisions). Prefer a local or privacy-preserving model.' },
            cli: [S.mcp_setup.display, 'eidx mcp serve'].join('\n'),
          },
        ],
        table: {
          title: 'Always-on and MCP at a glance',
          headers: ['Piece', 'What it does'],
          rows: [
            ['`eidx watch`', 'Syncs only the changed Source about 2 s after a filesystem event, with a 300 s full pass. `--poll`, `--debounce-ms`, and `--max-runs` tune it.'],
            ['`eidx launchd install`', 'A LaunchAgent with WatchPaths and a timed fallback. Also `status` and `uninstall`.'],
            ['`eidx doctor`, `eidx status`', 'Environment and Catalog health, then totals per Source. Both read-only.'],
            ['`eidx source remove <NAME>`', 'Drops a Source from the Catalog. Files on disk stay.'],
            ['`eidx compact`, `eidx completions <shell>`', 'Reclaim Catalog space, or print a shell completion script'],
            ['`eidx mcp setup`', 'The Privacy boundary warning plus a copy-paste client config'],
            ['`eidx mcp serve`', 'Three MCP tools over stdio: search, peek, and triage'],
            ['**Source Items**', 'Indexed in place. Never copied, moved, renamed, or modified.'],
            ['**Privacy boundary**', 'Indexing stays local. An Agent provider sees only what tools return.'],
          ],
          foot: `MCP tools: ${tools.join(', ')}. No tool changes a file.`,
        },
      },
    ],
    promptsTitle: 'Agent prompts to try',
    prompts: [
      { tag: 'Find a moment', sub: 'search + peek', text: 'Find the screen recording where the canary deploy failed. Peek that Segment with a keyframe and tell me the incident number.' },
      { tag: 'Hear it', sub: 'transcript', text: 'Search for the voice note about the reimbursement ledger and quote the transcript with its time range.' },
      { tag: 'Look-alikes', sub: 'image search', text: 'Find pictures that look like sunset_mountain_landscape.png and tell me the closest match.' },
      { tag: 'Triage', sub: 'noul', text: 'Triage my screens Source with the yes or no question is_throwaway_clutter. List only yes answers at 0.80 confidence or higher.' },
      { tag: 'Filter', sub: 'Decision search', text: 'Search for Items where is_throwaway_clutter is yes at 0.80 or higher and tell me what they have in common.' },
      { tag: 'Sort it', sub: 'choice', text: 'Ask Clef which bucket Receipt Scan 2026-10-14.png belongs in: receipt, reference, debug, or personal. Do not store the Decision.' },
    ],
    closing: {
      eyebrow: 'Everyindex',
      title: 'What will you find first?',
      command: 'eidx source add ~/Desktop --name desktop',
    },
  };
}
