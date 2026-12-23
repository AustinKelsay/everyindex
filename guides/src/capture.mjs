// Runs the real `eidx` release binary against isolated synthetic fixtures inside
// a temporary HOME, then scrubs every captured line to clean display paths.
// Never reads or touches the Owner's real Catalog, ~/.local/share/, ~/.config/,
// Desktop, Downloads, Documents, or real credentials.
//
// Binary resolution order:
//   1. process.env.EIDX_BIN
//   2. <CARGO_TARGET_DIR>/release/eidx
//   3. <repo>/target/release/eidx
//
// Model inputs live outside ~/.local/share so the real data dir is never read:
//   Whisper GGML model  EIDX_GUIDE_WHISPER_MODEL or ~/.cache/eidx-guide/whisper/ggml-large-v3-turbo-q5_0.bin
//   uv cache + Pythons  ~/.cache/eidx-guide/uv-cache and ~/.cache/eidx-guide/uv-python
import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const NNBSP = ' ';
const CLUTTER_Q = 'Is this temporary throwaway clutter safe to ignore?';
const WHISPER_NAME = 'ggml-large-v3-turbo-q5_0.bin';

const LAYOUT = [
  { from: 'screenshots', to: 'Desktop/Screens', name: 'screens' },
  { from: 'docs', to: 'Documents/Notes', name: 'notes' },
  { from: 'media', to: 'Movies/Recordings', name: 'recordings' },
  { from: 'photos', to: 'Pictures/Art', name: 'art' },
];

function resolveEidxBin(repo) {
  const candidates = [
    process.env.EIDX_BIN,
    process.env.CARGO_TARGET_DIR ? path.join(process.env.CARGO_TARGET_DIR, 'release/eidx') : null,
    path.join(repo, 'target/release/eidx'),
  ].filter(Boolean);
  for (const c of candidates) {
    if (fs.existsSync(c)) return c;
  }
  throw new Error(
    `Missing release eidx binary (checked: ${candidates.join(', ')}). Run: cargo build --release --bin eidx`,
  );
}

function walk(dir) {
  const out = [];
  if (!fs.existsSync(dir)) return out;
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
    if (c === '"' || c === "'") {
      quote = c;
      started = true;
      continue;
    }
    if (/\s/.test(c)) {
      if (started) {
        argv.push(cur);
        cur = '';
        started = false;
      }
      continue;
    }
    if (!started && c === '~' && src[i + 1] === '/') {
      cur += H;
      started = true;
      continue;
    }
    cur += c;
    started = true;
  }
  if (quote) throw new Error(`unterminated quote in: ${display}`);
  if (started) argv.push(cur);
  return argv;
}

function ensureClipstralEnv(repo, uvEnv) {
  const env = { ...process.env, ...uvEnv };
  const r = spawnSync(
    'uv',
    ['sync', '-q', '--frozen', '--project', path.join(repo, 'helpers/clipstral')],
    { env, encoding: 'utf8' },
  );
  if (r.status !== 0) {
    throw new Error(`[capture] uv sync --frozen --project failed: ${r.stderr}`);
  }
}

function hasLocalOllama(clefModel) {
  const probe = spawnSync('curl', ['-fsS', '--max-time', '2', 'http://127.0.0.1:11434/api/tags'], {
    encoding: 'utf8',
  });
  if (probe.status !== 0) return false;
  try {
    const data = JSON.parse(probe.stdout);
    return Array.isArray(data.models) && data.models.some((m) => String(m.name || '').startsWith(clefModel));
  } catch {
    return false;
  }
}

function writeSyntheticExecutorShim(binPath) {
  // Deterministic offline MCP stdio shim mirroring tests/directory_overlay_e2e.rs.
  // Never contacts any network or reads any real account or credential.
  const py = `#!/usr/bin/env python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
state = json.loads((root / 'executor_fixtures.json').read_text())
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    def send(value):
        print(json.dumps({'jsonrpc': '2.0', 'id': req['id'], 'result': value}), flush=True)
    if req['method'] == 'initialize':
        send({'protocolVersion': '2025-03-26', 'capabilities': {'tools': {}}})
        continue
    if req['method'] == 'notifications/initialized':
        continue
    call = req['params']['arguments']['calls']
    p = call['path']
    inp = call.get('input', {})
    if p == 'tools.executor.appManagement.list':
        val = state['apps']
    elif p == 'tools.executor.tools.list':
        app_id = inp.get('query', {}).get('app')
        val = state['tools_by_app'].get(app_id, {'items': [], 'next': None})
    elif p in state['calls']:
        val = state['calls'][p]
    else:
        reply = {'status': 'completed', 'execution': {'ok': True, 'value': {'path': p, 'ok': False, 'error': 'unknown tool ' + p}}}
        send({'content': [{'type': 'text', 'text': json.dumps(reply)}]})
        continue
    reply = {'status': 'completed', 'execution': {'ok': True, 'value': {'path': p, 'ok': True, 'value': val}}}
    send({'content': [{'type': 'text', 'text': json.dumps(reply)}]})
`;
  fs.writeFileSync(binPath, py, { mode: 0o700 });
}

