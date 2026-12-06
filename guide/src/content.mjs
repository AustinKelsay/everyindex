// Guide copy. Every number is read from the captured session so the
// plates, HTML, Markdown, and PDF stay in sync with real oe output.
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

export function videoSpec(repo) {
  const out = path.join(repo, 'marketing/out');
  const mp4 = path.join(out, 'organize-everything-explainer.mp4');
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
  return {
    exists,
    chapterSource: source,
    src: '../marketing/out/organize-everything-explainer.mp4',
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
  const filesLine = f.filesCopied === 0 && f.sourcesUnchanged
    ? `0 copied, 0 changed. One Catalog file of ${mb} MB.`
    : `${f.filesCopied} extra files in the Catalog folder. Sources unchanged: ${f.sourcesUnchanged ? 'yes' : 'no'}.`;

  return {
    title: 'Organize Everything, Visually',
    shortTitle: 'Visual Guide',
    subtitle: 'Index files where they live. Find them by words, pictures, or speech. Let your Agent tidy up behind an Approval policy, with one-command undo.',
    audience: 'For Mac users and the AI Agents they trust with their files',
    capturedNote: `Every plate is real \`oe\` output, captured on ${session.capturedOn} against the synthetic \`evals/corpus/\` in a throwaway Catalog.`,
    video,
    parts: [
      {
        nav: 'Connect',
        title: 'Connect & Index in Place',
        short: 'Sources, Interpreters, incremental sync',
        lead: 'Point `oe` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside.',
        steps: [
          {
            plate: '01-sources-and-sync',
            title: 'Register Sources, then sync',
            paragraphs: [
              '`oe source add` registers a folder as a **Source**. Your files stay where they are. The Catalog records where each **Item** lives and what it contains.',
              '`oe sync` runs local **Interpreters** on new or changed Items. Run it again and every unchanged Item is skipped.',
            ],
            bullets: [
              { label: 'First pass', desc: `${f.itemsIndexed} Items across ${f.sources} Sources in ${s1} s` },
              { label: 'Idle pass', desc: `${f.idleSkipped} skipped, ${f.idleIndexed} indexed, in ${f.sync2Ms} ms` },
              { label: 'Your files', desc: filesLine },
            ],
            note: { kicker: 'More Sources', text: 'iCloud Drive, Apple Photos, and rclone remotes work the same way with `--kind icloud-drive`, `--kind apple-photos`, or `--kind rclone`.' },
            cli: [S.add_screens.display, S.sync1.display].join('\n'),
          },
        ],
        table: {
          title: 'Interpreters at a glance',
          headers: ['Interpreter', 'Reads', 'Gives your Agent'],
          rows: [
            ['**Apple Vision OCR**', 'Screenshots, photos, video keyframes', 'Exact words inside images'],
            ['**pdftotext**', 'PDFs', 'Page text'],
            ['**Clipstral MLX** (8bit)', 'Images and 15 s video Segments', 'Visual meaning, so a scene query finds a picture with no words'],
            ['**Whisper** (`whisper-cli`)', 'Speech in audio and video', 'Timestamped transcripts'],
            ['**Clef** via Ollama', 'Items you choose to triage', 'Calibrated Decisions (Part 2)'],
          ],
          foot: 'Every Interpreter runs on this Mac. Indexing never uploads an Item.',
        },
      },
      {
        nav: 'Search',
        title: 'Search, Peek & Clef Triage',
        short: 'Two-stage eyes and calibrated Decisions',
        lead: 'Your Agent looks in two steps. **Search** returns small **Matches**. **Peek** opens one Match with a bounded view.',
        steps: [
          {
            plate: '02-hybrid-search',
            title: 'Search words, pictures, and speech at once',
            paragraphs: [
              '`oe search` ranks in tiers: exact text first, then visual matches above a 0.18 similarity floor, then a looser text fallback.',
              'Video hits come back as **Segments**. The locator carries the time range, like `#15000-30000`.',
            ],
            bullets: [
              { label: 'Exact text', desc: 'OCR, PDF text, and notes, ranked first' },
              { label: 'Visual', desc: 'Clipstral finds the lighthouse art with no matching words' },
              { label: 'Speech', desc: 'A Whisper transcript Match with its exact range' },
            ],
            note: { kicker: 'Search by example', text: '`oe --visual search --image <file>` finds look-alike Images and Segments. The reference is left out unless you pass `--include-self`.' },
            cli: S.search_text.display,
          },
          {
            plate: '03-bounded-peek',
            title: 'Peek at one Match, not the whole file',
            paragraphs: [
              'Pass any Match locator to `oe peek`. Add `--keyframe` for one JPEG frame or `--transcript` for a transcript window.',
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
              '`oe triage` asks a typed question: `noul` for yes or no, `choice` for one of your options, `score` for a number.',
              'Each **Decision** stores its outcome, probabilities, and confidence. Search filters and your Approval policy can both use it.',
              'The 0.80 bar here is a synthetic demo threshold for this small corpus. The eval suite gates auto-approval at 0.85.',
            ],
            bullets: [
              { label: 'Clutter', desc: `${f.clutterSelected} of ${f.screensEvaluated} screenshots cleared the 0.80 demo bar` },
              tax ? { label: 'Keepers', desc: `The tax summary came back no at ${tax.confidence.toFixed(2)} confidence` } : null,
              { label: 'Choice', desc: `The hotel receipt landed in ${session.choice.outcome} at ${choiceP} probability` },
            ].filter(Boolean),
            note: session.clefModel === 'clef'
              ? { kicker: 'Model', text: 'This guide uses the 27B `clef` model with `--clef-model clef`. The default is `clef-flash` 9B.' }
              : null,
            cli: S.triage_select.display,
          },
        ],
        table: {
          title: 'Search and Peek at a glance',
          headers: ['Command', 'Returns'],
          rows: [
            ['`oe search "words"`', 'Compact Matches with short snippets'],
            ['`oe --visual search "a scene"`', 'Adds visual Matches above the 0.18 floor'],
            ['`oe --visual search --image <file>`', 'Look-alike Images and video Segments'],
            ['`oe search --decision key=outcome`', 'Items filtered by a stored Decision'],
            ['`oe peek <locator> --keyframe`', 'One bounded JPEG frame'],
            ['`oe peek <locator> --transcript`', 'One bounded transcript window'],
            ['`oe triage --source screens --all --question is_clutter --kind noul --instructions "Is this throwaway clutter?" --expect yes --min-confidence 0.85`', 'Calibrated yes or no Decisions at the 0.85 eval bar (also `choice` and `score`)'],
          ],
          foot: 'Matches stay small on purpose. Your Agent peeks only at what it needs.',
        },
      },
      {
        nav: 'Act',
        title: 'Approval-Gated Actions, Undo & Always-On MCP',
        short: 'Action plans, policy, journal, watch, MCP',
        lead: 'Every change is staged first. Your **Approval policy** decides what may run. The **Action journal** records every step for one-command undo.',
        steps: [
          {
            plate: '05-plan-policy-undo',
            title: 'Stage, approve, execute, undo',
            paragraphs: [
              '`oe plan propose` stages an **Action plan** without touching disk. Actions are move, rename, archive, export, and tag. Permanent deletion is never offered.',
              'The default policy is confirm-all. This `policy.toml` auto-approves only archiving screens clutter that Clef marked yes at the 0.80 demo bar. The tax summary still waits for `--yes`.',
              '`oe undo` reverses your Actions and refuses unsafe conflicts: missing files, occupied destinations, modified exports, or cloud-only Items.',
            ],
            bullets: [
              { label: 'Executed', desc: `${f.archivedCount} files archived, each written to the Action journal` },
              { label: 'Undone', desc: f.restored ? 'Both files back in place after `oe undo --plan`' : 'Undo did not restore every file' },
            ],
            note: { kicker: 'Absolute paths', text: '`destination_prefix` needs an absolute path. The matcher does not expand `~/`; the plate shows it only to scrub your home directory.' },
            cli: [S.propose_auto.display, 'oe plan execute <PLAN_ID>', 'oe undo --plan <PLAN_ID>'].join('\n'),
          },
          {
            plate: '06-background-and-mcp',
            title: 'Keep it fresh, then hand it to your Agent',
            paragraphs: [
              '`oe watch` syncs on an interval. `oe launchd install` writes a macOS LaunchAgent that syncs when folders change, with a timed fallback. Drop `--no-load` to load it right away.',
              '`oe mcp setup` prints the **Privacy boundary** warning and a ready MCP config. With `--policy-only-execution`, the server rejects `approved_by_owner: true`, so only policy-approved Actions run over MCP.',
            ],
            bullets: [
              { label: 'New screenshot', desc: 'Indexed on the first watch tick, skipped on the next' },
            ],
            note: { kicker: 'Privacy boundary', text: 'A cloud model connected as your Agent receives whatever MCP tools return. Prefer a local or privacy-preserving model.' },
            cli: [S.watch.display, S.launchd.display, S.mcp_setup.display].join('\n'),
          },
        ],
        table: {
          title: 'Safety at a glance',
          headers: ['Piece', 'What it does'],
          rows: [
            ['**Action plan**', 'A staged preview. Nothing moves until it executes.'],
            ['**Approval policy**', 'Confirm-all by default. Opt-in rules by Action kind, Source, destination, and Decision.'],
            ['`--policy-only-execution`', 'MCP Agents cannot approve their own plans.'],
            ['**Action journal**', 'An append-only record of every executed Action.'],
            ['`oe undo`', 'Reverses the latest plan, a named plan, or one journal entry. Refuses unsafe conflicts: missing files, occupied destinations, modified exports, or cloud-only Items.'],
            ['**Privacy boundary**', 'Indexing stays local. An Agent provider sees only what tools return.'],
          ],
          foot: 'MCP tools: search, peek, triage, propose_action_plan, execute_action_plan, action_status, undo_action.',
        },
      },
    ],
    promptsTitle: 'Agent prompts to try',
    prompts: [
      { tag: 'Find a moment', sub: 'search + peek', text: 'Find the screen recording where the canary deploy failed. Peek that Segment with a keyframe and tell me the incident number.' },
      { tag: 'Hear it', sub: 'transcript', text: 'Search for the voice note about the reimbursement ledger and quote the transcript with its time range.' },
      { tag: 'Look-alikes', sub: 'image search', text: 'Find screenshots that look like debug_stacktrace_tmp_01.png and tell me the closest match.' },
      { tag: 'Triage', sub: 'noul', text: 'Triage my screens Source with the yes or no question is_throwaway_clutter. List only yes answers at 0.80 confidence or higher. Do not change any files.' },
      { tag: 'Tidy up', sub: 'Action plan', text: 'Propose an Action plan that archives those screenshots into ~/Desktop/Screens/_ClutterArchive. Show me the plan and wait for my approval.' },
      { tag: 'Undo', sub: 'Action journal', text: 'Undo the last Action plan and confirm every file is back where it started.' },
    ],
    closing: {
      eyebrow: 'Organize Everything',
      title: 'What will you find first?',
      command: 'oe source add ~/Desktop --name desktop',
    },
  };
}
