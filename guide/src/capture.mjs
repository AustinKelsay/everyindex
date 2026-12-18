// Runs the real ./target/release/eidx binary against a throwaway copy of the
// committed synthetic evals/corpus/ inside a temp HOME, then scrubs every
// captured line to clean display paths. Nothing here reads or touches the
// Owner's real Catalog, ~/.local/share/, Desktop, Downloads, or Pictures.
//
// Model inputs live outside ~/.local/share so the real data dir is never read:
//   Whisper GGML model  EIDX_GUIDE_WHISPER_MODEL or ~/.cache/eidx-guide/whisper/ggml-large-v3-turbo-q5_0.bin
//   uv cache + Pythons  ~/.cache/eidx-guide/uv-cache and ~/.cache/eidx-guide/uv-python, so the
//                       Clipstral helper's PEP 723 script env never runs a Python from ~/.local/share
import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const NNBSP = ' ';
const CLUTTER_Q = 'Is this temporary throwaway clutter safe to ignore?';
const WHISPER_NAME = 'ggml-large-v3-turbo-q5_0.bin';

// Corpus folder -> fake-home folder + Source name.
const LAYOUT = [
  { from: 'screenshots', to: 'Desktop/Screens', name: 'screens' },
  { from: 'docs', to: 'Documents/Notes', name: 'notes' },
  { from: 'media', to: 'Movies/Recordings', name: 'recordings' },
  { from: 'photos', to: 'Pictures/Art', name: 'art' },
];

function walk(dir) {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...walk(p));
    else out.push(p);
  }
  return out;
}

const sha1 = (f) => crypto.createHash('sha1').update(fs.readFileSync(f)).digest('hex');

function fingerprint(H) {
  const map = {};
  for (const l of LAYOUT) {
    for (const f of walk(path.join(H, l.to))) {
      const st = fs.statSync(f);
      map[path.relative(H, f)] = `${sha1(f)}:${st.mtimeMs}`;
    }
  }
  return map;
}

// Tiny shell-word parser so the displayed command IS the executed command.
function parseCommand(display, H) {
  const src = display.replace(/\\\n\s*/g, ' ');
  const argv = [];
  let cur = '';
  let started = false;
  let quote = null;
  for (let i = 0; i < src.length; i++) {
    const c = src[i];
    if (quote) {
      if (c === quote) quote = null;
      else cur += c;
      continue;
    }
    if (c === '"' || c === "'") { quote = c; started = true; continue; }
    if (/\s/.test(c)) {
      if (started) { argv.push(cur); cur = ''; started = false; }
      continue;
    }
    if (!started && c === '~' && src[i + 1] === '/') { cur += H; started = true; continue; }
    cur += c;
    started = true;
  }
  if (quote) throw new Error(`unterminated quote in: ${display}`);
  if (started) argv.push(cur);
  return argv;
}