async function captureExecutorAndDirectory({ H, env, run, steps, scrub }) {
  const execDir = path.join(H, 'Demo/Executor');
  fs.mkdirSync(execDir, { recursive: true });
  const shim = path.join(execDir, 'executor');
  writeSyntheticExecutorShim(shim);

  const fixtures = {
    apps: [
      {
        slug: 'ledger',
        id: 'app_ledger',
        activeDeployment: 'dpl_ledger_v1',
        copiedFrom: { name: '@sample/ledger' },
      },
      {
        slug: 'github',
        id: 'app_github',
        activeDeployment: 'dpl_gh_v1',
        copiedFrom: { name: '@sample/github' },
      },
      {
        slug: 'plaid-readonly',
        id: 'app_plaid',
        activeDeployment: 'dpl_plaid_v1',
        copiedFrom: { name: '@sample/plaid-readonly' },
      },
    ],
    tools_by_app: {
      app_ledger: {
        items: [
          {
            app: 'app_ledger',
            deployment: 'dpl_ledger_v1',
            name: 'accounts',
            description: 'List synthetic ledger accounts (read-only)',
            readOnly: true,
            kindConfirmed: true,
          },
        ],
        next: null,
      },
      app_github: {
        items: [
          {
            app: 'app_github',
            deployment: 'dpl_gh_v1',
            name: 'repos',
            description: 'List synthetic repositories (read-only)',
            readOnly: true,
            kindConfirmed: true,
          },
        ],
        next: null,
      },
      app_plaid: {
        items: [
          {
            app: 'app_plaid',
            deployment: 'dpl_plaid_v1',
            name: 'accounts',
            description: 'List synthetic financial accounts (read-only)',
            readOnly: true,
            kindConfirmed: true,
          },
        ],
        next: null,
      },
    },
    calls: {
      'tools.ledger.accounts': {
        accounts: [
          {
            id: 'acct_ops_1',
            name: 'Operations Ledger',
            institution: 'Harbor Credit Union',
            balance: '$4,820.00',
            available: '$4,600.00',
          },
        ],
        total: 1,
      },
      'tools.github.repos': {
        repos: [
          {
            id: 101,
            full_name: 'sample/existing-app',
            description: 'Already tracked in Directory.',
            html_url: 'https://github.com/sample/existing-app',
          },
          {
            id: 102,
            full_name: 'sample/field-toolkit',
            description: 'Offline CLI toolkit for synthetic fixtures.',
            html_url: 'https://github.com/sample/field-toolkit',
          },
        ],
        total: 2,
      },
      'tools["plaid-readonly"].accounts': {
        accounts: [
          {
            id: 'acct_checking',
            name: 'Primary Checking',
            balance: '$1,250.00',
            available: '$1,200.00',
          },
          {
            id: 'acct_reserve',
            name: 'Reserve Card',
            balance: '$250.00',
            available: '$4,750.00',
          },
        ],
        total: 2,
      },
    },
  };
  fs.writeFileSync(path.join(execDir, 'executor_fixtures.json'), JSON.stringify(fixtures, null, 2));

  const mapDir = path.join(H, '.config/everyindex/executor');
  fs.mkdirSync(mapDir, { recursive: true });
  fs.writeFileSync(
    path.join(mapDir, 'ledger.json'),
    JSON.stringify({
      app: 'ledger',
      tool: 'accounts',
      items: '/accounts',
      id: '/id',
      fields: ['/name', '/institution'],
      facts: {
        Balance: '/balance',
        Available: '/available',
      },
      total: '/total',
    }, null, 2) + '\n',
  );
  fs.writeFileSync(
    path.join(mapDir, 'github-repos.json'),
    JSON.stringify({
      app: 'github',
      tool: 'repos',
      items: '/repos',
      id: '/id',
      fields: ['/full_name', '/description', '/html_url'],
      total: '/total',
    }, null, 2) + '\n',
  );
  fs.writeFileSync(
    path.join(mapDir, 'plaid-accounts.json'),
    JSON.stringify({
      app: 'plaid-readonly',
      tool: 'accounts',
      items: '/accounts',
      id: '/id',
      fields: ['/name'],
      facts: {
        Balance: '/balance',
        Available: '/available',
      },
      total: '/total',
    }, null, 2) + '\n',
  );

  // Local synthetic skill so `eidx directory suggest` also finds a skill candidate.
  const skillDir = path.join(H, 'Demo/Skills/code-review');
  fs.mkdirSync(skillDir, { recursive: true });
  fs.writeFileSync(
    path.join(skillDir, 'SKILL.md'),
    '---\nname: code-review\ndescription: Two-axis standards and specification review.\n---\n# Code Review\n',
  );

  const dirCatalog = path.join(H, 'Demo/workspace.sqlite');
  const finCatalog = path.join(H, 'Demo/financials.sqlite');
  const execEnv = {
    ...env,
    EIDX_CATALOG: dirCatalog,
    EIDX_EXECUTOR_BIN: shim,
    EIDX_SEMANTIC: '0',
    EIDX_RERANK: '0',
  };
  const finEnv = {
    ...env,
    EIDX_CATALOG: finCatalog,
    EIDX_EXECUTOR_BIN: shim,
    EIDX_SEMANTIC: '0',
    EIDX_RERANK: '0',
  };
  const offlineDirEnv = {
    ...env,
    EIDX_CATALOG: dirCatalog,
    EIDX_EXECUTOR_BIN: '/nonexistent/executor',
    EIDX_SEMANTIC: '0',
    EIDX_RERANK: '0',
  };

  run('executor_help', 'eidx executor --help | head -n 12', { shell: true, env: execEnv });
  run('executor_discover', 'eidx executor discover', { env: execEnv });
  run('executor_discover_ledger', 'eidx executor discover ledger', { env: execEnv });

  run('executor_add_ledger', 'eidx source add --kind executor map/ledger --name ledger', { env: execEnv });
  run('executor_add_github', 'eidx source add --kind executor map/github-repos --name github-repos', { env: execEnv, hidden: true });
  run('executor_add_skills', 'eidx source add ~/Demo/Skills --name local-skills', { env: execEnv, hidden: true });
  run('executor_sync', 'eidx sync --source ledger --json', { env: execEnv });
  run('executor_sync_all', 'eidx sync', { env: execEnv, hidden: true });
  run('executor_search', 'eidx search "Harbor Credit Union" --source ledger', { env: execEnv });
  const ledgerLoc = steps.executor_search.out.match(/executor:\/\/\S+/)?.[0];
  if (!ledgerLoc) throw new Error(`[capture] missing Executor locator in: ${steps.executor_search.out}`);
  run('executor_peek_json', `eidx --json peek '${ledgerLoc}' --max-chars 220`, { env: execEnv });
  const peekObj = JSON.parse(steps.executor_peek_json.out);
  if (!peekObj.executor_ref || peekObj.executor_ref.app !== 'ledger' || peekObj.executor_ref.id !== 'acct_ops_1') {
    throw new Error(`[capture] expected executor_ref {app: ledger, id: acct_ops_1}, got: ${steps.executor_peek_json.out}`);
  }

  // Dedicated private financials Catalog (isolated from general MCP / Tailnet Catalog).
  run('fin_add', 'eidx --catalog ~/Demo/financials.sqlite source add --kind executor map/plaid-accounts --name plaid-accounts', { env: finEnv });
  run('fin_sync', 'eidx --catalog ~/Demo/financials.sqlite sync --source plaid-accounts --json', { env: finEnv });

  // Directory card bindings referencing BOTH general workspace Catalog and isolated financials.sqlite.
  const cardMapPath = path.join(H, '.config/everyindex/directory-cards.json');
  fs.writeFileSync(
    cardMapPath,
    JSON.stringify({
      cards: {
        'software:Everyindex': { kind: 'catalog_summary' },
        'projects:Ledger': { kind: 'source_summary', source: 'ledger' },
        'financials:Checking': {
          kind: 'executor_item',
          catalog: '~/Demo/financials.sqlite',
          source: 'plaid-accounts',
          external_id: 'acct_checking',
          fields: ['Balance', 'Available'],
        },
      },
    }, null, 2) + '\n',
  );
  const invPath = path.join(H, 'Demo/inventory.json');
  fs.writeFileSync(
    invPath,
    JSON.stringify({
      version: 1,
      cards: [
        {
          id: 'projects:ExistingApp',
          title: 'Existing App',
          links: [['GitHub', 'https://github.com/sample/existing-app']],
        },
      ],
      decks: [],
    }, null, 2) + '\n',
  );

  run('directory_help', 'eidx directory --help | head -n 12', { shell: true, env: offlineDirEnv });
  run('directory_overlay', 'eidx directory overlay', { env: offlineDirEnv });
  const overlay = JSON.parse(steps.directory_overlay.out);
  if (overlay.cards['financials:Checking']?.status !== 'Synced') {
    throw new Error(`[capture] expected financials:Checking Synced in overlay: ${steps.directory_overlay.out}`);
  }
  run('directory_suggest_inbox', 'eidx directory suggest --inventory ~/Demo/inventory.json --format inbox', { env: offlineDirEnv });
  run('directory_suggest_v1', 'eidx directory suggest --inventory ~/Demo/inventory.json --format directory-v1', { env: offlineDirEnv });
  run('directory_suggest_json', 'eidx directory suggest --inventory ~/Demo/inventory.json --limit 5', { env: offlineDirEnv });
  if (!steps.directory_suggest_inbox.out.includes('field-toolkit') || !steps.directory_suggest_inbox.out.includes('code-review')) {
    throw new Error(`[capture] directory suggest missing expected candidates: ${steps.directory_suggest_inbox.out}`);
  }
  return {
    executorRef: peekObj.executor_ref,
    overlayCards: Object.keys(overlay.cards),
    ledgerLocator: scrub(ledgerLoc),
  };
}

