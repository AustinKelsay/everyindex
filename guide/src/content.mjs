// Session facts come from synthetic captures. The reranking defaults follow
// src/catalog/search/rerank.rs and the decode measurement comes from
// evals/hillclimb/ledgers/2026-12-11-rerank-latency.md.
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
  const posterName = fs.existsSync(path.join(out, 'poster.png')) ? 'poster.png' : null;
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
    const scenes = new Map(timing.scenes.map((sc) => [sc.id, sc]));
    chapters = timing.chapters.map((c) => {
      const scene = scenes.get(c.startId);
      const t = c.stage == null ? scene.start : scene.stages[c.stage];
      return { t, label: mmss(t), name: c.title };
    });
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
  const dates = session.refreshedOn ? `${session.capturedOn} and ${session.refreshedOn}` : session.capturedOn;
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
    subtitle: 'Find a slide in a recording, a photo by its scene, or a phrase in a voice note. Everyindex searches in place and leaves your files untouched.',
    audience: 'For Mac users and the AI Agents they trust to read their files',
    capturedOn: dates,
    capturedNote: `The plates show real \`eidx\` output from throwaway Catalogs built on ${dates} with the synthetic \`evals/corpus/\`.`,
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
              '`eidx sync` runs local **Interpreters** on new or changed Items. After upgrading, sync again to refresh video OCR. Once up to date, unchanged Items are skipped.',
            ],
            bullets: [
              { label: 'First pass', desc: `${f.itemsIndexed} Items across ${f.sources} Sources in ${s1} s` },
              { label: 'Idle pass', desc: `${f.idleSkipped} skipped, updated=${f.idleUpdated}, in ${f.sync2Ms} ms` },
              { label: 'Your files', desc: filesLine },
            ],
            note: { kicker: 'More Sources', text: 'Use `--kind icloud-drive`, `--kind apple-photos` or `--kind rclone`. `eidx mcp setup` preserves an absolute `--rclone-bin` path even when it points to a symlink.' },
            cli: [S.add_screens.display, S.sync1.display].join('\n'),
          },
          {
            plate: '07-doctor-and-status',
            title: 'Check which rerankers are ready',
            paragraphs: [
              'On Apple Silicon, `eidx doctor` reports three local model caches. Search never downloads weights.',
              'Sync normally fetches the 335 MB text model. Run `eidx fetch-rerank-model --deep --visual` to add the optional 2.2 GB 4B deep text escalator and 1.8 GB visual photo reranker.',
            ],
            bullets: [
              { label: 'Fast text', desc: 'Look for `rerank_model` followed by `cached`.' },
              { label: 'Optional', desc: '`deep_rerank_model` (4B) and `visual_rerank_model` (2B-VL) can say `not cached` and still be OK.' },
              { label: 'Status', desc: `The full demo Catalog has ${f.sources} Sources, ${f.itemsIndexed} active Items and 0 stale Items.` },
            ],
            note: { kicker: 'Two uses of --visual', text: 'On sync and search, `--visual` enables Clipstral retrieval. On `fetch-rerank-model`, `--deep` adds 4B text tie-breaking and `--visual` adds 2B photo reranking. Use `--no-rerank` to skip all reranking stages.' },
            cli: ['eidx doctor', 'eidx fetch-rerank-model --deep --visual', S.doctor.display, S.status.display].join('\n'),
          },
        ],
        table: {
          title: 'Interpreters and rerankers at a glance',
          headers: ['Local tool', 'Reads', 'Gives your Agent'],
          rows: [
            ['**Apple Vision OCR**', 'Images and up to 3 frames per video Segment', 'Searchable text with repeated lines removed across frames'],
            ['**pdftotext**', 'PDFs', 'Page text'],
            ['**Semantic text** (`qwen3-embedding:0.6b`)', 'Stored text, OCR, PDFs, transcripts', 'Meaning-based text search, on by default via Ollama'],
            ['**Clipstral MLX**', 'Images and 15 s video Segments', 'Visual meaning, so a scene query finds a picture with no words'],
            ['**Whisper** (`whisper-cli`)', 'Speech in audio and video', 'Timestamped transcripts'],
            ['**Media facts** (`ffprobe` / EXIF / Photos)', 'Images, video, audio', 'Size, duration, sound, dates (`--after`/`--before`), and offline places (`--place`)'],
            ['**Text reranker** (`Qwen3-0.6B` / `4B`)', 'Top 10 distinct Items (`--deep` 4B on ties)', '80% text relevance and 20% prior rank'],
            ['**Visual reranker** (`arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit`)', 'Local images and video thumbnails in the first 5 results', '70% of the stronger text or visual score and 30% prior rank'],
            ['**Clef** via Ollama', 'Items you choose to triage', 'Calibrated Decisions (Part 2)'],
          ],
          foot: 'All three rerankers run locally on Apple Silicon (Apache-2.0). The optional visual model skips rclone Items to avoid downloads.',
        },
      },
      {
        nav: 'Search',
        title: 'Hybrid Search, Bounded Peek & Clef Triage',
        short: 'Local reranking, video OCR and calibrated Decisions',
        lead: 'Your Agent looks in two steps. **Search** returns small **Matches**. **Peek** opens one Match with a bounded view. **Triage** adds calibrated Decisions you can filter by.',
        steps: [
          {
            plate: '02-hybrid-search',
            title: 'How local reranking works',
            paragraphs: [
              '`eidx search` combines words, meaning and optional Clipstral Matches.',
              '**Stage 1** checks text in the top 10 distinct Items (`0.6B`). The two canary Segments count once, leaving room for the PDF. Optional `--deep` `4B` steps in on vague or tied queries.',
              '**Stage 2** scores local images and videos in the top five when cached. Documents and audio stay put. Post-rerank calibration filters weak false positives.',
            ],
            bullets: [
              { label: 'Visual', desc: 'Clipstral finds the lighthouse by scene' },
              { label: 'Speech', desc: 'Whisper locates the spoken phrase' },
              lookAlike ? { label: 'Look-alike', desc: `\`--image\` ranks ${lookAlike[2]} closest at ${lookAlike[1]}` } : null,
            ].filter(Boolean),
            note: { kicker: 'Sub-300 ms search', text: 'Stage 2 skips slam-dunk winners. Apple Photos JPEG previews load in place, keeping full reranked search near 235 ms median.' },
            cli: [S.search_text.display, S.search_image.display].join('\n'),
          },
          {
            plate: '03-bounded-peek',
            title: 'Find a slide that appears after the midpoint',
            paragraphs: [
              'Search for `ledger 7742`. The first Match starts at zero, but its 7.5 s keyframe shows a dashboard. The ledger appears at 12 s.',
              'With `video-ocr-v3`, Apple Vision reads early, middle and late frames in each default 15 s **Segment**. It keeps each distinct line once. Text between samples can still be missed.',
              '`eidx peek` returns the stored OCR excerpt and, with `--keyframe`, a single JPEG. The excerpt can include words absent from that frame.',
            ],
            bullets: [
              { label: 'This Segment', desc: `${ocrChars} OCR characters and one ${kfKb} KB frame` },
              { label: 'Limits', desc: 'Excerpts default to 1000 characters. Page with `--offset`. Keyframes default to 512 px.' },
              { label: 'Speech', desc: 'Use `--transcript` for a timestamped window of speech.' },
            ],
            cli: [S.search_ocr.display, S.peek_keyframe.display].join('\n'),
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
            ['`eidx search --kind image --after 2025-03-01 --place "Oregon Coast"`', 'Items filtered by kind, sound, format, size, offline dates (`--after`/`--before`), or local places (`--place`)'],
            ['`eidx search --decision key=outcome`', 'Matches filtered by a stored Decision'],
            ['`eidx peek <locator> --keyframe`', 'One bounded JPEG frame'],
            ['`eidx peek <locator> --transcript`', 'One bounded transcript window'],
            ['`eidx triage --source screens --all --question is_clutter --kind noul --instructions "Is this throwaway clutter?" --expect yes --min-confidence 0.85`', 'Calibrated yes or no Decisions at the 0.85 eval bar (also `choice` and `score`)'],
          ],
          foot: 'The text model batches passages by length. The visual model computes logits only for the last token (`logits_to_keep=1`). In a synthetic test, parallel LANCZOS decoding of five 12 MP JPEGs took 76.9 ms instead of 566.4 ms (7.37x faster for decoding alone).',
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
      { tag: 'Find a moment', sub: 'search + peek', text: 'Find the first video Segment that mentions ledger 7742. Peek at its OCR and keyframe. Which slide appears after the midpoint?' },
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