// Pre-builds the Clipstral helper's pinned project environment in the private uv
// cache, so the first `eidx --visual` call prints no uv install chatter and never
// reuses a cached env whose interpreter lives under ~/.local/share/uv.
function ensureClipstralEnv(repo, uvEnv) {
  const env = { ...process.env, ...uvEnv };
  const r = spawnSync('uv', ['sync', '-q', '--frozen', '--project', path.join(repo, 'helpers/clipstral')], { env, encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`[capture] uv sync --frozen --project failed: ${r.stderr}`);
}

// These examples also work on a media-only Catalog with no model downloads.
export function captureSearchExamples({ run, json, steps, scrub, outDir }) {
  // Show the unified reranker cache check, including its fetch hint on a fresh install.
  run('doctor', 'eidx doctor | grep rerank', { shell: true });
  if (!steps.doctor.out.includes('rerank_model')) throw new Error('[capture] missing unified reranker check');

  // Keep this example lexical so the Segment itself must contain the slide text.
  run('search_ocr', 'eidx --no-semantic --no-rerank search "ledger 7742" --kind video --limit 2');
  const segLoc = '~/Movies/Recordings/product_demo_clip.mp4#0-15000';
  if (!steps.search_ocr.out.includes(segLoc)) throw new Error('[capture] late slide missing from the first Segment');

  run('peek_keyframe', `eidx peek ${segLoc} --keyframe`);
  const kf = json('peek_keyframe_json', `eidx --json peek ${segLoc} --keyframe`);
  if (!kf.excerpts.some((e) => e.kind === 'ocr' && /LEDGER 7742/i.test(e.text))) {
    throw new Error('[capture] first Segment OCR missed the ledger at 12 s');
  }
  fs.writeFileSync(path.join(outDir, 'keyframe.jpg'), Buffer.from(kf.keyframe.data_base64, 'base64'));
  return { ...kf.keyframe, data_base64: undefined, locator: scrub(kf.segment.timestamp_locator) };
}

// The second Catalog is made entirely from fixtures. Explicit roots keep the
// demo independent of app discovery, permissions and any live browser profile.
async function captureMacAndPeer({ H, repo, env, run, steps, whisperFlag }) {
  const root = path.join(H, 'Demo/Apps');
  const kinds = {
    notes: 'apple-notes', memos: 'apple-voice-memos', web: 'browser',
    messages: 'apple-messages', mail: 'apple-mail',
  };
  for (const name of Object.keys(kinds)) fs.mkdirSync(path.join(root, name), { recursive: true });
  function fixture(file, sql) {
    const r = spawnSync('sqlite3', ['-init', '/dev/null', path.join(root, file), sql], { env, encoding: 'utf8' });
    if (r.status !== 0) throw new Error(`[capture] sqlite fixture ${file}: ${r.stderr}`);
  }
  fixture('notes/NoteStore.sqlite', `
    CREATE TABLE ZICCLOUDSYNCINGOBJECT(Z_PK INTEGER PRIMARY KEY, ZIDENTIFIER, ZTITLE1, ZSNIPPET);
    INSERT INTO ZICCLOUDSYNCINGOBJECT VALUES(1, 'trip', 'Oregon trip', 'Ledger 7742 covers the lighthouse tickets.');`);
  fixture('messages/chat.db', `
    CREATE TABLE chat(display_name,chat_identifier);
    CREATE TABLE chat_message_join(chat_id,message_id);
    CREATE TABLE handle(id);
    CREATE TABLE message(date INTEGER, text, handle_id, is_from_me);
    INSERT INTO handle VALUES('+15550100123');
    INSERT INTO chat VALUES('Coast crew','trip');
    INSERT INTO chat_message_join VALUES(1,1);
    INSERT INTO message VALUES(unixepoch('now','start of month','-15 days')-978307200,
      'The cabin is just past the red bridge.',1,0);`);
  fs.writeFileSync(path.join(root, 'web/Bookmarks'), JSON.stringify({
    roots: { bar: { name: 'Trips', children: [{ type: 'url', name: 'Lighthouse trail', url: 'https://example.org/trail' }] } },
  }));
  fs.writeFileSync(path.join(root, 'mail/tickets.eml'),
    'From: trips@example.org\r\nMessage-ID: <cabin-42@example.org>\r\nSubject: Cabin reservation\r\n\r\nYour cabin is booked for Friday.\r\n');
  fs.writeFileSync(path.join(root, 'people.vcf'), [
    'BEGIN:VCARD', 'VERSION:3.0', 'UID:demo', 'FN:Sarah Chen', 'NICKNAME:Sal',
    'EMAIL:trips@example.org', 'TEL:+1 (555) 010-0123', 'END:VCARD', '',
  ].join('\r\n'));
  // Thursday in the preceding ISO week, independent of the host timezone.
  const thursday = new Date();
  thursday.setUTCDate(thursday.getUTCDate() - (thursday.getUTCDay() + 6) % 7 - 4);
  const date = thursday.toISOString().slice(0, 10).replaceAll('-', '');
  function calendarFile(name, lines) {
    fs.writeFileSync(path.join(root, name), [
      'BEGIN:VCALENDAR', 'VERSION:2.0', ...lines, 'END:VCALENDAR', '',
    ].join('\r\n'));
  }
  calendarFile('events.ics', [
    'BEGIN:VEVENT', 'UID:cabin', `DTSTART:${date}T100000Z`, 'SUMMARY:Cabin plans',
    'LOCATION:Red Bridge Café', 'ORGANIZER:mailto:host@example.org',
    'ATTENDEE:mailto:trips@example.org', 'END:VEVENT',
  ]);
  calendarFile('tasks.ics', [
    'BEGIN:VTODO', 'UID:taxes', 'SUMMARY:File quarterly taxes',
    'DESCRIPTION:Check the receipts folder.', 'STATUS:NEEDS-ACTION', 'END:VTODO',
  ]);
  fs.mkdirSync(path.join(root, 'Vault'));
  fs.writeFileSync(path.join(root, 'Vault/trip.md'), [
    '---', 'title: Cabin weekend', 'aliases: [Pine Hideaway]', 'tags: [cabin, travel]',
    '---', '## Directions', 'Turn left after [[Red Bridge]].', '',
  ].join('\n'));
  fs.mkdirSync(path.join(root, 'Docs'));
  // Minimal valid OOXML .docx (built via Python stdlib zipfile) plus an .rtf note.
  const docxPath = path.join(root, 'Docs/itinerary.docx');
  const mkDocx = spawnSync('python3', ['-c', `
import sys, zipfile
with zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED) as z:
  z.writestr('[Content_Types].xml', '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
  z.writestr('_rels/.rels', '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>')
  z.writestr('word/document.xml', '<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Cabin weekend itinerary: Friday 15:30 ferry schedule to Red Bridge.</w:t></w:r></w:p></w:body></w:document>')
`, docxPath], { env, encoding: 'utf8' });
  if (mkDocx.status !== 0) throw new Error(`[capture] docx fixture: ${mkDocx.stderr}`);
  fs.writeFileSync(path.join(root, 'Docs/packing.rtf'),
    '{\\rtf1\\ansi\\deff0 Bring rain jackets and headlamps for Red Bridge trail.}\n');
  // The corpus export is audio-only AAC in an MP4 container.
  const memo = path.join(root, 'memos/Travel.m4a');
  const yesterday = new Date();
  yesterday.setUTCDate(yesterday.getUTCDate() - 1);
  yesterday.setUTCHours(12, 0, 0, 0);
  // Search prefers the embedded recording date over the file modification time.
  const remux = spawnSync('ffmpeg', [
    '-v', 'error', '-i', path.join(repo, 'evals/corpus/media/telegram_voice_export.mp4'),
    '-c', 'copy', '-metadata', `creation_time=${yesterday.toISOString()}`, memo,
  ], { env, encoding: 'utf8' });
  if (remux.status !== 0) throw new Error(`[capture] Voice Memo fixture: ${remux.stderr}`);
  const snapshot = () => walk(root).map(f => [f, sha1(f), fs.statSync(f).mtimeMs]);
  const before = snapshot();
  const catalog = path.join(H, 'Demo/desk.sqlite');
  const token = crypto.randomBytes(32).toString('hex');
  const desk = { ...env, EIDX_CATALOG: catalog, EIDX_PEER_TOKEN: token };
  for (const [name, kind] of Object.entries(kinds)) {
    run('app_' + name, `eidx source add --kind ${kind} ~/Demo/Apps/${name} --name ${name}`, { env: desk });
  }
  run('app_list', 'eidx source list', { env: desk });
  run('app_sync', `eidx --no-semantic --no-rerank${whisperFlag} sync`, { env: desk });
  if (steps.app_sync.out.match(/indexed=1,.*errors=0/g)?.length !== Object.keys(kinds).length) {
    throw new Error(`[capture] expected one Item per Mac app: ${steps.app_sync.out}`);
  }

  // Match the Raycast extension’s lightweight search settings.
  const settings = { EIDX_RERANK: '0', EIDX_SEMANTIC: '0', EIDX_QUERY_LOG: '0' };
  const quick = { ...desk, ...settings };
  const expectStep = (key, command, expected, context = quick) => {
    run(key, command, { env: context });
    if (!steps[key].out.includes(expected)) throw new Error(`[capture] ${key} missing ${expected}: ${steps[key].out}`);
  };
  expectStep('app_search', 'eidx search "cabin" --source-kind messages', 'red bridge');
  const question = 'messages with Sarah about the cabin last month';
  const ask = `eidx search "${question}"`;
  const beforeContacts = run('before_contacts', ask, { env: quick, hidden: true });
  if (beforeContacts.includes('red bridge')) throw new Error('[capture] unexpected name before Contacts');
  const meeting = 'meetings with Sarah last week';
  const findMeeting = `eidx search "${meeting}"`;
  run('calendar_add', 'eidx source add --kind calendar ~/Demo/Apps/events.ics --name events', { env: quick });
  expectStep('calendar_sync', 'eidx sync --source events', 'indexed=1');
  expectStep('place_search', 'eidx search --source-kind calendar --place "Red Bridge"', 'calendar://');
  if (run('before_directory', findMeeting, { env: quick, hidden: true }).includes('calendar://')) {
    throw new Error('[capture] attendee resolved without Contacts');
  }
  run('reminders_add', 'eidx source add --kind reminders ~/Demo/Apps/tasks.ics --name tasks', { env: quick });
  expectStep('reminders_sync', 'eidx sync --source tasks', 'indexed=1');
  expectStep('reminders_search', 'eidx search "in my reminders about taxes"', 'File quarterly taxes Status: open');
  run('contacts_add', 'eidx source add --kind contacts ~/Demo/Apps/people.vcf --name people', { env: quick });
  expectStep('contacts_sync', 'eidx sync --source people', 'indexed=1');
  expectStep('contacts_search', 'eidx search Sarah --source-kind contacts', 'Sarah Chen');
  // Date listings show media facts. Peek at that exact Match for the title.
  expectStep('calendar_search', findMeeting, 'Red Bridge Café');
  const event = steps.calendar_search.out.match(/calendar:\/\/\S+/)?.[0];
  if (!event) throw new Error('[capture] missing Calendar locator');
  expectStep('calendar_peek', `eidx peek '${event}' --max-chars 280`, 'Cabin plans');
  expectStep('people_search', ask, 'red bridge');
  expectStep('with_search', 'eidx search cabin --source-kind messages --with Sarah', 'red bridge');
  expectStep('from_search', 'eidx search --source-kind mail --from Sal', 'Cabin reservation');
  expectStep('mail_search', 'eidx search "in my emails about the cabin"', 'Cabin reservation');
  const mailLoc = steps.mail_search.out.match(/mail:\/\/\S+/)?.[0];
  if (!mailLoc) throw new Error('[capture] missing Mail locator');
  expectStep('mail_peek', `eidx peek '${mailLoc}' --max-chars 200`, 'message_id: <cabin-42@example.org>');
  expectStep('recent_search', 'eidx search "recent emails"', 'Cabin reservation');

  expectStep('memo_search', 'eidx search "voice memo from yesterday"', 'Travel.m4a');
  run('docs_add', 'eidx source add ~/Demo/Apps/Docs --name docs', { env: quick });
  expectStep('docs_sync', 'eidx sync --source docs', 'indexed=2');
  expectStep('docs_docx', 'eidx search "ferry schedule" --format docx --source docs', 'itinerary.docx');
  expectStep('docs_rtf', 'eidx search "headlamps" --format rtf --source docs', 'packing.rtf');
  run('vault_add', 'eidx source add ~/Demo/Apps/Vault --name vault', { env: quick });
  expectStep('vault_sync', 'eidx sync --source vault', 'indexed=1');
  expectStep('vault_alias', 'eidx search "Pine Hideaway" --source vault', 'trip.md');
  expectStep('vault_link', 'eidx search "Red Bridge" --source vault', 'trip.md');
  expectStep('vault_peek', 'eidx peek ~/Demo/Apps/Vault/trip.md', '--- markdown');
  const fields = steps.vault_peek.out.split('--- markdown').at(-1).split('\n');
  for (const field of ['# Cabin weekend', '= Pine Hideaway', '#cabin', '## Directions', '[[Red Bridge]]']) {
    if (!fields.includes(field)) throw new Error(`[capture] missing Markdown field ${field}`);
  }
  // Preview the service without touching the system service manager.
  expectStep('service', 'eidx peer service print --name desk', 'KeepAlive');

  // Exercise the real protocol with a temporary token on an OS-assigned
  // loopback port. Never ask Tailscale for an address or contact a real peer.
  const server = spawn(path.join(H, '.local/bin/eidx'), ['peer', 'serve', '--name', 'desk', '--bind', '127.0.0.1:0'],
    { env: desk, stdio: ['ignore', 'ignore', 'pipe'] });
  const stopped = new Promise(resolve => server.once('close', resolve));
  try {
    const address = await new Promise((resolve, reject) => {
      let log = '';
      server.on('error', reject);
      server.once('exit', () => reject(new Error('[capture] loopback server exited before startup')));
      server.stderr.on('data', chunk => {
        log += chunk;
        const match = log.match(/Serving read-only on (127\.0\.0\.1:\d+) /);
        if (match) resolve(match[1]);
      });
    });
    const laptop = { ...env, EIDX_GUIDE_DESK_TOKEN: token };
    const query = 'eidx --no-semantic --no-rerank search "ledger 7742" --max-snippet-chars 72';
    run('peer_add', `eidx peer add desk http://${address} --token-env EIDX_GUIDE_DESK_TOKEN`, { env: laptop });
    run('peer_list', 'eidx peer list', { env: laptop });
    run('peer_status', 'eidx peer status', { env: laptop });
    const raycast = { ...laptop, ...settings };
    expectStep('raycast', `eidx --json search -- "${meeting}"`, 'Red Bridge Café', raycast);
    const hit = JSON.parse(steps.raycast.out).matches[0];
    if (hit.peer !== 'desk' || !hit.locator.startsWith('peer://desk/calendar://')) throw new Error('[capture] missing remote event');
    expectStep('peer_recent', 'eidx search "recent emails"', 'peer://desk/', raycast);
    run('peer_search', query + ' --limit 3', { env: laptop });
    const locator = steps.peer_search.out.match(/peer:\/\/desk\/notes:\/\/\S+/)?.[0];
    if (!locator || !steps.peer_search.out.includes('(recordings:ocr)')) throw new Error('[capture] missing local or remote Match');
    run('peer_peek', `eidx peek '${locator}' --max-chars 120`, { env: laptop });
    if (!steps.peer_peek.out.includes('lighthouse tickets')) throw new Error('[capture] missing remote excerpt');
    const remote = run('peer_only', query + ' --peer desk', { env: laptop, hidden: true });
    const local = run('local_only', query + ' --local-only', { env: laptop, hidden: true });
    if (!remote.includes(locator) || remote.includes('(recordings:ocr)') || local.includes('peer://') || !local.includes('(recordings:ocr)')) {
      throw new Error('[capture] incorrect peer selection');
    }
    server.kill('SIGINT');
    await stopped;
    run('peer_offline', query + ' --limit 1', { env: laptop });
    if (!steps.peer_offline.out.includes('warning: peer desk') || !steps.peer_offline.out.includes('(recordings:ocr)')) {
      throw new Error('[capture] missing offline warning or local Match');
    }
    run('peer_remove', 'eidx peer remove desk');
    if (JSON.stringify(snapshot()) !== JSON.stringify(before)) throw new Error('[capture] changed Mac fixtures');
  } finally {
    if (server.exitCode === null && server.signalCode === null) server.kill();
    await stopped;
  }
}

export async function runCapture({ repo, outDir }) {
  const EIDX = path.join(repo, 'target/release/eidx');
  if (!fs.existsSync(EIDX)) throw new Error('Missing target/release/eidx; run: cargo build --release --bin eidx');
  const RH = os.homedir();
  const cacheRoot = path.join(RH, '.cache/eidx-guide');
  const whisperReal = process.env.EIDX_GUIDE_WHISPER_MODEL || path.join(cacheRoot, 'whisper', WHISPER_NAME);
  if (whisperReal.startsWith(path.join(RH, '.local/share'))) throw new Error('[capture] refuse to read models from ~/.local/share');
  const hasWhisper = fs.existsSync(whisperReal);
  const clefModel = process.env.EIDX_GUIDE_CLEF_MODEL || 'clef';
  const uvEnv = {
    UV_CACHE_DIR: path.join(cacheRoot, 'uv-cache'),
    UV_PYTHON_INSTALL_DIR: path.join(cacheRoot, 'uv-python'),
    UV_PYTHON_PREFERENCE: 'only-managed',
    UV_PYTHON: '3.14',
    HF_HOME: process.env.HF_HOME || path.join(RH, '.cache/huggingface'),
  };
  ensureClipstralEnv(repo, uvEnv);

  const T = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'eidx-guide-')));
  const H = path.join(T, 'home');
  // Keep Unix socket paths short. Never inspect or stop the Owner's helpers.
  const helperDir = fs.mkdtempSync('/tmp/eidx-guide-');

  const scrub = (s) => {
    let t = String(s);
    for (const [from, to] of [
      [helperDir, '~/Demo/helpers'],
      [H, '~'],
      [H.replace(/^\/private/, ''), '~'],
      [T, '~/Demo'],
      [T.replace(/^\/private/, ''), '~/Demo'],
      [repo, '/workspace/everyindex'],
      [RH, '~'],
    ]) t = t.split(from).join(to);
    // Give the throwaway Catalog a distinct display path in status, compact and the plist.
    t = t.replaceAll('~/.local/share/everyindex/catalog.sqlite', '~/Demo/catalog.sqlite')
      .replaceAll('~/.local/share/everyindex/peers.json', '~/Demo/peers.json');
    // The CLI uses an em-dash as a list separator and in the Privacy boundary notice;
    // plates use an ASCII hyphen.
    t = t.replace(/\u2014/g, '-');
    return t;
  };

  try {
    // 1. Fake HOME with a copy of the synthetic corpus.
    for (const l of LAYOUT) {
      const dst = path.join(H, l.to);
      fs.mkdirSync(dst, { recursive: true });
      for (const f of fs.readdirSync(path.join(repo, 'evals/corpus', l.from))) {
        fs.copyFileSync(path.join(repo, 'evals/corpus', l.from, f), path.join(dst, f));
      }
    }
    // A real copy (not a symlink) so `mcp setup` prints ~/.local/bin/eidx.
    fs.mkdirSync(path.join(H, '.local/bin'), { recursive: true });
    fs.copyFileSync(EIDX, path.join(H, '.local/bin/eidx'));
    fs.chmodSync(path.join(H, '.local/bin/eidx'), 0o755);
    const dataDir = path.join(H, '.local/share/everyindex');
    fs.mkdirSync(path.join(dataDir, 'models'), { recursive: true });
    if (hasWhisper) fs.symlinkSync(whisperReal, path.join(dataDir, 'models', WHISPER_NAME));

    const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('EIDX_') && !k.startsWith('OE_') && !k.startsWith('UV_')));
    // Even doctor and setup see only this synthetic Tailnet. Reject all probes.
    const tailscale = path.join(H, '.local/bin/tailscale');
    const status = {
      BackendState: 'Running', Self: { ID: 'laptop', TailscaleIPs: ['100.64.0.1'] },
      Peer: {
        desk: { HostName: 'desk', OS: 'macOS', Online: true, TailscaleIPs: ['100.64.0.2'] },
        studio: { HostName: 'studio', OS: 'linux', Online: false, TailscaleIPs: ['100.64.0.3'] },
      },
    };
    fs.writeFileSync(tailscale, `#!/bin/sh
[ "$*" = "status --json" ] || exit 1
printf '%s' '${JSON.stringify(status)}'
`, { mode: 0o700 });
    Object.assign(env, uvEnv, {
      EIDX_TAILSCALE_BIN: tailscale,
      EIDX_HELPER_DIR: helperDir,
      EIDX_WARM_HELPER: '0',
      HOME: H,
      // The generated LaunchAgent records PATH. Keep host-specific entries out.
      PATH: [path.join(H, '.local/bin'), '/opt/homebrew/bin', '/usr/local/bin', '/usr/bin', '/bin', '/usr/sbin', '/sbin'].join(':'),
    });

    const steps = {};
    // shell: true runs the displayed text verbatim through /bin/sh (heredoc + pipe);
    // otherwise the displayed words are parsed and exec'd directly.
    const run = (key, display, { hidden = false, allowFail = false, shell = false, env: commandEnv = env } = {}) => {
      let r;
      const t0 = performance.now();
      if (shell) {
        r = spawnSync('/bin/sh', ['-c', `{\n${display}\n} 2>&1`], { cwd: repo, env: commandEnv, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
      } else {
        const argv = parseCommand(display, H);
        const bin = argv[0] === 'eidx' ? path.join(H, '.local/bin/eidx') : argv[0] === 'cp' ? '/bin/cp' : null;
        if (!bin) throw new Error(`unsupported command: ${argv[0]}`);
        r = spawnSync('/bin/sh', ['-c', 'exec "$0" "$@" 2>&1', bin, ...argv.slice(1)], {
          cwd: repo, env: commandEnv, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, input: '',
        });
      }
      const ms = performance.now() - t0;
      if (r.status !== 0 && !allowFail) throw new Error(`[capture] ${key} failed (${r.status}):\n${scrub(r.stdout)}`);
      const raw = r.stdout;
      if (!hidden) steps[key] = { display: scrub(display), out: scrub(raw).replace(/\s+$/, ''), ms: Math.round(ms) };
      process.stdout.write(`  captured ${key} (${(ms / 1000).toFixed(2)} s)\n`);
      return raw;
    };
    const json = (key, display) => JSON.parse(run(key, display, { hidden: true }));

    run('setup', 'eidx setup --dry-run');
    run('setup_json', 'eidx setup --dry-run --json');
    const preview = JSON.parse(steps.setup_json.out);
    if (!preview.dry_run || preview.catalog_exists || preview.choices.some(c => c.selected)
        || new Set(preview.choices.map(c => c.kind)).size !== 12 || fs.existsSync(path.join(dataDir, 'catalog.sqlite'))) {
      throw new Error('[capture] expected twelve Source kinds, all unchecked, and no Catalog');
    }

    run('discover', 'eidx peer discover');
    run('online', 'eidx peer discover --online-only');
    if (!steps.discover.out.includes('studio') || steps.online.out.includes('studio')
        || !steps.online.out.includes('eidx peer add desk http://100.64.0.2:7742')) {
      throw new Error('[capture] unexpected discovery results');
    }

    // 2. Sources + sync. Every Source is read in place.
    for (const l of LAYOUT) run(`add_${l.name}`, `eidx source add ~/${l.to} --name ${l.name}`);
    const before = fingerprint(H);
    const whisperFlag = hasWhisper ? ` \\\n  --whisper-model ~/.local/share/everyindex/models/${WHISPER_NAME}` : '';
    run('sync1', `eidx --visual${whisperFlag} \\\n  sync`);
    run('sync2', `eidx --visual${whisperFlag} \\\n  sync`);
    const after = fingerprint(H);
    const filesModified = Object.keys(before).filter((k) => before[k] !== after[k]).length
      + Object.keys(after).filter((k) => !(k in before)).length;
    // A "copy" is any file under the Catalog folder whose bytes match a Source Item.
    const corpusHashes = new Set(Object.values(before).map((v) => v.split(':')[0]));
    const catalogFiles = () => walk(dataDir).filter((f) => !f.includes('/models/'));
    const filesCopied = catalogFiles().filter((f) => corpusHashes.has(sha1(f))).length;
    const catalogBytes = fs.statSync(path.join(dataDir, 'catalog.sqlite')).size;
    const corpusBytes = Object.keys(before).reduce((a, rel) => a + fs.statSync(path.join(H, rel)).size, 0);

    const keyframe = captureSearchExamples({ run, json, steps, scrub, outDir });
    run('status', 'eidx status');

    // 3. Hybrid search (human output for the plate, JSON for locators).
    const warm = { ...env, EIDX_WARM_HELPER: '1' };
    run('search_text', 'eidx --visual search "canary 503" --limit 4', { env: warm });
    run('search_visual', 'eidx --visual search "red and white striped lighthouse over dark ocean waves" --limit 2', { env: warm });
    run('helper_status', 'eidx helper status', { env: warm });
    run('helper_stop', 'eidx helper stop', { env: warm });
    run('helper_idle', 'eidx helper status', { env: warm });
    const ready = steps.helper_status.out.split('\n').filter(line => line.includes('ready=true'));
    if (!['clipstral', 'rerank'].every(kind => ready.some(line => line.startsWith(kind + ' ')))
        || steps.helper_idle.out !== 'No warm helpers running.') {
      throw new Error(`[capture] unexpected helper lifecycle: ${steps.helper_status.out} / ${steps.helper_idle.out}`);
    }
    run('search_speech', 'eidx --visual search "reimbursement ledger approved" --limit 2');
    run('search_image', 'eidx --visual search --image ~/Pictures/Art/sunset_mountain_landscape.png --limit 2');
    const speech = json('search_speech_json', 'eidx --visual --json search "reimbursement ledger approved" --limit 2');
    const tr = speech.find((m) => m.interpretation_kind === 'transcript');
    const homeRel = (loc) => '~/"' + path.relative(H, loc) + '"';

    // 4. Bounded transcript window.
    if (tr) run('peek_transcript', `eidx peek ${homeRel(tr.locator)} --transcript`);

    // 5. Clef triage: Decisions are stored in the Catalog, never applied to files.
    const instr = `--instructions "${CLUTTER_Q}"`;
    const all = json('triage_all_json', `eidx --clef-model ${clefModel} --json triage --source screens --all --question is_throwaway_clutter --kind noul ${instr}`);
    const board = all.selected.map((s) => {
      const d = s.decisions[0];
      return { name: scrub(s.matched.relative_path), outcome: d.outcome, pYes: d.probabilities.yes, confidence: d.confidence };
    });
    const clutterSelected = all.selected.filter((s) => s.decisions[0].outcome === 'yes' && s.decisions[0].confidence >= 0.8).length;
    run('triage_select', `eidx --clef-model ${clefModel} triage --source screens --all \\\n  --question is_throwaway_clutter --kind noul \\\n  --expect yes --min-confidence 0.80 \\\n  ${instr}`);
    const receipt = `~/"Desktop/Screens/Receipt Scan 2026-10-14.png"`;
    const choiceArgs = '--question bucket --kind choice --option receipt --option reference --option debug --option personal --instructions "Which bucket does this Item belong in?"';
    run('triage_choice', `eidx --clef-model ${clefModel} triage --no-persist --locator ${receipt} \\\n  --question bucket --kind choice \\\n  --option receipt --option reference --option debug --option personal \\\n  --instructions "Which bucket does this Item belong in?"`);
    const choice = json('triage_choice_json', `eidx --clef-model ${clefModel} --json triage --no-persist --locator ${receipt} ${choiceArgs}`).selected[0].decisions[0];
    run('search_decision', 'eidx search --decision is_throwaway_clutter=yes --min-confidence 0.80');
    const afterTriage = fingerprint(H);
    const triageUnchanged = JSON.stringify(after) === JSON.stringify(afterTriage);

    // 6. Always-on: an event-driven watch notices a new screenshot and syncs only that Source.
    // The displayed shell IS the executed shell. A watchdog outside the displayed command
    // kills a stuck watch so the capture can never hang.
    const beforeWatch = fingerprint(H);
    const dog = spawn('/bin/sh', ['-c', `sleep 240; pkill -f '[e]idx --visual watch --max-runs 2' 2>/dev/null`], { detached: true, stdio: 'ignore' });
    run('watch', `eidx --visual watch --max-runs 2 &
sleep 3
cp ~/Pictures/Art/qr_code_terminal_demo.png ~/"Desktop/Screens/Screenshot 2026-12-06 at 9.15.02${NNBSP}AM.png"
wait`, { shell: true });
    if (!/^\[watch #2 events\] 'screens': indexed=1,/m.test(steps.watch.out)) throw new Error(`[capture] watch did not index the new screenshot from a filesystem event:\n${steps.watch.out}`);
    try { process.kill(-dog.pid); } catch { try { dog.kill(); } catch { /* already gone */ } }
    run('launchd', 'eidx --visual launchd install --no-load');
    const plistPath = path.join(H, 'Library/LaunchAgents/com.everyindex.sync.plist');
    if (!fs.existsSync(plistPath)) throw new Error('[capture] launchd install wrote no plist');
    const plist = scrub(fs.readFileSync(plistPath, 'utf8'));
    // Only the one file the guide itself copied in may differ.
    const afterWatch = fingerprint(H);
    const watchAdded = Object.keys(afterWatch).filter((k) => !(k in beforeWatch));
    const watchUnchanged = watchAdded.length === 1 && Object.keys(beforeWatch).every((k) => beforeWatch[k] === afterWatch[k]);

    // 7. Read-only MCP.
    run('mcp_setup', 'eidx mcp setup');
    // tools/list over real JSON-RPC stdio; jq keeps only each tool's name and safety hints.
    const listRaw = run('mcp_tools_json', `eidx mcp serve 2>/dev/null <<'EOF' | jq -c '.result.tools // empty'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
EOF`, { shell: true, hidden: true });
    const list = JSON.parse(listRaw.trim());
    run('mcp_serve', `eidx mcp serve <<'EOF' | \\
  jq -c '.result.tools[]? | {name, readOnlyHint: .annotations.readOnlyHint,
    destructiveHint: .annotations.destructiveHint}'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
EOF`, { shell: true });
    const mcpTools = list.map((t) => ({
      name: t.name,
      title: t.annotations?.title || '',
      readOnly: t.annotations?.readOnlyHint === true,
      destructive: t.annotations?.destructiveHint === true,
      idempotent: t.annotations?.idempotentHint === true,
      openWorld: t.annotations?.openWorldHint === true,
      params: Object.keys(t.inputSchema?.properties || {}),
    }));
    const names = mcpTools.map((t) => t.name).sort().join(',');
    if (names !== 'peek,search,triage') throw new Error(`[capture] expected exactly search, peek, triage over MCP, got ${names}`);
    // search and peek are readOnlyHint=true. triage is readOnlyHint=false only because it
    // stores Decisions in the Catalog; no tool is destructive and none can touch a Source file.
    if (mcpTools.some((t) => t.destructive)) throw new Error('[capture] an MCP tool is annotated destructive');
    if (!mcpTools.filter((t) => t.name !== 'triage').every((t) => t.readOnly)) throw new Error('[capture] search or peek is not annotated read-only');

    // 8. Maintenance on a throwaway extra Source, so the other plates stay intact.
    // Its file is created and removed inside the temp HOME; no corpus Source is touched.
    const scratchDir = path.join(H, 'Documents/Scratch');
    fs.mkdirSync(scratchDir, { recursive: true });
    fs.writeFileSync(path.join(scratchDir, 'scratch-note.txt'), 'Throwaway note used only to show eidx source remove.\n');
    // Copies of the demo screenshots give the scratch Source real Interpretations and
    // Embeddings, so removing it leaves space for compact to reclaim.
    for (const f of fs.readdirSync(path.join(H, 'Desktop/Screens'))) fs.copyFileSync(path.join(H, 'Desktop/Screens', f), path.join(scratchDir, `scratch-${f}`));
    run('add_scratch', 'eidx source add ~/Documents/Scratch --name scratch', { hidden: true });
    run('sync_scratch', `eidx --visual${whisperFlag} sync --source scratch`, { hidden: true });
    run('source_remove', 'eidx source remove scratch');
    const scratchStillThere = fs.existsSync(path.join(scratchDir, 'scratch-note.txt'));
    if (!scratchStillThere) throw new Error('[capture] source remove deleted a file on disk');
    run('compact', 'eidx compact');
    const versionOut = run('version', 'eidx --version', { hidden: true }).trim();
    run('completions', 'eidx completions zsh | head -n 6', { shell: true });
    run('status_final', 'eidx status', { hidden: true });
    const final = fingerprint(H);
    const sumField = (txt, f) => [...txt.matchAll(new RegExp(`${f}=(\\d+)`, 'g'))].reduce((a, m) => a + Number(m[1]), 0);
    await captureMacAndPeer({ H, repo, env, run, steps, whisperFlag });
    const session = {
      schema: 3,
      capturedOn: new Date().toISOString().slice(0, 10),
      clefModel,
      whisper: hasWhisper,
      steps,
      keyframe,
      board,
      choice: { outcome: choice.outcome, confidence: choice.confidence, probabilities: choice.probabilities },
      plist,
      mcp: { tools: mcpTools },
      facts: {
        sources: LAYOUT.length,
        itemsIndexed: sumField(steps.sync1.out, 'indexed'),
        idleSkipped: sumField(steps.sync2.out, 'skipped'),
        idleIndexed: sumField(steps.sync2.out, 'indexed'),
        idleUpdated: sumField(steps.sync2.out, 'updated'),
        sync1Ms: steps.sync1.ms,
        sync2Ms: steps.sync2.ms,
        filesCopied,
        filesModified,
        catalogFolder: catalogFiles().map((f) => scrub(f)),
        sourcesUnchanged: filesModified === 0 && triageUnchanged && watchUnchanged,
        catalogBytes,
        corpusBytes,
        clutterSelected,
        screensEvaluated: all.evaluated,
        watchIndexed: sumField(steps.watch.out, 'indexed'),
        scratchFileKept: scratchStillThere,
        version: versionOut.replace(/^eidx\s+/, ''),
        removedItems: Number(steps.source_remove.out.match(/: (\d+) item\(s\)/)?.[1]),
        catalogBefore: steps.compact.out.match(/: ([\d.]+ [KMG]?B) ->/)?.[1],
        catalogAfter: steps.compact.out.match(/-> ([\d.]+ [KMG]?B)/)?.[1],
        compactReclaimed: steps.compact.out.match(/\(([\d.]+ [KMG]?B) reclaimed\)/)?.[1],
        watchEvents: steps.watch.out.split('\n').filter((l) => /^\[watch #\d+ events\]/.test(l)).length,
        doctorWarnings: (steps.doctor.out.match(/^\[WARN/gm) || []).length,
        sourceFilesAfter: Object.keys(final).length,
      },
    };
    const text = JSON.stringify(session, null, 2);
    for (const bad of [RH, T, 'eidx-guide-', '/Users/']) {
      if (text.includes(bad)) throw new Error(`[capture] scrub failed: found ${bad === RH ? 'real home path' : bad}`);
    }
    fs.writeFileSync(path.join(outDir, 'session.json'), text + '\n');
    return session;
  } finally {
    const cleanup = spawnSync(EIDX, ['helper', 'stop'], {
      env: { HOME: H, EIDX_HELPER_DIR: helperDir }, encoding: 'utf8',
    });
    fs.rmSync(T, { recursive: true, force: true });
    if (cleanup.status !== 0) throw new Error(`[capture] helper cleanup failed: ${cleanup.stderr}`);
    fs.rmSync(helperDir, { recursive: true, force: true });
  }
}