async function captureConfigAndLinux({ H, env, run, steps }) {
  const cfgPath = path.join(H, 'Demo/config.toml');
  const cfgEnv = { ...env, EIDX_CONFIG: cfgPath, EIDX_SEMANTIC: '0', EIDX_RERANK: '0' };
  run('config_path', 'eidx config path', { env: cfgEnv });
  run('config_keys', 'eidx config keys | head -n 14', { shell: true, env: cfgEnv });
  run('config_set_semantic', 'eidx config set semantic_url http://127.0.0.1:8080/v1/embeddings', { env: cfgEnv });
  run('config_set_semantic_model', 'eidx config set semantic_model Qwen/Qwen3-Embedding-0.6B', { env: cfgEnv });
  run('config_set_rerank', 'eidx config set rerank_url http://127.0.0.1:8081/v1/rerank', { env: cfgEnv });
  run('config_set_visual', 'eidx config set visual_url http://127.0.0.1:8082/v1/embeddings', { env: cfgEnv });
  run('config_set_speech', 'eidx config set speech_url http://127.0.0.1:8083/v1/audio/transcriptions', { env: cfgEnv });
  run('config_set_triage', "eidx config set triage_url 'http://127.0.0.1:8000/v1/chat/completions?auth=omlx'", { env: cfgEnv });
  run('config_show', 'eidx config show', { env: cfgEnv });
  run('config_get', 'eidx config get semantic_url', { env: cfgEnv });
  if (!steps.config_show.out.includes('auth=omlx') || !steps.config_show.out.includes('127.0.0.1:8080')) {
    throw new Error(`[capture] unexpected config show output: ${steps.config_show.out}`);
  }
  // Real systemd unit output (cross-platform preview without touching systemd).
  run('systemd_print', 'eidx systemd print --interval-secs 300', { env: cfgEnv });
  if (!steps.systemd_print.out.includes('OnUnitInactiveSec=300')) {
    throw new Error(`[capture] unexpected systemd print output: ${steps.systemd_print.out}`);
  }
  // Real doctor check with all 5 loopback HTTP model URLs configured in config.toml.
  run('doctor_http', 'eidx doctor | grep -E "config|semantic|rerank|visual|speech|triage|ocr"', { shell: true, env: cfgEnv });
}

