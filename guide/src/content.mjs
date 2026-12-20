// Session facts come from synthetic captures. The reranking defaults follow
// src/catalog/search/rerank.rs.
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
  const mb = (f.catalogBytes / (1024 * 1024)).toFixed(1);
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
    title: `Everyindex, Visually · v${f.version}`,
    shortTitle: `Visual Guide · v${f.version}`,
    subtitle: 'Find last week’s meeting, a reminder about taxes or a slide in a recording. Search 12 read-only sources across Mac and Linux.',
    audience: 'For people using macOS or Linux and their AI Agents',
    capturedOn: dates,
    capturedNote: `Captured with \`eidx ${f.version}\` on ${dates}. Two temporary Catalogs use the synthetic \`evals/corpus/\` and sample app data. Discovery uses a simulated Tailnet. Peer searches run on loopback.`,
    video,
    parts: [
      {
        nav: 'Connect',
        title: 'Connect & Index in Place',
        short: 'Guided setup, 12 Connectors and Markdown vaults',
        lead: 'Point `eidx` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside. Your files are never copied, moved, or modified.',
        steps: [
          {
            plate: '11-setup',
            title: 'Choose what to index',
            paragraphs: [
              'Install the prebuilt `eidx` for Apple Silicon or glibc Linux (x86_64 or arm64). On a Mac, you can also use `brew install eidx` after adding the Everyindex tap.',
              'Run `eidx setup` in a terminal. Pick Sources, review the plan and confirm. You can quit with `:q` or rerun the wizard to keep your registrations.',
            ],
            bullets: [
              { label: 'Preview', desc: '`--dry-run` checks local readiness without writes or network calls. Add `--json` for scripts.' },
              { label: '12 kinds', desc: 'Calendar, Reminders and Contacts each offer a live Mac connection or a portable export.' },
              { label: 'Opt in', desc: 'Sync, background services and MCP configuration start unchecked.' },
            ],
            cli: [
              '# Prebuilt release for macOS or Linux',
              'curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash',
              'export PATH="$HOME/.local/bin:$PATH"',
              S.setup_json.display, 'eidx setup',
            ].join('\n'),
          },
          {
            plate: '01-sources-and-sync',
            title: 'Register Sources, then sync',
            paragraphs: [
              '`eidx source add` registers a folder as a **Source**. Your files stay exactly where they are. The Catalog records where each **Item** lives and what it contains.',
              '`eidx sync` runs local **Interpreters** on new or changed Items. Version 0.6.0 upgrades cleanly to Catalog v7 and backfills verified Mail Message-IDs without re-running Interpreters on unchanged messages. Once up to date, unchanged Items are skipped.',
            ],
            bullets: [
              { label: 'First pass', desc: `${f.itemsIndexed} Items across ${f.sources} Sources in ${s1} s` },
              { label: 'Idle pass', desc: `${f.idleSkipped} skipped, updated=${f.idleUpdated}, in ${f.sync2Ms} ms` },
              { label: 'Your files', desc: filesLine },
            ],
            note: { kicker: 'More Sources', text: 'Alongside local folders, use `--kind icloud-drive` for iCloud Drive, `--kind apple-photos` for Apple Photos or `--kind rclone` for Google Drive.' },
            cli: [S.add_screens.display, S.sync1.display].join('\n'),
          },
          {
            plate: '09-mac-apps',
            title: 'Search inside five Mac apps',
            paragraphs: [
              'The `desk` Catalog has one synthetic Item per app. Sync and Peek left all five unchanged.',
              'Private SQLite snapshots keep live app databases free of locks from Everyindex. Recordings, bookmarks and Mail files are read in place.',
            ],
            bullets: [
              { label: 'Apple Notes', desc: 'Unlocked notes with `apple-notes` or `notes`.' },
              { label: 'Voice Memos', desc: 'Whisper transcripts with `apple-voice-memos` or `voicememos`.' },
              { label: 'Browser', desc: '11 browsers on Mac and Linux (Ardia, Safari, Firefox, Zen, Chrome, Arc, Brave, Edge, Vivaldi, Dia, Chromium).' },
              { label: 'Messages', desc: 'iMessage and SMS by day with `messages` or `imessage`.' },
              { label: 'Apple Mail', desc: 'Local `.eml` and `.emlx` files with verified Catalog v7 `Message-ID`s.' },
            ],
            note: { kicker: 'Mac permissions', text: 'If macOS blocks access, check System Settings > Privacy & Security > Full Disk Access for the app running `eidx`.' },
            cli: [
              '# Pick the apps to include, then run eidx sync',
              'eidx source add --kind apple-notes --name apple-notes',
              'eidx source add --kind apple-voice-memos --name memos',
              'eidx source add --kind browser --name web',
              'eidx source add --kind apple-messages --name messages',
              'eidx source add --kind apple-mail --name mail',
            ].join('\n'),
          },
          {
            plate: '13-markdown',
            title: 'Find a note by its alias',
            paragraphs: [
              'You remember “Pine Hideaway”. The file is called `trip.md`. Its frontmatter gives the cabin that alias, and the directions mention `[[Red Bridge]]`. Either phrase finds the note.',
              'Add an Obsidian vault like any other folder. Sync reads local `.md` and `.markdown` files automatically. Peek shows the original text first.',
            ],
            bullets: [
              { label: 'Frontmatter', desc: 'A flat YAML block supplies the title, aliases and tags.' },
              { label: 'Body', desc: 'Headings, inline tags and wiki-links become searchable. Links and embeds are never followed.' },
              { label: 'Fallback', desc: 'If metadata cannot be parsed, the plain text stays searchable.' },
            ],
            cli: ['eidx source add ~/Documents/Vault --name vault', S.vault_sync.display, S.vault_alias.display, S.vault_link.display, 'eidx peek ~/Documents/Vault/trip.md'].join('\n'),
          },
          {
            plate: '19-office-and-mail',
            title: 'Office docs, scanned PDFs and cross-platform Mail',
            paragraphs: [
              'Built-in Rust Interpreters read `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, `.epub`, `.rtf`, `.html`/`.htm`, `.mhtml`/`.mht`, and Safari `.webarchive` files directly. Image-only scanned PDFs fall back to bounded `pdftoppm` rendering and local OCR (Apple Vision on macOS, Tesseract on Linux).',
              'Mail indexes Apple Mail, Thunderbird, Maildir, and `.mbox` across macOS and Linux. Catalog v7 stores verified outer `Message-ID` headers in `mail_metadata` for `eidx peek` and MCP.',
            ],
            bullets: [
              { label: 'Bounded', desc: 'Single-pass ZIP/XML readers, streaming Mbox slices, and 20-page scanned-PDF OCR cap.' },
              { label: 'Linux OCR', desc: 'Bounded Tesseract CLI (`--tesseract-bin`, `--tesseract-lang`) across images, slides and scans.' },
              { label: 'Provenance', desc: 'Flattened headers prevent `Message-ID` spoofing; Thunderbird expunged mail is skipped.' },
            ],
            cli: ['eidx source add ~/Documents/Docs --name docs', S.docs_sync.display, S.docs_docx.display, S.docs_rtf.display, 'eidx source add --kind thunderbird', "eidx peek 'mail://<root>/msg/tickets.eml' --max-chars 200"].join('\n'),
          },
          {
            plate: '07-doctor-and-status',
            title: 'Check that your unified reranker is ready',
            paragraphs: [
              'On Apple Silicon, `eidx doctor` checks one unified multimodal reranker (`Qwen3-VL-Reranker-2B`, 1.8 GB). Search never downloads weights.',
              'Sync fetches it automatically the first time, or run `eidx fetch-rerank-model` up front. One model replaces the earlier three-model stack and saves 2.5 GB.',
            ],
            bullets: [
              { label: 'Unified model', desc: 'Look for `rerank_model` followed by `cached`. It scores text, screenshots, photos, and video frames.' },
              { label: 'Offline-safe', desc: 'If missing, search still runs cleanly and skips reranking until cached.' },
              { label: 'Status', desc: `The folder Catalog has ${f.sources} Sources, ${f.itemsIndexed} active Items and 0 stale Items.` },
            ],
            note: { kicker: 'Opting out', text: 'On sync and search, `--visual` enables Clipstral visual retrieval. Use `--no-rerank` or `EIDX_RERANK=0` to skip local reranking altogether.' },
            cli: ['eidx doctor', 'eidx fetch-rerank-model', S.doctor.display, S.status.display].join('\n'),
          },
        ],
        table: {
          title: 'Interpreters and the local reranker',
          headers: ['Local tool', 'Reads', 'Gives your Agent'],
          rows: [
            ['**Local OCR** (Apple Vision / Tesseract)', 'Images, scanned PDFs, and up to 3 frames per video Segment', 'Cross-platform text with repeated lines removed'],
            ['**Documents** (pure Rust + `pdftotext`)', 'PDFs, Office, ODF, `.epub`, `.rtf`, `.html`/`.mhtml`/`.webarchive`', 'Page, scanned-PDF OCR, Office/ODF, ebook, and web text'],
            ['**Semantic text** (Ollama or `--semantic-url`)', 'Stored text, OCR, PDFs, transcripts', 'Meaning-based text search via Ollama or local HTTP'],
            ['**Visual** (Clipstral MLX or `--visual-url`)', 'Images and 15 s video Segments', 'Visual meaning, so a scene query finds a picture with no words'],
            ['**Speech** (`whisper-cli` or `--speech-url`)', 'Speech in audio and video', 'Timestamped transcripts via CLI or local HTTP'],
            ['**Media facts** (`ffprobe` / EXIF / Photos)', 'Images, video, audio', 'Size, duration, sound, dates (`--after`/`--before`), and offline places (`--place`)'],
            ['**Unified multimodal reranker** (`arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit`)', 'Top 10 distinct text Items (Stage 1) + top 5 images/video frames (Stage 2)', 'Batched text-only pass (90/10) + joint `(image + OCR/transcript)` screenshots/video & 384 px photos (70/30)'],
            ['**Clef** via Ollama', 'Items you choose to triage', 'Calibrated Decisions (Part 2)'],
          ],
          foot: 'One local Apache-2.0 reranker (`1.8 GB`) runs on Apple Silicon and skips remote rclone Items to avoid downloads.',
        },
      },
      {
        nav: 'Search',
        title: 'Hybrid Search, Bounded Peek & Clef Triage',
        short: 'Calendar, Reminders, Raycast and Tailnet peers',
        lead: 'Start with a name, a phrase or a picture. **Search** returns compact **Matches** for you or your Agent. **Peek** shows an excerpt or frame. **Triage** adds Decisions you can filter by.',
        steps: [
          {
            plate: '12-contacts',
            title: 'Find Sarah’s directions',
            paragraphs: [
              'Messages recorded a number. Mail recorded an address. Sarah Chen’s vCard connects both to her name and nickname, Sal.',
              'On a Mac, omit the path to sync live Contacts through `Contacts.framework`. A `.vcf` file or folder works on macOS and Linux. Each machine resolves names at search time. Sync only `people` after changing a contact.',
            ],
            bullets: [
              { label: '--with', desc: 'Includes senders, recipients and chat members, even silent ones.' },
              { label: '--from', desc: 'Requires a sender. Messages returns the whole UTC chat day, including other people’s words.' },
              { label: 'By app', desc: 'Repeat `--source-kind` to include multiple kinds. Use `--source` to select a named Source.' },
            ],
            note: { kicker: 'Privacy', text: 'Contacts is a separate opt-in. Trusted peers can search any directory you add.' },
            cli: ['# Live alternative on macOS: eidx source add --kind contacts --name people', 'eidx source add --kind contacts ~/Documents/people.vcf --name people', S.contacts_sync.display, S.people_search.display, S.with_search.display, S.from_search.display].join('\n'),
          },
          {
            plate: '16-calendar-reminders',
            title: 'Where did we meet last week?',
            paragraphs: [
              'The invitation lists an email address. Contacts connects it to Sarah. “Meetings with Sarah last week” finds Red Bridge Café, even though her name never appears in the event.',
              'Choose Apple Calendar and Apple Reminders separately in `eidx setup`. Live Sync uses EventKit on macOS and needs Full Access for each app. On Mac or Linux, use separate `.ics` exports.',
            ],
            bullets: [
              { label: 'Calendar', desc: 'Use `VEVENT` entries. Filter by organizer with `--from`, by any participant with `--with` or by location with `--place`.' },
              { label: 'Reminders', desc: 'Use `VTODO` entries. “In my reminders about taxes” finds the task. Date filters use its due date, then completion time.' },
            ],
            note: { kicker: 'Read-only', text: 'Sync leaves the originals intact. Serving the Catalog makes events and tasks searchable by trusted peers.' },
            cli: [
              '# Omit each path on a Mac to use live data',
              'eidx source add --kind calendar ~/Documents/events.ics --name events',
              'eidx source add --kind reminders ~/Documents/tasks.ics --name tasks',
              S.calendar_sync.display, S.reminders_sync.display,
              S.calendar_search.display, S.place_search.display, S.reminders_search.display,
            ].join('\n'),
          },
          {
            plate: '14-quick-search',
            title: 'Search from Raycast',
            paragraphs: [
              'On a Mac with Node.js 22.22.2 or newer, run `npm ci` and `npm run dev` in `extensions/raycast`. Run **Search Everyindex**, type a phrase or inline filters like `from:Sarah`, `after:"last week"`, or `format:docx`, and optionally pick a Source kind.',
              'Press **Return** to inspect a bounded excerpt. Active Mail Peeks with verified `message_id` provenance expose **Open in Mail** and **Copy URL** (`message://...`), complete Browser Peeks verify URLs against the locator digest, and video/audio Segments offer **Copy Timestamp**.',
            ],
            bullets: [
              { label: 'Deep links', desc: 'Open in Mail, Open URL in Browser, Copy URL (Command-Shift-U) and local macOS app actions require an explicit action.' },
              { label: 'Opt-in MLX', desc: 'Enable Semantic Search, Warm MLX Reranking (~34 ms warm) or Visual Search (~18 ms warm) in preferences. Query logging stays off.' },
              { label: 'Tailnet', desc: 'Enable Tailnet Peers to include `desk` as shown. Remote peer matches suppress local app deep links.' },
            ],
            cli: ['# From the checkout with Raycast and Node.js 22.22.2 or newer', 'cd extensions/raycast', 'npm ci', 'npm run dev'].join('\n'),
          },
          {
            plate: '02-hybrid-search',
            title: 'How local reranking works',
            paragraphs: [
              '`eidx search` runs one `Plan -> Retrieve -> Rank` pipeline over words, meaning and Clipstral Matches.',
              '**Stage 1** scores text in the top 10 distinct Items with `Qwen3-VL-Reranker-2B` (repeated video Segments count once).',
              '**Stage 2** uses the same model on visual top-5 results: joint `(image + OCR)` screenshots, `(frame + transcript)` videos, and `384 px` photos.',
            ],
            bullets: [
              { label: 'Visual', desc: 'Clipstral finds the lighthouse by scene' },
              { label: 'Speech', desc: 'Whisper locates the spoken phrase' },
              lookAlike ? { label: 'Look-alike', desc: `\`--image\` ranks ${lookAlike[2]} closest at ${lookAlike[1]}` } : null,
            ].filter(Boolean),
            note: { kicker: 'One model, 2.5 GB lighter', text: 'Shared confidence skips Stage 2 on clear winners, and Apple Photos JPEG previews load in place.' },
            cli: [S.search_text.display, S.search_image.display].join('\n'),
          },
          {
            plate: '17-warm-helpers',
            title: 'Keep local models ready',
            paragraphs: [
              'On Apple Silicon, Clipstral and Qwen3-VL-Reranker load on demand. Later searches can reuse each model over a Unix socket accessible only to your account.',
              'In Apple Silicon benchmarks, warm visual search took **17.8 ms** and warm reranked search took **34.0 ms**. Reusing the models was **34× to 46× faster** than starting a fresh helper per search.',
            ],
            bullets: [
              { label: 'Inspect', desc: '`eidx helper status` lists loaded models and readiness without starting a helper.' },
              { label: 'Release', desc: 'Each helper exits after five idle minutes. Run `eidx helper stop` to free the memory sooner.' },
              { label: 'Opt out', desc: 'Set `EIDX_WARM_HELPER=0` to run each command in a fresh process.' },
            ],
            cli: [S.search_visual.display, S.helper_status.display, S.helper_stop.display, S.helper_idle.display].join('\n'),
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
            plate: '18-peer-discovery',
            title: 'Discover your Tailnet in one step',
            paragraphs: [
              'Run `eidx peer discover` on the laptop. It reads local `tailscale status --json` and your peer list. By default it sends no probes and registers nothing.',
              'In `eidx setup`, choose to connect to other machines. Pick an online host or enter a URL manually. Supply the token variable name and review the plan.',
            ],
            bullets: [
              { label: 'Online only', desc: '`--online-only` hides the offline studio machine. An online host may still need the Everyindex service.' },
              { label: 'Probe', desc: '`--check` explicitly contacts online machines, including unregistered ones, to check service health.' },
              { label: 'Connect', desc: 'After setting up the host, use the suggested `peer add` command or confirm your choices in setup.' },
            ],
            note: { kicker: 'Private output', text: 'These machines are fictional. Your results include private names and addresses.' },
            cli: [S.discover.display, S.online.display, '# Optional health probes: eidx peer discover --check', 'eidx setup'].join('\n'),
          },
          {
            plate: '15-peer-service',
            title: 'Keep a peer available at login',
            paragraphs: [
              'Sync the host and connect Tailscale. Preview the service with `eidx peer service print --name desk`. Macs use launchd and Linux uses `systemd --user`.',
              'Run `eidx peer service install --name desk --generate-token`. Transfer the token securely. Set `DESK_TOKEN` on the laptop and register the host with `eidx peer add`.',
            ],
            bullets: [
              { label: 'Host', desc: '`eidx peer service status` checks the service. Run Sync separately to keep results fresh.' },
              { label: 'Caller', desc: '`eidx peer status` checks the connection. “Recent emails” sorts across machines by date.' },
              { label: 'Remove', desc: '`eidx peer service uninstall` stops the service and keeps the token and Catalog.' },
            ],
            note: { kicker: 'Trust', text: 'Peers can search the whole Catalog, including Contacts. This demo uses authenticated loopback.' },
            cli: ['# Host', S.service.display, 'eidx peer service install --name desk --generate-token', 'eidx peer service status', '# Caller, with DESK_TOKEN set and the example IP replaced', 'eidx peer add desk http://100.90.80.70:7742 --token-env DESK_TOKEN', 'eidx peer status', S.peer_recent.display].join('\n'),
          },
          {
            plate: '10-tailnet',
            title: 'Search across your Tailnet',
            paragraphs: [
              'One query finds a local slide and a note on `desk`. Each Mac or Linux peer keeps its own Catalog. No cloud index is needed.',
              'The caller embeds text or a reference image once. Peers search compatible semantic and visual embeddings. The original image stays on the caller, which can rerank the combined Matches on Apple Silicon.',
            ],
            bullets: [
              { label: 'Search', desc: 'Parallel by default. Use `--peer desk` for one peer or `--local-only` to skip peers.' },
              { label: 'Peek', desc: 'Keep the full `peer://<name>/<locator>` and Segment suffix. That peer returns a bounded excerpt, keyframe or transcript.' },
              { label: 'Offline', desc: 'A sleeping peer triggers a warning. Other Matches still appear.' },
            ],
            note: { kicker: 'Privacy boundary', text: 'Tailscale encrypts traffic. Peers see queries, filters and optional embeddings. Reranking can request short passages and JPEG previews.' },
            cli: [
              'eidx --visual search "coastal lighthouse"',
              'eidx --visual search --image ./sample.jpg --peer desk',
              'eidx search "ledger 7742"',
              'eidx search "ledger 7742" --peer desk',
              'eidx search "ledger 7742" --local-only',
              '# Paste the exact locator from a Match',
              "# eidx peek 'peer://desk/<locator>' --max-chars 120",
              '# To disconnect later: eidx peer remove desk',
            ].join('\n'),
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
          foot: 'Use `eidx peer list` to see registered machines, `eidx peer status` to check availability and `eidx peer remove desk` to forget a peer. Remote Matches carry the peer name. Reference image bytes and Triage stay local.',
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
              'On macOS, `eidx watch` listens for filesystem events (FSEvents) and syncs only the changed Source about 2 s later. A full pass every 300 s covers app Sources and rclone.',
              'Here it runs in the background while a screenshot is copied in. `--max-runs` bounds the loop, `--debounce-ms` tunes the quiet period, and `--poll --interval-secs N` keeps the old timed loop.',
              '`eidx launchd install` (macOS) writes a LaunchAgent (`WatchPaths` + 300 s fallback); `eidx systemd install` (Linux) writes `everyindex-sync.{service,timer}`. Both support `print`, `--no-load`, `status`, and `uninstall`.',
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
              `\`eidx mcp serve\` speaks standard MCP over stdio and lists ${tools.length} tools by default: ${tools.map((t) => `\`${t}\``).join(', ')}. None can move, rename, delete, or write a Source file. \`triage\` only stores Decisions in the Catalog.`,
            ],
            bullets: [
              { label: 'Read-only', desc: '`search` and `peek` carry `readOnlyHint: true`' },
              { label: 'Query log', desc: 'Opt in with `--query-log` to add `mark`. Local hill-climb replay preserves people, Source and date filters from `query_log.jsonl`.' },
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
            ['`eidx launchd` / `eidx systemd`', 'Background Sync via macOS LaunchAgent or Linux `systemd --user` timer (`print`, `install`, `status`, `uninstall`).'],
            ['`eidx source exclude <NAME>`', 'Add, remove, or clear per-Source `--exclude` globs (alongside `.eidxignore` and automatic cache skips).'],
            ['`eidx doctor`, `eidx status`', 'Environment and Catalog health, then totals per Source. Both read-only.'],
            ['`eidx source remove <NAME>`', 'Drops a Source from the Catalog. Files on disk stay.'],
            ['`eidx compact`, `eidx completions <shell>`', 'Reclaim Catalog space, or print a shell completion script'],
            ['`eidx mcp setup`', 'The Privacy boundary warning plus a copy-paste client config'],
            ['`eidx mcp serve`', 'Search, Peek and Triage by default. The opt-in Query log adds mark.'],
            ['**Source Items**', 'Indexed in place. Never copied, moved, renamed, or modified.'],
            ['**Privacy boundary**', 'Indexing stays local. Enabled peers receive text queries and filters. Agent providers see tool results.'],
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
      { tag: 'Across machines', sub: 'Tailnet', text: 'Search for ledger 7742 here and on my registered peers. Peek at the note on desk and tell me what the ledger paid for.' },
      { tag: 'By name', sub: 'Contacts', text: 'Find meetings with Sarah last week. Peek at the invitation and tell me where we met.' },
    ],
    closing: {
      eyebrow: 'Everyindex',
      title: 'What will you find first?',
      command: 'eidx setup',
    },
  };
}
