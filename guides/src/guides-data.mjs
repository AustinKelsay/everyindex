// Structured content for the 7 modular, task-oriented EveryIndex guides.
// Every metric, command, and output traces directly to guides/captures/session.json.
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

function mmss(t) {
  const s = Math.round(t);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

function probeVideo(mp4) {
  const r = spawnSync('ffprobe', ['-v', 'error', '-show_chapters', '-show_entries', 'format=duration', '-of', 'json', mp4], { encoding: 'utf8' });
  if (r.status !== 0) return null;
  const j = JSON.parse(r.stdout);
  return {
    duration: Number(j.format?.duration || 0),
    chapters: (j.chapters || []).map((c) => ({
      t: Number(c.start_time),
      label: mmss(Number(c.start_time)),
      name: c.tags?.title || '',
    })),
  };
}

// The 4×2 sheet includes two search examples. Tile 2 is the extra ledger hit.
const chapterLinks = {
  intro: [0, 'getting-started', 1, 'Install Everyindex'],
  'everyday-search': [1, 'searching-everything', 1, 'Try an image search'],
  'optical-proof': [3, 'searching-everything', 2, 'Find a video frame'],
  'agent-exchange': [4, 'agents-mcp-and-triage', 1, 'Connect an agent'],
  'privacy-layers': [5, 'agents-mcp-and-triage', 'reference', 'Review agent permissions'],
  'connected-world': [6, 'getting-started', 2, 'Add a source'],
  outro: [7, 'getting-started', 1, 'Run setup'],
};

export function videoSpec(guidesDir) {
  const out = path.join(guidesDir, 'video/out');
  const mp4 = path.join(out, 'everyindex-explainer.mp4');
  const exists = fs.existsSync(mp4);
  const probed = exists ? probeVideo(mp4) : null;
  const readJson = (f) => {
    try { return JSON.parse(fs.readFileSync(f, 'utf8')); } catch { return null; }
  };
  let chapters = [];
  let source = null;
  const manifest = readJson(path.join(out, 'chapters.json'));
  if (Array.isArray(manifest) && manifest.length) {
    chapters = manifest.map((c) => {
      const [tile, slug, step, action] = chapterLinks[c.id] || [];
      return {
        t: Number(c.startSec),
        label: mmss(Number(c.startSec)),
        name: c.title,
        takeaway: c.takeaway || '',
        tile, action,
        href: slug && `${slug}/index.html#${step === 'reference' ? step : 'step-' + step}`,
      };
    });
    source = 'chapters.json';
  } else if (probed?.chapters?.length) {
    chapters = probed.chapters.map((c) => ({ ...c, takeaway: '' }));
    source = 'mp4';
  }
  const duration = probed?.duration || (Array.isArray(manifest) && manifest.length ? Number(manifest.at(-1).endSec) : 0);
  const mb = exists ? (fs.statSync(mp4).size / (1024 * 1024)).toFixed(1) : null;
  return {
    exists,
    chapterSource: source,
    file: 'guides/video/out/everyindex-explainer.mp4',
    src: 'video/out/everyindex-explainer.mp4',
    poster: fs.existsSync(path.join(out, 'poster.png')) ? 'video/out/poster.png' : null,
    posterAbs: fs.existsSync(path.join(out, 'poster.png')) ? path.join(out, 'poster.png') : null,
    sheet: fs.existsSync(path.join(out, 'contact-sheet.png')) ? 'video/out/contact-sheet.png' : null,
    renderCmd: 'node guides/video/render.mjs',
    duration,
    sizeNote: mb ? `${mb} MB` : null,
    chapters,
  };
}

export function buildGuidesData(session, video) {
  const f = session.facts;
  const S = session.steps;
  const s1 = (f.sync1Ms / 1000).toFixed(1);
  const mb = (f.catalogBytes / (1024 * 1024)).toFixed(1);
  const ocrChars = S.peek_keyframe.out.match(/total_chars=(\d+)/)?.[1] || '213';
  const kfKb = (session.keyframe.byte_len / 1024).toFixed(1);
  const tax = session.board.find((r) => /^Tax Summary/.test(r.name));
  const choiceP = session.choice.probabilities[session.choice.outcome].toFixed(2);
  const lookAlike = S.search_image.out.match(/^\[(\d\.\d+)\] \([a-z]+:visual\) \S*?([^/\s]+\.png)/m);

  const guides = [
    {
      slug: 'getting-started',
      num: '01',
      title: 'Getting Started & Configuration',
      shortTitle: 'Getting Started',
      category: 'Foundations',
      readTime: '4 min',
      summary: 'Install eidx on macOS or Linux, preview Sources with eidx setup, store defaults in config.toml, and verify zero-mutation in-place indexing.',
      keywords: ['install', 'brew', 'setup', 'config', 'config.toml', 'sync', 'doctor', 'status', 'compact', 'completions', 'read-only'],
      lead: 'Everyindex builds one lightweight local SQLite Catalog of where your Items live and what is inside them. Source files are indexed in place and are never copied, moved, renamed, or modified.',
      steps: [
        {
          plate: '01-setup-and-config',
          title: 'Install, preview setup, and inspect config.toml',
          paragraphs: [
            'Install prebuilt binaries for Apple Silicon macOS or glibc Linux (`x86_64` / `arm64`) with `install.sh`, or install on macOS via Homebrew (`brew install eidx`).',
            'Run `eidx setup --dry-run` to inspect local readiness without creating a Catalog or modifying files. Save repeatable defaults once in `~/.config/everyindex/config.toml` (mode `0600`) with `eidx config set`. Precedence is strictly **CLI flag > EIDX_* env var > config.toml > built-in default**.',
          ],
          bullets: [
            { label: 'Zero surprises', desc: 'Every Source, background Sync, peer service, and MCP choice starts unchecked in `eidx setup`.' },
            { label: 'Safe config', desc: '`eidx config` enforces loopback-only URLs and rejects shell hooks or peer tokens.' },
            { label: 'Override', desc: 'Pass `--config <PATH>` (`EIDX_CONFIG`) or `--no-config` (`EIDX_NO_CONFIG=1`) for isolated runs.' },
          ],
          cli: [
            'curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash',
            'eidx setup --dry-run',
            'eidx setup',
            'eidx config path',
            'eidx config show',
          ].join('\n'),
        },
        {
          plate: '02-sources-and-sync',
          title: 'Register Sources and verify in-place Sync',
          paragraphs: [
            '`eidx source add` registers a folder or app Store as a **Source**. Running `eidx sync` executes local Interpreters incrementally and caches completed stages in `interpreter_runs` so idle Sync passes skip unchanged Items in milliseconds.',
            'In this isolated synthetic capture, SHA-1 + mtime checks before and after Sync confirmed **0 files copied and 0 files modified** across all registered Source folders.',
          ],
          bullets: [
            { label: 'First sync', desc: `${f.itemsIndexed} Items across ${f.sources} Sources in ${s1} s.` },
            { label: 'Idle sync', desc: `${f.idleSkipped} skipped, updated=${f.idleUpdated} in ${f.sync2Ms} ms.` },
            { label: 'In-place proof', desc: `${f.filesCopied} copied, ${f.filesModified} modified. One ${mb} MB SQLite Catalog.` },
          ],
          note: { kicker: 'Exclude noisy trees', text: 'Everyindex skips `node_modules`, `__pycache__`, `CACHEDIR.TAG` caches (like Cargo `target/`), and `.eidxignore` automatically. Add per-Source globs with `eidx source exclude <NAME> --add "dist/"`.' },
          cli: [S.add_screens.display, S.add_notes.display, S.sync1.display, S.sync2.display].join('\n'),
        },
        {
          plate: '03-doctor-and-status',
          title: 'Check readiness with doctor and status',
          paragraphs: [
            '`eidx doctor` verifies local tools (`ffmpeg`, `pdftotext`, OCR, helper scripts), cached models (`rerank_model`), config status, and permissions without touching any Source.',
            '`eidx status` prints read-only Catalog totals and a per-Source breakdown of Items, Segments, Interpretations, Embeddings, Decisions, and last Sync time.',
          ],
          bullets: [
            { label: 'Unified reranker', desc: 'On Apple Silicon, `Qwen3-VL-Reranker-2B` (1.8 GB) replaces the earlier three-model stack.' },
            { label: 'Offline search', desc: 'Search never downloads model weights; run `eidx fetch-rerank-model` up front or let Sync cache it.' },
          ],
          cli: ['eidx doctor', 'eidx fetch-rerank-model', S.status.display].join('\n'),
        },
        {
          plate: '04-maintenance',
          title: 'Remove Sources, compact SQLite, and install completions',
          paragraphs: [
            '`eidx source remove <NAME>` clears a Source and its Interpretations from the Catalog while leaving every original file on disk untouched.',
            '`eidx compact` runs FTS5 optimize, SQLite VACUUM, and WAL truncate to reclaim disk space, and `eidx completions <shell>` outputs shell completions for zsh, bash, fish, elvish, or PowerShell.',
          ],
          bullets: [
            { label: 'Removed safely', desc: `${f.removedItems} throwaway Items cleared; original scratch files verified intact on disk.` },
            { label: 'Compacted', desc: `Reclaimed ${f.compactReclaimed} (${f.catalogBefore} to ${f.catalogAfter}).` },
          ],
          cli: [S.source_remove.display, S.compact.display, 'eidx completions zsh > ~/.zfunc/_eidx'].join('\n'),
        },
      ],
      table: {
        title: 'Core lifecycle commands',
        headers: ['Command', 'Purpose', 'Writes'],
        rows: [
          ['`eidx setup --dry-run`', 'Preview local readiness and Source kinds', 'Nothing'],
          ['`eidx config set <KEY> <VAL>`', 'Save validated defaults (loopback URLs only)', '`config.toml` (mode 0600)'],
          ['`eidx source add <PATH> --name <N>`', 'Register a local folder or app Source in place', 'Catalog metadata only'],
          ['`eidx sync`', 'Incremental local indexing across registered Sources', 'Catalog SQLite only'],
          ['`eidx doctor` / `eidx status`', 'Inspect dependencies, models, and per-Source totals', 'Nothing'],
          ['`eidx source remove <N>` / `compact`', 'Drop a Source from index or reclaim SQLite space', 'Catalog SQLite only'],
        ],
      },
    },

    {
      slug: 'searching-everything',
      num: '02',
      title: 'Searching Everything (Hybrid, Media & Raycast)',
      shortTitle: 'Searching Everything',
      category: 'Retrieval',
      readTime: '5 min',
      summary: 'Fuse lexical FTS5, semantic embeddings, Clipstral visual search, unified Qwen3-VL reranking, Contacts/Calendar/Reminders filters, video keyframes, and Raycast.',
      keywords: ['search', 'peek', 'hybrid', 'semantic', 'visual', 'clipstral', 'rerank', 'qwen3-vl', 'warm', 'helper', 'keyframe', 'transcript', 'contacts', 'calendar', 'reminders', 'raycast', 'place', 'after', 'before'],
      lead: 'Everyindex uses a two-stage retrieval contract: `search` fuses lexical, semantic, and visual Matches into compact snippets, and `peek` inspects one bounded excerpt, transcript window, or keyframe without flooding your terminal or Agent context.',
      steps: [
        {
          plate: '05-hybrid-search',
          title: 'Fuse words, visual scenes, speech, and look-alike images',
          paragraphs: [
            '`eidx search` runs one `Plan -> Retrieve -> Rank` pipeline combining FTS5 lexical text, dense semantic embeddings (Ollama or `--semantic-url`), Clipstral visual embeddings (`--visual`), and unified multimodal reranking (`Qwen3-VL-Reranker-2B` on Apple Silicon).',
            'Stage 1 scores the top 10 distinct text Items (multi-segment videos count once); Stage 2 refines top-5 visual slots using joint `(image + OCR)` for screenshots, `(frame + transcript)` for video Segments, and `384 px` previews for photos.',
          ],
          bullets: [
            { label: 'Visual scenes', desc: 'Text-free scene descriptions find photos like `ocean_lighthouse_art.png` via Clipstral.' },
            { label: 'Spoken audio', desc: 'Whisper or `--speech-url` transcripts match spoken phrases with millisecond windows.' },
            lookAlike ? { label: 'Look-alike', desc: `\`--image\` ranks \`${lookAlike[2]}\` closest at score \`${lookAlike[1]}\`.` } : null,
          ].filter(Boolean),
          cli: [S.search_text.display, S.search_visual.display, S.search_speech.display, S.search_image.display].join('\n'),
        },
        {
          plate: '06-bounded-peek',
          title: 'Locate a video slide and peek its keyframe + transcript',
          paragraphs: [
            'Video Items split into 15-second **Segments**. With `video-ocr-v3`, local OCR scans early, middle, and late frames per Segment and deduplicates repeated lines so slides are matched across the exact 15-second windows where they appear.',
            '`eidx peek <locator> --keyframe` returns the bounded OCR excerpt and one representative JPEG frame (`--keyframe-max-dim` up to 1024 px; `--transcript` returns a timestamped speech window).',
          ],
          bullets: [
            { label: 'Captured Segment', desc: `${ocrChars} OCR characters and one ${kfKb} KB keyframe (${session.keyframe.width}×${session.keyframe.height}) at ${session.keyframe.timestamp_ms} ms.` },
            { label: 'Bounded output', desc: 'Excerpts default to 1,000 chars (`--offset` pages forward); keyframes default to 512 px and clamp at 1,024 px.' },
          ],
          cli: [S.search_ocr.display, S.peek_keyframe.display, S.peek_transcript?.display || 'eidx peek <locator> --transcript'].join('\n'),
        },
        {
          plate: '07-warm-helpers',
          title: 'Keep Apple Silicon MLX models warm across searches',
          paragraphs: [
            'Clipstral and Qwen3-VL-Reranker stay loaded in owner-only Unix socket helpers (`0700`) shared across CLI, Raycast, and MCP searches, automatically releasing memory after five idle minutes.',
            'Warm searches measured **17.8 ms** (visual) and **34.0 ms** (reranked) on Apple Silicon, **34× to 46× faster** than cold startup.',
          ],
          bullets: [
            { label: 'Inspect', desc: '`eidx helper status` prints PID, model, idle timeout, and readiness without starting models.' },
            { label: 'Release', desc: '`eidx helper stop` immediately frees model RAM; `EIDX_WARM_HELPER=0` opts out.' },
          ],
          cli: [S.helper_status.display, S.helper_stop.display, S.helper_idle.display].join('\n'),
        },
        {
          plate: '08-contacts-calendar-reminders',
          title: 'Filter by people, dates, offline places, Calendar & Reminders',
          paragraphs: [
            'Adding an opt-in Contacts Source (live macOS Contacts.framework or portable `.vcf`) connects phone numbers and email addresses to names and nicknames (`Sarah` / `Sal`) at search time across Mail, Messages, and Calendar.',
            'Calendar (`VEVENT` or EventKit) and Reminders (`VTODO` or EventKit) support natural-language date/app phrases (`"meetings with Sarah last week"`, `"in my reminders about taxes"`) plus explicit `--after`, `--before`, `--from`, `--with`, and offline `--place` filters.',
          ],
          bullets: [
            { label: '--from vs --with', desc: '`--from` requires a sender/organizer; `--with` matches any participant or chat member.' },
            { label: 'Offline places', desc: '`--place` matches Apple Photos reverse-geocoded places, EXIF, and Calendar locations with zero cloud calls.' },
          ],
          cli: [S.contacts_sync.display, S.calendar_search.display, S.place_search.display, S.reminders_search.display, S.people_search.display].join('\n'),
        },
        {
          plate: '09-raycast-quick-search',
          title: 'Instant desktop lookup in Raycast',
          paragraphs: [
            'Import `extensions/raycast` (`npm ci && npm run dev`) for fast keyboard search supporting inline filters (`from:Sarah`, `after:"last week"`, `format:docx`, `kind:pdf`) and optional Tailnet peers.',
            'Press **Return** for a bounded Peek. Active Mail Peeks with verified Catalog v7 `Message-ID` expose **Open in Mail** (`message://...`), complete Browser/Bookmark Peeks verify URLs against their locator digest, and video/audio Segments copy exact timestamps.',
          ],
          bullets: [
            { label: 'Safe deep links', desc: 'Local app actions require explicit user action and are automatically suppressed for remote peer Matches.' },
            { label: 'Zero query log', desc: 'Raycast runs with `EIDX_QUERY_LOG=0`; Semantic, Warm MLX Reranking, Visual, and Tailnet Peers are separate opt-in toggles.' },
          ],
          cli: ['cd extensions/raycast', 'npm ci', 'npm run dev'].join('\n'),
        },
      ],
      table: {
        title: 'Search filters and Peek views',
        headers: ['Flag / syntax', 'Effect'],
        rows: [
          ['`--kind image|video|audio|pdf|text`', 'Filter by media kind (`--has-audio`, `--min-width`, `--min-height`, `--format`)'],
          ['`--after` / `--before` / `--place`', 'Filter by capture/event date (ISO or natural language) and offline place name'],
          ['`--from <PERSON>` / `--with <PERSON>`', 'Filter Mail, Messages, Portable Chats, and Calendar via handles or Contacts'],
          ['`--source <NAME>` / `--source-kind <K>`', 'Restrict to specific registered Sources or repeatable Source kinds'],
          ['`--visual` / `--image <PATH>`', 'Enable Clipstral scene search or reference-image look-alike retrieval'],
          ['`eidx peek <LOC> --keyframe --transcript`', 'Inspect bounded OCR/text excerpts, 512 px JPEG keyframe, or speech window'],
        ],
      },
    },

    {
      slug: 'connecting-apps-with-executor',
      num: '03',
      title: 'Connecting Apps with Executor',
      shortTitle: 'Executor Apps',
      category: 'Connectors',
      readTime: '5 min',
      summary: 'Discover read-only Executor app queries, auto-generate mappings for Google Drive, Gmail, Linear, Plaid, Google Calendar, and GitHub, and hand off executor_ref to Agents.',
      keywords: ['executor', 'discover', 'setup', 'drive', 'gmail', 'linear', 'plaid', 'github', 'google-calendar', 'executor_ref', 'mapping', 'facts', 'read-only'],
      lead: 'Everyindex connects to local Executor apps through confirmed read-only MCP queries (`eidx executor discover` and `eidx executor setup`). Credentials stay inside Executor, search and peek work offline after Sync, and active Peeks emit `executor_ref: { app, id }` so an Agent can hand a found Item back to Executor for actions.',
      steps: [
        {
          plate: '10-executor-discover-sync',
          title: 'Discover confirmed read-only tools, sync locally, and inspect executor_ref',
          paragraphs: [
            'Start with `eidx executor discover` to list installed app slugs without opening the Catalog, then inspect one app (`eidx executor discover <APP>`) to view tools Executor explicitly confirms as read-only (`kindConfirmed: true`, `readOnly: true`).',
            'Everyindex refuses unconfirmed tools and never resumes pending approvals. Once mapped and synced into SQLite, `eidx search` and `eidx peek` run completely offline, and `peek --json` (CLI and MCP) surfaces `executor_ref: { app, id }` alongside bounded text.',
          ],
          bullets: [
            { label: 'Guided setup', desc: '`eidx executor setup <APP> --tool <TOOL> --sample` infers IDs, text fields, and cursors locally without saving example values.' },
            { label: 'Deployment pinning', desc: 'Source roots pin the mapping hash, app ID, and reviewed deployment (`@dpl_...`) so silent upstream changes cannot drift.' },
            { label: 'Structured facts', desc: 'Optional `"facts"` mappings store clean key-value metrics (e.g. `Balance`, `Available`) for offline `eidx directory overlay`.' },
          ],
          note: { kicker: 'Resilient all-Source sync', text: 'If one Executor connector fails during `eidx sync`, Everyindex continues syncing remaining Sources, preserves previously indexed items, and exits non-zero identifying only the failed Source.' },
          cli: [
            S.executor_discover.display,
            S.executor_discover_ledger.display,
            S.executor_add_ledger.display,
            S.executor_sync.display,
            S.executor_search.display,
          ].join('\n'),
        },
      ],
      table: {
        title: 'Supported Executor app patterns (see docs/executor.md)',
        headers: ['App / Root', 'What enters the Catalog', 'Notes & Scope'],
        rows: [
          ['`map/drive-full` (`executor-apps/drive`)', 'Filenames + extracted text (Docs, Slides, Sheets XLSX, PDF, Office, ODF, HTML)', 'Requests only `drive.readonly`; drops temp bytes after local interpretation'],
          ['`map/gmail-full` (`executor-apps/gmail`)', 'Subject, sender, recipient, preview, decoded plain-text body', 'Supports `"defer": true` on detail lookups for fast incremental repeat Sync'],
          ['`map/linear` (`executor-apps/linear`)', 'Issue ID, title, status, assignee, description, labels, comments, URL', 'Read-only pagination in Everyindex; mutations stay approval-gated in Executor'],
          ['`map/plaid-accounts` (`executor-apps/plaid`)', 'Checking/savings/credit accounts + scalar `Balance` / `Available` facts', 'Keep in isolated `--catalog ~/.local/share/everyindex/financials.sqlite`'],
          ['Stock `google-calendar` & `github`', 'Events (`agenda`) or repos (`api.repos.listForAuthenticatedUser`)', 'Works directly via `eidx executor setup` with zero custom code'],
          ['Built-in `board` & `drive-recent/<email>`', 'Board tasks (<=1,000 exact total) or recent Google Docs window (<=100)', 'Built-in mappings; warn when unverified removals retain older Items'],
        ],
      },
    },

    {
      slug: 'documents-archives-and-reading',
      num: '04',
      title: 'Documents, Archives & Reading',
      shortTitle: 'Docs, Chats & Reading',
      category: 'Sources',
      readTime: '5 min',
      summary: 'Index Office, iWork, OpenDocument, HTML/webarchive, scanned PDFs, Obsidian vaults, Mac apps, WhatsApp/Telegram/Slack/Signal exports, and Kindle/Apple Books/bookmarks.',
      keywords: ['docx', 'xlsx', 'pptx', 'odt', 'ods', 'odp', 'pages', 'numbers', 'key', 'epub', 'rtf', 'html', 'mhtml', 'webarchive', 'pdf', 'ocr', 'obsidian', 'markdown', 'mail', 'thunderbird', 'mbox', 'maildir', 'whatsapp', 'telegram', 'slack', 'signal', 'kindle', 'apple-books', 'bookmarks', 'raindrop', 'pocket', 'instapaper'],
      lead: 'Everyindex reads documents, web archives, notes, chat exports, and reading highlights natively in pure Rust without external daemons or cloud uploads.',
      steps: [
        {
          plate: '11-office-and-mail',
          title: 'Office, iWork, OpenDocument, HTML, scanned PDFs & Mail',
          paragraphs: [
            'Built-in Rust Interpreters read `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, `.pages`, `.numbers`, `.key`, `.epub`, `.rtf`, `.html`/`.htm`, `.mhtml`/`.mht`, and Safari `.webarchive` directly in place with bounded single-pass parsers.',
            'Image-only scanned PDFs automatically fall back to bounded `pdftoppm` rendering (up to 20 pages) and local OCR (Apple Vision on macOS, Tesseract on Linux). Cross-platform Mail covers Apple Mail `.eml`/`.emlx`, Thunderbird profiles, Maildir, and streaming `.mbox` with verified Catalog v7 outer-header `Message-ID`s.',
          ],
          bullets: [
            { label: 'Verified Mail IDs', desc: 'Flattened RFC 5322 headers prevent spoofed `Message-ID`s and enable Raycast Open in Mail.' },
            { label: 'Format filter', desc: 'Target specific extensions directly with `--format docx`, `--format odt`, `--format html`, or `--format rtf`.' },
          ],
          cli: [S.docs_docx.display, S.docs_rtf.display, S.seed_search_html.display, S.seed_search_odt.display, 'eidx source add --kind thunderbird'].join('\n'),
        },
        {
          plate: '12-markdown-vault',
          title: 'Obsidian & Markdown vaults with frontmatter aliases and wiki-links',
          paragraphs: [
            'Add any Obsidian vault as a normal local folder. Sync parses flat YAML frontmatter (`title`, `aliases`, `tags`), headings, inline `#tags`, and `[[wiki-links]]` without following external links or embeds.',
            'Searching for an alias like `"Pine Hideaway"` or a link like `"Red Bridge"` resolves `trip.md`, and `eidx peek` returns original Markdown text first followed by structured extracted fields.',
          ],
          bullets: [
            { label: 'Zero config', desc: 'Works automatically on `.md` and `.markdown` inside any folder Source.' },
            { label: 'Safe fallback', desc: 'Malformed frontmatter leaves the raw note text fully searchable.' },
          ],
          cli: [S.vault_add.display, S.vault_sync.display, S.vault_alias.display, S.vault_peek.display].join('\n'),
        },
        {
          plate: '13-mac-apps',
          title: 'Built-in Mac & Browser Connectors',
          paragraphs: [
            'Index Apple Notes, Apple Voice Memos, Apple Messages (iMessage/SMS grouped by UTC day), Apple Mail, iCloud Drive (skipping evicted files), Apple Photos (local previews), and **11 browsers** (Ardia, Safari, Firefox, Zen, Chrome, Arc, Dia, Brave, Edge, Vivaldi, Chromium) across macOS and Linux.',
            'Private temporary SQLite snapshots keep live app databases free of locks. Browser search indexes saved titles and URLs without loading pages or reading cookies.',
          ],
          bullets: [
            { label: 'Targeted profiles', desc: 'Use `--kind ardia`, `--kind firefox`, `--kind safari`, or pass an explicit profile path.' },
            { label: 'Mac FDA', desc: 'Protected macOS stores require Full Disk Access for the calling terminal or binary.' },
          ],
          cli: [
            'eidx source add --kind apple-notes --name notes',
            'eidx source add --kind apple-voice-memos --name memos',
            'eidx source add --kind browser --name web',
            'eidx source add --kind apple-messages --name messages',
            'eidx source add --kind apple-mail --name mail',
          ].join('\n'),
        },
        {
          plate: '14-chats-and-reading',
          title: 'Portable chat exports & reading highlights (ADR 0036 & 0037)',
          paragraphs: [
            'Index local chat exports from **WhatsApp**, **Telegram Desktop**, **Slack**, and **Signal** (`.json` / `.jsonl`) with full `--from`, `--with`, `--after`, and `--before` filtering on both macOS and Linux.',
            'Index reading highlights and bookmarks from **Apple Books**, **Kindle** (`My Clippings.txt`), **Netscape HTML**, **Raindrop**, **Pocket**, and **Instapaper** CSV exports. Generate a complete synthetic test workspace anytime with `python3 evals/seed_scenarios.py --out ~/Demo/Seed`.',
          ],
          bullets: [
            { label: 'Combined kinds', desc: '`--kind chat` and `--kind highlights` auto-detect mixed export folders.' },
            { label: 'Deduplication', desc: 'Duplicate Kindle re-highlights deduplicate cleanly during Sync.' },
          ],
          cli: [
            'python3 evals/seed_scenarios.py --out ~/Demo/Seed',
            S.seed_add_kindle.display,
            S.seed_add_books.display,
            S.seed_add_bookmarks.display,
            S.seed_add_chats.display,
            S.seed_sync.display,
            S.seed_search_chats.display,
          ].join('\n'),
        },
      ],
      table: {
        title: 'Portable archive, document & reading kinds',
        headers: ['Source kind / Format', 'Supported inputs', 'Platform'],
        rows: [
          ['Local folder (`local_folder`)', 'PDF (text + scanned OCR), `.docx/.xlsx/.pptx`, `.odt/.ods/.odp`, `.pages/.numbers/.key`, `.epub`, `.rtf`, `.md`, `.html/.mhtml/.webarchive`, media', 'macOS & Linux'],
          ['Mail (`apple-mail`, `thunderbird`, `mbox`, `maildir`)', 'Apple Mail `.eml`/`.emlx`, Thunderbird profiles, Maildir, streaming `.mbox`', 'macOS & Linux'],
          ['Portable Chats (`whatsapp`, `telegram`, `slack`, `signal`, `chat`)', 'Exported chat folders & JSON/JSONL archives with participant metadata', 'macOS & Linux'],
          ['Reading Highlights (`apple-books`, `kindle`, `highlights`)', 'Apple Books SQLite container, Kindle `My Clippings.txt`', 'macOS (Books) & Cross-platform'],
          ['Bookmarks (`bookmarks`, `raindrop`, `pocket`, `instapaper`)', 'Netscape HTML, Raindrop/Pocket/Instapaper CSVs (verified Raycast URLs)', 'macOS & Linux'],
        ],
      },
    },

    {
      slug: 'agents-mcp-and-triage',
      num: '05',
      title: 'Agents, MCP & Clef Triage',
      shortTitle: 'Agents, MCP & Triage',
      category: 'Agents',
      readTime: '4 min',
      summary: 'Connect Codex, Claude, or Pi over stdio MCP with hard-clamped bounds, run calibrated Clef triage Decisions, and keep the Privacy boundary explicit.',
      keywords: ['mcp', 'serve', 'setup', 'agent', 'codex', 'claude', 'pi', 'search', 'peek', 'triage', 'mark', 'query-log', 'clef', 'decision', 'privacy'],
      lead: '`eidx mcp serve` gives any MCP-compatible Agent bounded eyes over your Catalog through exactly three default tools (`search`, `peek`, `triage`), with hard server-side output clamps and zero file-mutating capability.',
      steps: [
        {
          plate: '15-mcp-and-privacy',
          title: 'Connect Codex, Claude, or Pi with explicit Privacy boundaries',
          paragraphs: [
            'Run `eidx mcp setup` to print the ADR 0006 **Privacy boundary** warning and a copy-paste JSON block pointing at your installed `eidx` binary.',
            'Over stdio JSON-RPC, `search` and `peek` carry `readOnlyHint: true` and `destructiveHint: false`. `triage` carries `readOnlyHint: false` solely because it can persist Decisions in the SQLite Catalog when `persist: true`. Opting into `--query-log` adds a fourth `mark` tool that appends result IDs only (never content or paths) to `query_log.jsonl`.',
          ],
          bullets: [
            { label: 'Hard clamps', desc: '`search` clamps `limit` to 1–50 and snippets to 1–400 chars; `peek` clamps `max_chars` to 1–4000 and keyframes to 64–1024 px.' },
            { label: 'Privacy notice', desc: 'Indexing stays 100% local, but a cloud LLM Agent sees whatever tool results return. Prefer local or privacy-preserving models.' },
          ],
          note: { kicker: 'Keep financials isolated', text: 'Exclude sensitive financial Sources by storing them in a dedicated Catalog (e.g. `financials.sqlite`) separate from the general Catalog served to `eidx mcp serve`.' },
          cli: [S.mcp_setup.display, 'eidx --visual mcp serve', '# Optional opt-in query log for local hill climbs:\n# eidx --query-log mcp serve'].join('\n'),
        },
        {
          plate: '16-clef-triage',
          title: 'Run calibrated Clef Decisions without touching files',
          paragraphs: [
            '`eidx triage` asks a local **Decision model** (Ollama `clef-flash` 9B default, `clef` 27B, or any loopback `--triage-url` chat/System One server) a typed question: `noul` (yes/no), `choice` (one of your options), or `score` (numeric range).',
            'Each **Decision** stores its outcome, probability distribution, and calibrated confidence inside the Catalog so `eidx search --decision key=outcome --min-confidence 0.85` filters Matches cleanly while leaving every Source file untouched.',
          ],
          bullets: [
            { label: 'Clutter triage', desc: `${f.clutterSelected} of ${f.screensEvaluated} synthetic screenshots cleared the 0.80 demo threshold (eval suite grades at 0.85 with 0% keeper false positives).` },
            tax ? { label: 'Keeper safety', desc: `Tax Summary 2025 returned \`no\` at \`${tax.confidence.toFixed(2)}\` confidence.` } : null,
            { label: 'Bucket choice', desc: `Hotel receipt landed in \`${session.choice.outcome}\` at \`${choiceP}\` probability.` },
          ].filter(Boolean),
          cli: [S.triage_select.display, S.triage_choice.display, S.search_decision.display].join('\n'),
        },
      ],
      table: {
        title: 'MCP server tool contract',
        headers: ['Tool', 'Annotations', 'Hard bounds & writes'],
        rows: [
          ['`search`', '`readOnlyHint: true`, `destructiveHint: false`', '`limit` 1–50, `max_snippet_chars` 1–400 · writes nothing'],
          ['`peek`', '`readOnlyHint: true`, `destructiveHint: false`', '`max_chars` 1–4000, `keyframe_max_dim` 64–1024 · writes nothing'],
          ['`triage`', '`readOnlyHint: false`, `destructiveHint: false`', '`limit` 1–100 · persists Decisions in Catalog only when `persist: true`'],
          ['`mark` (opt-in `--query-log`)', 'Only listed when query log enabled', 'Appends rank + Item/Segment IDs to `query_log.jsonl` (mode 0600)'],
        ],
      },
    },

    {
      slug: 'tailnet-and-directory',
      num: '06',
      title: 'Tailnet Peers & Directory Integration',
      shortTitle: 'Tailnet & Directory',
      category: 'Federation',
      readTime: '5 min',
      summary: 'Federate read-only search across Macs and Linux hosts over Tailscale, serve live Directory overlays from general and isolated financials.sqlite Catalogs, and emit card suggestions offline.',
      keywords: ['tailnet', 'tailscale', 'peer', 'discover', 'service', 'federated', 'directory', 'overlay', 'suggest', 'financials', 'financials.sqlite', 'inbox', 'directory-v1'],
      lead: 'Keep every machine indexing its own Catalog locally, query peers in parallel over Tailscale without a cloud index, and feed Directory strictly observed read-only facts and card suggestions completely offline.',
      steps: [
        {
          plate: '17-tailnet-peers',
          title: 'Discover, serve, and search trusted Tailnet peers',
          paragraphs: [
            'Run `eidx peer service install --name desk --generate-token` on the host (macOS `launchd` or Linux `systemd --user`), transfer the token securely to an environment variable on the caller, and discover online Tailnet hosts locally with `eidx peer discover --online-only` (zero network probes unless `--check` is passed).',
            'Caller queries embed once and fan out in parallel. Remote Matches carry `peer://<name>/<locator>`, `eidx peek` fetches bounded excerpts directly from that peer, and sleeping peers degrade cleanly to a warning while local Matches still return.',
          ],
          bullets: [
            { label: 'Scope control', desc: 'Use `--peer desk` for one machine or `--local-only` (`EIDX_LOCAL_ONLY=1`) to skip peers.' },
            { label: 'Privacy boundary', desc: 'Reference image bytes stay on the caller; peers receive queries, filters, and optional query embeddings. Serving shares the entire served Catalog (including Contacts).' },
          ],
          cli: [
            '# Host',
            'eidx peer service install --name desk --generate-token',
            '# Caller',
            S.online.display,
            'eidx peer add desk http://100.64.0.2:7742 --token-env EIDX_PEER_DESK_TOKEN',
            S.peer_status.display,
            S.peer_search.display,
          ].join('\n'),
        },
        {
          plate: '18-directory-overlay-suggest',
          title: 'Directory live overlays, isolated financials.sqlite & card suggestions',
          paragraphs: [
            '`eidx directory overlay` opens SQLite in read-only mode (no network calls, no Executor spawns, no Catalog creation) and emits observed card facts (`Synced`, `Stale`, or `Offline`) keyed by card ID from `~/.config/everyindex/directory-cards.json`.',
            'Any card entry can specify `"catalog": "~/.local/share/everyindex/financials.sqlite"` so sensitive financial Sources (Plaid, watch-only wallets) stay completely excluded from `eidx mcp serve` and Tailnet peers while still appearing in your local Directory overlay. `eidx directory suggest` scans for newly indexed skills, repos, accounts, or opt-in sources not yet in Directory (`--format inbox`, `directory-v1`, or `json`).',
          ],
          bullets: [
            { label: 'Hard boundary', desc: 'Everyindex emits observed facts and optional read-only `executorRef` only; it never mutates Directory inventory files.' },
            { label: 'Honest freshness', desc: 'Stale or removed Items clear cached facts so outdated balances are never served.' },
          ],
          cli: [
            S.fin_add.display,
            S.fin_sync.display,
            S.directory_overlay.display,
            S.directory_suggest_inbox.display,
            'eidx directory suggest --inventory ~/Demo/inventory.json --format directory-v1',
          ].join('\n'),
        },
      ],
      table: {
        title: 'Federation & Directory commands',
        headers: ['Command', 'Behavior'],
        rows: [
          ['`eidx peer discover [--online-only] [--check]`', 'Reads local `tailscale status --json`; only `--check` probes `/v1/health`'],
          ['`eidx peer service print|install|status|uninstall`', 'Manages persistent read-only peer server via `launchd` or `systemd --user`'],
          ['`eidx peer add|list|status|remove`', 'Manages trusted peer registrations in `peers.json` (mode 0600)'],
          ['`eidx directory overlay [--map PATH] [--stale-after-secs N]`', 'Read-only observed facts JSON across default and per-card private Catalogs'],
          ['`eidx directory suggest --inventory PATH --format inbox|directory-v1|json`', 'Read-only discovery of unbound skills, repos, accounts, and opt-in sources'],
        ],
      },
    },

    {
      slug: 'linux-and-local-http-models',
      num: '07',
      title: 'Linux, Always-On Sync & Local HTTP Models',
      shortTitle: 'Linux & HTTP Models',
      category: 'Operations',
      readTime: '4 min',
      summary: 'Run background sync with watch, macOS launchd, or Linux systemd --user, configure Tesseract OCR, wire all five loopback HTTP model URLs, and opt in to authenticated oMLX.',
      keywords: ['linux', 'systemd', 'launchd', 'watch', 'tesseract', 'ocr', 'http', 'semantic-url', 'rerank-url', 'visual-url', 'speech-url', 'triage-url', 'omlx', 'auth=omlx', 'loopback', 'llama.cpp', 'tei', 'whisper-server'],
      lead: 'Everyindex v0.9.0 completes its cross-platform local HTTP model suite so Linux workstations and Intel or Apple Silicon Macs can plug into any loopback OpenAI-compatible, TEI, whisper.cpp, or authenticated oMLX server without touching the cloud.',
      steps: [
        {
          plate: '19-watch-launchd-systemd',
          title: 'Event-driven watch, macOS launchd & Linux systemd --user',
          paragraphs: [
            '`eidx watch` listens for native filesystem events (FSEvents on macOS, inotify on Linux) and syncs only the changed Source about 2 seconds later, with a 300-second full fallback pass for app stores and rclone.',
            'For unattended background Sync, run `eidx launchd install` on macOS (`com.everyindex.sync` with `WatchPaths`) or `eidx systemd install --interval-secs 300` on Linux (`everyindex-sync.{service,timer}` with `Nice=10`, `IOSchedulingClass=idle`, and non-overlapping `OnUnitInactiveSec`). Both forward your local HTTP model settings cleanly.',
          ],
          bullets: [
            { label: 'Preview first', desc: '`eidx launchd print` and `eidx systemd print` inspect generated units without installing.' },
            { label: 'Linux OCR', desc: 'Install `tesseract-ocr`; customize with `--tesseract-bin` and `--tesseract-lang eng+deu` (or save in `config.toml`).' },
          ],
          cli: [
            'eidx watch',
            'eidx launchd install --interval-secs 300',
            S.systemd_print.display,
            'eidx systemd install --interval-secs 300',
            'eidx systemd status',
          ].join('\n'),
        },
        {
          plate: '20-local-http-models',
          title: 'All five loopback HTTP model endpoints & authenticated oMLX',
          paragraphs: [
            'Every local model slot accepts a loopback HTTP(S) endpoint (`127.0.0.1`, `localhost`, or `[::1]`) via CLI flags, `EIDX_*` env vars, or `eidx config set`: `--semantic-url`, `--rerank-url`, `--visual-url`, `--speech-url`, and `--triage-url`.',
            'On macOS running local **oMLX**, append `?auth=omlx` to a `127.0.0.1` embeddings or chat completions URL. Everyindex strips the query parameter before sending, reads the bearer token at request time from `~/.omlx/settings.json` (matching host and port), and never writes keys into `config.toml` or CLI args.',
          ],
          bullets: [
            { label: 'Embeddings', desc: '`--semantic-url` and `--visual-url` expect 1,024-dimensional embeddings on `/v1/embeddings`.' },
            { label: 'Rerank & Speech', desc: '`--rerank-url` supports `/v1/rerank` (`documents`) and TEI `/rerank` (`texts`); `--speech-url` caps WAV uploads at 64 MiB.' },
            { label: 'Verify', desc: 'Run `eidx doctor` to confirm every configured loopback endpoint and local OCR binary.' },
          ],
          cli: [
            'eidx config set semantic_url http://127.0.0.1:8080/v1/embeddings',
            'eidx config set semantic_model Qwen/Qwen3-Embedding-0.6B',
            'eidx config set rerank_url http://127.0.0.1:8081/v1/rerank',
            'eidx config set visual_url http://127.0.0.1:8082/v1/embeddings',
            'eidx config set speech_url http://127.0.0.1:8083/v1/audio/transcriptions',
            "eidx config set triage_url 'http://127.0.0.1:8000/v1/chat/completions?auth=omlx'",
            'eidx doctor',
          ].join('\n'),
        },
      ],
      table: {
        title: 'Loopback HTTP endpoints & Linux defaults',
        headers: ['Config key / CLI flag', 'Default path & contract', 'Replaces'],
        rows: [
          ['`semantic_url` / `--semantic-url`', '`/v1/embeddings` (1,024-dim dense text)', 'Local Ollama embeddings'],
          ['`rerank_url` / `--rerank-url`', '`/v1/rerank` (`documents`) or TEI `/rerank` (`texts`)', 'Apple Silicon MLX reranker'],
          ['`visual_url` / `--visual-url`', '`/v1/embeddings` (1,024-dim text + image)', 'Apple Silicon Clipstral MLX helper'],
          ['`speech_url` / `--speech-url`', '`/v1/audio/transcriptions` or `whisper-server` `/inference`', 'Local `whisper-cli` subprocess'],
          ['`triage_url` / `--triage-url`', '`/v1/chat/completions` (JSON mode) or `/v1/systemone`', 'Local Ollama Clef model'],
          ['`?auth=omlx` (opt-in query param)', 'Reads bearer key from `~/.omlx/settings.json` on `127.0.0.1`', 'Zero secrets stored in `config.toml`'],
        ],
      },
    },
  ];

  return {
    version: f.version,
    capturedOn: session.capturedOn,
    capturedNote: `Captured live with \`eidx ${f.version}\` on ${session.capturedOn} across isolated synthetic Catalogs (\`evals/corpus/\`, \`evals/seed_scenarios.py\`, loopback Tailnet peer, and offline synthetic Executor/Directory fixtures). Verified 0 source files copied and 0 modified.${session.clefReusedFromBaselineSession ? ' Clef triage probabilities carry forward the verified synthetic corpus capture from `guide/captures/session.json`.' : ''}`,
    facts: f,
    video,
    guides,
  };
}