async function captureSeedArchivesAndReading({ H, repo, env, run, steps }) {
  const seedDir = path.join(H, 'Demo/Seed');
  const mkSeed = spawnSync('python3', [path.join(repo, 'evals/seed_scenarios.py'), '--out', seedDir], {
    env,
    encoding: 'utf8',
  });
  if (mkSeed.status !== 0) throw new Error(`[capture] seed_scenarios.py failed: ${mkSeed.stderr}`);

  // Also create synthetic .html and .odt files to prove pure-Rust web/ODF document indexing.
  const webDocs = path.join(H, 'Demo/Seed/webdocs');
  fs.mkdirSync(webDocs, { recursive: true });
  fs.writeFileSync(
    path.join(webDocs, 'field-guide.html'),
    '<!doctype html><html><head><title>Coastal Trail Guide</title></head><body><h1>Oregon Headlands</h1><p>Low tide opens the basalt arch trail below the lighthouse.</p></body></html>\n',
  );
  const odtPath = path.join(webDocs, 'budget-notes.odt');
  const mkOdt = spawnSync('python3', ['-c', `
import sys, zipfile
with zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED) as z:
  z.writestr('mimetype', 'application/vnd.oasis.opendocument.text')
  z.writestr('content.xml', '<?xml version="1.0" encoding="UTF-8"?><office:document-content xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0" xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0"><office:body><office:text><text:p>OpenDocument quarterly equipment budget: marine radio and solar charger.</text:p></office:text></office:body></office:document-content>')
`, odtPath], { env, encoding: 'utf8' });
  if (mkOdt.status !== 0) throw new Error(`[capture] odt fixture failed: ${mkOdt.stderr}`);

  const seedCatalog = path.join(H, 'Demo/reading.sqlite');
  const seedEnv = {
    ...env,
    EIDX_CATALOG: seedCatalog,
    EIDX_SEMANTIC: '0',
    EIDX_RERANK: '0',
  };
  run('seed_add_kindle', 'eidx source add --kind kindle ~/Demo/Seed/reading/kindle --name kindle', { env: seedEnv });
  run('seed_add_books', 'eidx source add --kind apple-books ~/Demo/Seed/reading/apple-books --name apple-books', { env: seedEnv });
  run('seed_add_bookmarks', 'eidx source add --kind bookmarks ~/Demo/Seed/bookmarks --name bookmarks', { env: seedEnv });
  run('seed_add_chats', 'eidx source add --kind chat ~/Demo/Seed/chats --name chats', { env: seedEnv });
  run('seed_add_webdocs', 'eidx source add ~/Demo/Seed/webdocs --name webdocs', { env: seedEnv });
  run('seed_sync', 'eidx sync', { env: seedEnv });
  run('seed_search_kindle', 'eidx search "LSM-trees sequential appends" --source kindle --limit 2', { env: seedEnv });
  run('seed_search_books', 'eidx search "data-ink ratio" --source apple-books --limit 2', { env: seedEnv });
  run('seed_search_bookmarks', 'eidx search "local-first software" --source bookmarks --limit 2', { env: seedEnv });
  run('seed_search_chats', 'eidx search --source chats --from "Sarah Chen" "benchmark" --limit 2', { env: seedEnv });
  run('seed_search_html', 'eidx search "basalt arch trail" --format html --source webdocs --limit 2', { env: seedEnv });
  run('seed_search_odt', 'eidx search "marine radio" --format odt --source webdocs --limit 2', { env: seedEnv });
  for (const [k, needle] of [
    ['seed_search_kindle', 'LSM-trees'],
    ['seed_search_books', 'data-ink'],
    ['seed_search_bookmarks', 'local-first'],
    ['seed_search_chats', 'Sarah Chen'],
    ['seed_search_html', 'field-guide.html'],
    ['seed_search_odt', 'budget-notes.odt'],
  ]) {
    if (!steps[k].out.includes(needle)) {
      throw new Error(`[capture] ${k} missing ${needle}: ${steps[k].out}`);
    }
  }
}

export function captureSearchExamples({ run, json, steps, scrub, outDir }) {
  run('doctor', 'eidx doctor | grep rerank', { shell: true });
  if (!steps.doctor.out.includes('rerank_model')) {
    throw new Error('[capture] missing unified reranker check');
  }
  run('search_ocr', 'eidx --no-semantic --no-rerank search "ledger 7742" --kind video --limit 2');
  const segLoc = '~/Movies/Recordings/product_demo_clip.mp4#15000-30000';
  if (!steps.search_ocr.out.includes(segLoc)) {
    throw new Error('[capture] Segment 2 (#15000-30000) missing from video search');
  }
  run('peek_keyframe', `eidx peek ${segLoc} --keyframe --keyframe-max-dim 960`);
  const kf = json('peek_keyframe_json', `eidx --json peek ${segLoc} --keyframe --keyframe-max-dim 960`);
  if (!kf.excerpts.some((e) => e.kind === 'ocr' && /LEDGER 7742/i.test(e.text))) {
    throw new Error('[capture] Segment 2 OCR missed Aurora Billing Ledger 7742');
  }
  if (kf.keyframe.timestamp_ms !== 22500) {
    throw new Error(`[capture] expected Segment 2 midpoint keyframe at 22500ms, got ${kf.keyframe.timestamp_ms}`);
  }
  fs.writeFileSync(path.join(outDir, 'keyframe.jpg'), Buffer.from(kf.keyframe.data_base64, 'base64'));
  return { ...kf.keyframe, data_base64: undefined, locator: scrub(kf.segment.timestamp_locator) };
}

async function captureMacAndPeer({ H, repo, env, run, steps, whisperFlag }) {
  const root = path.join(H, 'Demo/Apps');
  const kinds = {
    notes: 'apple-notes',
    memos: 'apple-voice-memos',
    web: 'browser',
    messages: 'apple-messages',
    mail: 'apple-mail',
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
  fs.writeFileSync(
    path.join(root, 'mail/tickets.eml'),
    'From: trips@example.org\r\nMessage-ID: <cabin-42@example.org>\r\nSubject: Cabin reservation\r\n\r\nYour cabin is booked for Friday.\r\n',
  );
  fs.writeFileSync(path.join(root, 'people.vcf'), [
    'BEGIN:VCARD', 'VERSION:3.0', 'UID:demo', 'FN:Sarah Chen', 'NICKNAME:Sal',
    'EMAIL:trips@example.org', 'TEL:+1 (555) 010-0123', 'END:VCARD', '',
  ].join('\r\n'));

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
  const docxPath = path.join(root, 'Docs/itinerary.docx');
  const mkDocx = spawnSync('python3', ['-c', `
import sys, zipfile
with zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED) as z:
  z.writestr('[Content_Types].xml', '<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
  z.writestr('_rels/.rels', '<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>')
  z.writestr('word/document.xml', '<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Cabin weekend itinerary: Friday 15:30 ferry schedule to Red Bridge.</w:t></w:r></w:p></w:body></w:document>')
`, docxPath], { env, encoding: 'utf8' });
  if (mkDocx.status !== 0) throw new Error(`[capture] docx fixture: ${mkDocx.stderr}`);
  fs.writeFileSync(
    path.join(root, 'Docs/packing.rtf'),
    '{\\rtf1\\ansi\\deff0 Bring rain jackets and headlamps for Red Bridge trail.}\n',
  );

  const memo = path.join(root, 'memos/Travel.m4a');
  const yesterday = new Date();
  yesterday.setUTCDate(yesterday.getUTCDate() - 1);
  yesterday.setUTCHours(12, 0, 0, 0);
  const remux = spawnSync('ffmpeg', [
    '-v', 'error', '-i', path.join(repo, 'evals/corpus/media/telegram_voice_export.mp4'),
    '-c', 'copy', '-metadata', `creation_time=${yesterday.toISOString()}`, memo,
  ], { env, encoding: 'utf8' });
  if (remux.status !== 0) throw new Error(`[capture] Voice Memo fixture: ${remux.stderr}`);

  const snapshot = () => walk(root).map((f) => [f, sha1(f), fs.statSync(f).mtimeMs]);
  const before = snapshot();
  const catalog = path.join(H, 'Demo/desk.sqlite');
  const token = crypto.randomBytes(32).toString('hex');
  const desk = { ...env, EIDX_CATALOG: catalog, EIDX_PEER_TOKEN: token };
  for (const [name, kind] of Object.entries(kinds)) {
    run('app_' + name, `eidx source add --kind ${kind} ~/Demo/Apps/${name} --name ${name}`, { env: desk });
  }
  run('app_list', 'eidx source list', { env: desk });
  run('app_sync', `eidx --no-semantic --no-rerank${whisperFlag} sync`, { env: desk });

  const settings = { EIDX_RERANK: '0', EIDX_SEMANTIC: '0', EIDX_QUERY_LOG: '0' };
  const quick = { ...desk, ...settings };
  const expectStep = (key, command, expected, context = quick) => {
    run(key, command, { env: context });
    if (!steps[key].out.includes(expected)) throw new Error(`[capture] ${key} missing ${expected}: ${steps[key].out}`);
  };
  expectStep('app_search', 'eidx search "cabin" --source-kind messages', 'red bridge');
  const question = 'messages with Sarah about the cabin last month';
  const ask = `eidx search "${question}"`;
  const meeting = 'meetings with Sarah last week';
  const findMeeting = `eidx search "${meeting}"`;
  run('calendar_add', 'eidx source add --kind calendar ~/Demo/Apps/events.ics --name events', { env: quick });
  expectStep('calendar_sync', 'eidx sync --source events', 'indexed=1');
  expectStep('place_search', 'eidx search --source-kind calendar --place "Red Bridge"', 'calendar://');
  run('reminders_add', 'eidx source add --kind reminders ~/Demo/Apps/tasks.ics --name tasks', { env: quick });
  expectStep('reminders_sync', 'eidx sync --source tasks', 'indexed=1');
  expectStep('reminders_search', 'eidx search "in my reminders about taxes"', 'File quarterly taxes Status: open');
  run('contacts_add', 'eidx source add --kind contacts ~/Demo/Apps/people.vcf --name people', { env: quick });
  expectStep('contacts_sync', 'eidx sync --source people', 'indexed=1');
  expectStep('contacts_search', 'eidx search Sarah --source-kind contacts', 'Sarah Chen');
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
  expectStep('service', 'eidx peer service print --name desk', 'KeepAlive');

  const server = spawn(
    path.join(H, '.local/bin/eidx'),
    ['peer', 'serve', '--name', 'desk', '--bind', '127.0.0.1:0'],
    { env: desk, stdio: ['ignore', 'ignore', 'pipe'] },
  );
  const stopped = new Promise((resolve) => server.once('close', resolve));
  try {
    const address = await new Promise((resolve, reject) => {
      let log = '';
      server.on('error', reject);
      server.once('exit', () => reject(new Error('[capture] loopback server exited before startup')));
      server.stderr.on('data', (chunk) => {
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
    expectStep('peer_recent', 'eidx search "recent emails"', 'peer://desk/', raycast);
    run('peer_search', query + ' --limit 3', { env: laptop });
    const locator = steps.peer_search.out.match(/peer:\/\/desk\/notes:\/\/\S+/)?.[0];
    if (!locator || !steps.peer_search.out.includes('(recordings:ocr)')) {
      throw new Error('[capture] missing local or remote Match');
    }
    run('peer_peek', `eidx peek '${locator}' --max-chars 120`, { env: laptop });
    server.kill('SIGINT');
    await stopped;
    run('peer_offline', query + ' --limit 1', { env: laptop });
    run('peer_remove', 'eidx peer remove desk');
    if (JSON.stringify(snapshot()) !== JSON.stringify(before)) {
      throw new Error('[capture] changed Mac fixtures');
    }
  } finally {
    if (server.exitCode === null && server.signalCode === null) server.kill();
    await stopped;
  }
}

export async function runCapture({ repo, outDir, videoAssetsDir }) {
  fs.mkdirSync(outDir, { recursive: true });
  const EIDX = resolveEidxBin(repo);
  const RH = os.homedir();
  const cacheRoot = path.join(RH, '.cache/eidx-guide');
  const whisperReal = process.env.EIDX_GUIDE_WHISPER_MODEL || path.join(cacheRoot, 'whisper', WHISPER_NAME);
  if (whisperReal.startsWith(path.join(RH, '.local/share'))) {
    throw new Error('[capture] refuse to read models from ~/.local/share');
  }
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
    t = t
      .replaceAll('~/.local/share/everyindex/catalog.sqlite', '~/Demo/catalog.sqlite')
      .replaceAll('~/.local/share/everyindex/peers.json', '~/Demo/peers.json')
      .replace(/\u2014/g, '-');
    return t;
  };

  try {
    for (const l of LAYOUT) {
      const dst = path.join(H, l.to);
      fs.mkdirSync(dst, { recursive: true });
      for (const f of fs.readdirSync(path.join(repo, 'evals/corpus', l.from))) {
        fs.copyFileSync(path.join(repo, 'evals/corpus', l.from, f), path.join(dst, f));
      }
    }
    fs.mkdirSync(path.join(H, '.local/bin'), { recursive: true });
    fs.copyFileSync(EIDX, path.join(H, '.local/bin/eidx'));
    fs.chmodSync(path.join(H, '.local/bin/eidx'), 0o755);
    const dataDir = path.join(H, '.local/share/everyindex');
    fs.mkdirSync(path.join(dataDir, 'models'), { recursive: true });
    if (hasWhisper) fs.symlinkSync(whisperReal, path.join(dataDir, 'models', WHISPER_NAME));

    const env = Object.fromEntries(
      Object.entries(process.env).filter(
        ([k]) => !k.startsWith('EIDX_') && !k.startsWith('OE_') && !k.startsWith('UV_'),
      ),
    );
    const tailscale = path.join(H, '.local/bin/tailscale');
    const status = {
      BackendState: 'Running',
      Self: { ID: 'laptop', TailscaleIPs: ['100.64.0.1'] },
      Peer: {
        desk: { HostName: 'desk', OS: 'macOS', Online: true, TailscaleIPs: ['100.64.0.2'] },
        studio: { HostName: 'studio', OS: 'linux', Online: false, TailscaleIPs: ['100.64.0.3'] },
      },
    };
    fs.writeFileSync(
      tailscale,
      `#!/bin/sh\n[ "$*" = "status --json" ] || exit 1\nprintf '%s' '${JSON.stringify(status)}'\n`,
      { mode: 0o700 },
    );
    Object.assign(env, uvEnv, {
      EIDX_TAILSCALE_BIN: tailscale,
      EIDX_HELPER_DIR: helperDir,
      EIDX_WARM_HELPER: '0',
      HOME: H,
      PATH: [
        path.join(H, '.local/bin'),
        '/opt/homebrew/bin',
        '/usr/local/bin',
        '/usr/bin',
        '/bin',
        '/usr/sbin',
        '/sbin',
      ].join(':'),
    });

    const steps = {};
    const run = (key, display, { hidden = false, allowFail = false, shell = false, env: commandEnv = env } = {}) => {
      let r;
      const t0 = performance.now();
      if (shell) {
        r = spawnSync('/bin/sh', ['-c', `{\n${display}\n} 2>&1`], {
          cwd: repo,
          env: commandEnv,
          encoding: 'utf8',
          maxBuffer: 64 * 1024 * 1024,
        });
      } else {
        const argv = parseCommand(display, H);
        const bin = argv[0] === 'eidx' ? path.join(H, '.local/bin/eidx') : argv[0] === 'cp' ? '/bin/cp' : null;
        if (!bin) throw new Error(`unsupported command: ${argv[0]}`);
        r = spawnSync('/bin/sh', ['-c', 'exec "$0" "$@" 2>&1', bin, ...argv.slice(1)], {
          cwd: repo,
          env: commandEnv,
          encoding: 'utf8',
          maxBuffer: 64 * 1024 * 1024,
          input: '',
        });
      }
      const ms = performance.now() - t0;
      if (r.status !== 0 && !allowFail) {
        throw new Error(`[capture] ${key} failed (${r.status}):\n${scrub(r.stdout)}`);
      }
      const raw = r.stdout;
      if (!hidden) {
        steps[key] = { display: scrub(display), out: scrub(raw).replace(/\s+$/, ''), ms: Math.round(ms) };
      }
      process.stdout.write(`  captured ${key} (${(ms / 1000).toFixed(2)} s)\n`);
      return raw;
    };
    const json = (key, display) => JSON.parse(run(key, display, { hidden: true }));

    run('setup', 'eidx setup --dry-run');
    run('setup_json', 'eidx setup --dry-run --json');
    run('discover', 'eidx peer discover');
    run('online', 'eidx peer discover --online-only');

    for (const l of LAYOUT) run(`add_${l.name}`, `eidx source add ~/${l.to} --name ${l.name}`);
    const before = fingerprint(H);
    const whisperFlag = hasWhisper ? ` \\\n  --whisper-model ~/.local/share/everyindex/models/${WHISPER_NAME}` : '';
    run('sync1', `eidx --visual${whisperFlag} \\\n  sync`);
    run('sync2', `eidx --visual${whisperFlag} \\\n  sync`);
    const after = fingerprint(H);
    const filesModified =
      Object.keys(before).filter((k) => before[k] !== after[k]).length +
      Object.keys(after).filter((k) => !(k in before)).length;
    const corpusHashes = new Set(Object.values(before).map((v) => v.split(':')[0]));
    const catalogFiles = () => walk(dataDir).filter((f) => !f.includes('/models/'));
    const filesCopied = catalogFiles().filter((f) => corpusHashes.has(sha1(f))).length;
    const catalogBytes = fs.statSync(path.join(dataDir, 'catalog.sqlite')).size;
    const corpusBytes = Object.keys(before).reduce((a, rel) => a + fs.statSync(path.join(H, rel)).size, 0);

    const keyframe = captureSearchExamples({ run, json, steps, scrub, outDir });
    run('status', 'eidx status');

    // Hybrid search + warm helpers
    const warm = { ...env, EIDX_WARM_HELPER: '1' };
    run('search_text', 'eidx --visual search "canary 503" --limit 4', { env: warm });
    run('search_visual', 'eidx --visual search "red and white striped lighthouse over dark ocean waves" --limit 2', { env: warm });
    run('helper_status', 'eidx helper status', { env: warm });
    run('helper_stop', 'eidx helper stop', { env: warm });
    run('helper_idle', 'eidx helper status', { env: warm });
    run('search_speech', 'eidx --visual search "reimbursement ledger approved" --limit 2');
    run('search_image', 'eidx --visual search --image ~/Pictures/Art/sunset_mountain_landscape.png --limit 2');
    const speech = json('search_speech_json', 'eidx --visual --json search "reimbursement ledger approved" --limit 2');
    const tr = speech.find((m) => m.interpretation_kind === 'transcript');
    const homeRel = (loc) => '~/"' + path.relative(H, loc) + '"';
    if (tr) run('peek_transcript', `eidx peek ${homeRel(tr.locator)} --transcript`);

    // Real MCP tools/call capture (search + peek over JSON-RPC stdio) for the product film + MCP guide.
    const mcpCallRaw = run(
      'mcp_call_ledger',
      `eidx --no-semantic --no-rerank mcp serve 2>/dev/null <<'EOF'
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search","arguments":{"query":"ledger 7742","kinds":["video"],"limit":2}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"peek","arguments":{"locator":"${path.join(H, 'Movies/Recordings/product_demo_clip.mp4#15000-30000')}","views":["ocr","keyframe"],"max_chars":260,"keyframe_max_dim":960}}}
EOF`,
      { shell: true, hidden: true },
    );
    const mcpResponses = mcpCallRaw
      .trim()
      .split('\n')
      .filter(Boolean)
      .map((line) => JSON.parse(scrub(line)));
    const mcpSearchPayload = JSON.parse(
      mcpResponses.find((r) => r.id === 2)?.result?.content?.find((c) => c.type === 'text')?.text || '{}',
    );
    const mcpPeekTextBlock = mcpResponses
      .find((r) => r.id === 3)
      ?.result?.content?.find((c) => c.type === 'text')?.text || '';
    const mcpPeekImageBlock = mcpResponses
      .find((r) => r.id === 3)
      ?.result?.content?.find((c) => c.type === 'image');

    // Clef triage (run live if local Ollama with clefModel is running; otherwise reuse verified
    // synthetic corpus capture from guide/captures/session.json so capture never fakes output).
    let board;
    let choice;
    let clutterSelected;
    let screensEvaluated;
    let clefReusedFromBaselineSession = false;
    if (hasLocalOllama(clefModel)) {
      const instr = `--instructions "${CLUTTER_Q}"`;
      const all = json('triage_all_json', `eidx --clef-model ${clefModel} --json triage --source screens --all --question is_throwaway_clutter --kind noul ${instr}`);
      board = all.selected.map((s) => {
        const d = s.decisions[0];
        return { name: scrub(s.matched.relative_path), outcome: d.outcome, pYes: d.probabilities.yes, confidence: d.confidence };
      });
      clutterSelected = all.selected.filter((s) => s.decisions[0].outcome === 'yes' && s.decisions[0].confidence >= 0.8).length;
      screensEvaluated = all.evaluated;
      run('triage_select', `eidx --clef-model ${clefModel} triage --source screens --all \\\n  --question is_throwaway_clutter --kind noul \\\n  --expect yes --min-confidence 0.80 \\\n  ${instr}`);
      const receipt = `~/"Desktop/Screens/Receipt Scan 2026-10-14.png"`;
      const choiceArgs = '--question bucket --kind choice --option receipt --option reference --option debug --option personal --instructions "Which bucket does this Item belong in?"';
      run('triage_choice', `eidx --clef-model ${clefModel} triage --no-persist --locator ${receipt} \\\n  --question bucket --kind choice \\\n  --option receipt --option reference --option debug --option personal \\\n  --instructions "Which bucket does this Item belong in?"`);
      const ch = json('triage_choice_json', `eidx --clef-model ${clefModel} --json triage --no-persist --locator ${receipt} ${choiceArgs}`).selected[0].decisions[0];
      choice = { outcome: ch.outcome, confidence: ch.confidence, probabilities: ch.probabilities };
      run('search_decision', 'eidx search --decision is_throwaway_clutter=yes --min-confidence 0.80');
    } else {
      const legacy = JSON.parse(fs.readFileSync(path.join(repo, 'guide/captures/session.json'), 'utf8'));
      steps.triage_select = legacy.steps.triage_select;
      steps.triage_choice = legacy.steps.triage_choice;
      steps.search_decision = legacy.steps.search_decision;
      board = legacy.board;
      choice = legacy.choice;
      clutterSelected = legacy.facts.clutterSelected;
      screensEvaluated = legacy.facts.screensEvaluated;
      clefReusedFromBaselineSession = true;
      process.stdout.write('  note: local Ollama not running; reused verified synthetic Clef triage session from guide/captures/session.json\n');
    }
    const afterTriage = fingerprint(H);
    const triageUnchanged = JSON.stringify(after) === JSON.stringify(afterTriage);

    // Watch + launchd
    const beforeWatch = fingerprint(H);
    const dog = spawn('/bin/sh', ['-c', `sleep 240; pkill -f '[e]idx --visual watch --max-runs 2' 2>/dev/null`], {
      detached: true,
      stdio: 'ignore',
    });
    run(
      'watch',
      `eidx --visual watch --max-runs 2 &\nsleep 3\ncp ~/Pictures/Art/qr_code_terminal_demo.png ~/"Desktop/Screens/Screenshot 2026-12-06 at 9.15.02${NNBSP}AM.png"\nwait`,
      { shell: true },
    );
    try { process.kill(-dog.pid); } catch { try { dog.kill(); } catch {} }
    run('launchd', 'eidx --visual launchd install --no-load');
    const plistPath = path.join(H, 'Library/LaunchAgents/com.everyindex.sync.plist');
    const plist = scrub(fs.readFileSync(plistPath, 'utf8'));
    const afterWatch = fingerprint(H);
    const watchAdded = Object.keys(afterWatch).filter((k) => !(k in beforeWatch));
    const watchUnchanged = watchAdded.length === 1 && Object.keys(beforeWatch).every((k) => beforeWatch[k] === afterWatch[k]);

    // MCP setup + tools/list
    run('mcp_setup', 'eidx mcp setup');
    const listRaw = run(
      'mcp_tools_json',
      `eidx mcp serve 2>/dev/null <<'EOF' | jq -c '.result.tools // empty'\n{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}\n{"jsonrpc":"2.0","id":2,"method":"tools/list"}\nEOF`,
      { shell: true, hidden: true },
    );
    const list = JSON.parse(listRaw.trim());
    run(
      'mcp_serve',
      `eidx mcp serve <<'EOF' | \\\n  jq -c '.result.tools[]? | {name, readOnlyHint: .annotations.readOnlyHint,\n    destructiveHint: .annotations.destructiveHint}'\n{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}\n{"jsonrpc":"2.0","id":2,"method":"tools/list"}\nEOF`,
      { shell: true },
    );
    const mcpTools = list.map((t) => ({
      name: t.name,
      title: t.annotations?.title || '',
      readOnly: t.annotations?.readOnlyHint === true,
      destructive: t.annotations?.destructiveHint === true,
      idempotent: t.annotations?.idempotentHint === true,
      openWorld: t.annotations?.openWorldHint === true,
      params: Object.keys(t.inputSchema?.properties || {}),
    }));

    // Maintenance (scratch Source)
    const scratchDir = path.join(H, 'Documents/Scratch');
    fs.mkdirSync(scratchDir, { recursive: true });
    fs.writeFileSync(path.join(scratchDir, 'scratch-note.txt'), 'Throwaway note used only to show eidx source remove.\n');
    for (const f of fs.readdirSync(path.join(H, 'Desktop/Screens'))) {
      fs.copyFileSync(path.join(H, 'Desktop/Screens', f), path.join(scratchDir, `scratch-${f}`));
    }
    run('add_scratch', 'eidx source add ~/Documents/Scratch --name scratch', { hidden: true });
    run('sync_scratch', `eidx --visual${whisperFlag} sync --source scratch`, { hidden: true });
    run('source_remove', 'eidx source remove scratch');
    const scratchStillThere = fs.existsSync(path.join(scratchDir, 'scratch-note.txt'));
    run('compact', 'eidx compact');
    const versionOut = run('version', 'eidx --version', { hidden: true }).trim();
    run('completions', 'eidx completions zsh | head -n 6', { shell: true });

    // Mac apps, Contacts, Calendar, Reminders, Markdown, Office/Mail, Tailnet loopback peer
    await captureMacAndPeer({ H, repo, env, run, steps, whisperFlag });

    // NEW v0.9.0+ real captures: config.toml + systemd + loopback HTTP, Executor + Directory, Portable chats + Reading highlights
    await captureConfigAndLinux({ H, env, run, steps });
    const execDirMeta = await captureExecutorAndDirectory({ H, env, run, steps, scrub });
    await captureSeedArchivesAndReading({ H, repo, env, run, steps });

    const final = fingerprint(H);
    const sumField = (txt, f) => [...txt.matchAll(new RegExp(`${f}=(\\d+)`, 'g'))].reduce((a, m) => a + Number(m[1]), 0);
    const session = {
      schema: 4,
      capturedOn: new Date().toISOString().slice(0, 10),
      clefModel,
      clefReusedFromBaselineSession,
      whisper: hasWhisper,
      steps,
      keyframe,
      board,
      choice,
      plist,
      mcp: {
        tools: mcpTools,
        searchLedger: mcpSearchPayload,
        peekLedgerText: scrub(mcpPeekTextBlock),
        peekLedgerHasImage: Boolean(mcpPeekImageBlock?.data),
      },
      executorDirectory: execDirMeta,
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
        screensEvaluated,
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
      if (text.includes(bad)) {
        throw new Error(`[capture] scrub failed: found ${bad === RH ? 'real home path' : bad}`);
      }
    }
    fs.mkdirSync(outDir, { recursive: true });
    fs.writeFileSync(path.join(outDir, 'session.json'), text + '\n');

    if (videoAssetsDir) {
      fs.mkdirSync(videoAssetsDir, { recursive: true });
      fs.copyFileSync(path.join(outDir, 'keyframe.jpg'), path.join(videoAssetsDir, 'keyframe.jpg'));
      fs.copyFileSync(path.join(repo, 'evals/corpus/photos/ocean_lighthouse_art.png'), path.join(videoAssetsDir, 'lighthouse.png'));
      const evidence = {
        capturedOn: session.capturedOn,
        version: session.facts.version,
        facts: {
          sources: session.facts.sources,
          itemsIndexed: session.facts.itemsIndexed,
          filesCopied: session.facts.filesCopied,
          filesModified: session.facts.filesModified,
          catalogMb: Number((session.facts.catalogBytes / (1024 * 1024)).toFixed(1)),
          sync2Ms: session.facts.sync2Ms,
        },
        status: steps.status,
        searchOcr: steps.search_ocr,
        searchVisual: steps.search_visual,
        raycast: steps.raycast,
        calendarSearch: steps.calendar_search,
        mailSearch: steps.mail_search,
        memoSearch: steps.memo_search,
        peekKeyframe: steps.peek_keyframe,
        keyframe: session.keyframe,
        mcpServe: steps.mcp_serve,
        mcpTools: session.mcp.tools,
        mcpSearchLedger: session.mcp.searchLedger,
        mcpPeekLedgerText: session.mcp.peekLedgerText,
        executorDiscover: steps.executor_discover,
        executorDiscoverLedger: steps.executor_discover_ledger,
        executorPeekJson: steps.executor_peek_json,
        directoryOverlay: steps.directory_overlay,
        directorySuggestInbox: steps.directory_suggest_inbox,
        configShow: steps.config_show,
        systemdPrint: steps.systemd_print,
      };
      const evText = JSON.stringify(evidence, null, 2);
      for (const bad of [RH, T, 'eidx-guide-', '/Users/']) {
        if (evText.includes(bad)) throw new Error('[capture] video evidence scrub failed');
      }
      fs.writeFileSync(path.join(videoAssetsDir, 'evidence.json'), evText + '\n');
    }
    return session;
  } finally {
    const cleanup = spawnSync(EIDX, ['helper', 'stop'], {
      env: { HOME: H, EIDX_HELPER_DIR: helperDir },
      encoding: 'utf8',
    });
    fs.rmSync(T, { recursive: true, force: true });
    fs.rmSync(helperDir, { recursive: true, force: true });
    if (cleanup.status !== 0) {
      throw new Error(`[capture] helper cleanup failed: ${cleanup.stderr}`);
    }
  }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const repo = path.resolve(path.dirname(new URL(import.meta.url).pathname), '../..');
  const outDir = path.join(repo, 'guides/captures');
  const videoAssetsDir = path.join(repo, 'guides/video/assets');
  runCapture({ repo, outDir, videoAssetsDir })
    .then((s) => {
      console.log(`Capture complete: eidx ${s.facts.version}, ${Object.keys(s.steps).length} steps, filesModified=${s.facts.filesModified}, filesCopied=${s.facts.filesCopied}`);
    })
    .catch((err) => {
      console.error(err.stack || err.message);
      process.exit(1);
    });
}
