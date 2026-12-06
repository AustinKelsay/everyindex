// Runs the real ./target/release/oe binary against a throwaway copy of the
// committed synthetic evals/corpus/ inside a temp HOME, then scrubs every
// captured line to clean display paths. Nothing here touches the Owner's real
// Catalog, Desktop, Downloads, or Pictures.
import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const NNBSP = ' ';
const CLUTTER_Q = 'Is this temporary throwaway clutter safe to archive?';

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

function fingerprint(H) {
  const map = {};
  for (const l of LAYOUT) {
    const root = path.join(H, l.to);
    for (const f of walk(root)) {
      map[path.relative(H, f)] = crypto.createHash('sha1').update(fs.readFileSync(f)).digest('hex');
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

export function runCapture({ repo, outDir }) {
  const OE = path.join(repo, 'target/release/oe');
  if (!fs.existsSync(OE)) throw new Error('Missing target/release/oe; run: cargo build --release --bin oe');
  const RH = os.homedir();
  const T = fs.realpathSync(fs.mkdtempSync('/tmp/oe-guide-'));
  const H = path.join(T, 'home');
  const clefModel = process.env.OE_GUIDE_CLEF_MODEL || 'clef';
  const whisperReal = path.join(RH, '.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin');
  const hasWhisper = fs.existsSync(whisperReal);

  const scrub = (s) => {
    let t = String(s);
    for (const [from, to] of [
      [H, '~'],
      [H.replace(/^\/private/, ''), '~'],
      [T, '/tmp/oe-guide'],
      [T.replace(/^\/private/, ''), '/tmp/oe-guide'],
      [repo, '/workspace/organize-everything'],
      [RH, '~'],
    ]) t = t.split(from).join(to);
    // The CLI uses an em-dash as a list separator and in one notice; plates use an ASCII hyphen.
    t = t.replace(/—/g, '-');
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
    fs.mkdirSync(path.join(H, '.local/bin'), { recursive: true });
    fs.symlinkSync(OE, path.join(H, '.local/bin/oe'));
    const dataDir = path.join(H, '.local/share/organize-everything');
    fs.mkdirSync(path.join(dataDir, 'models'), { recursive: true });
    if (hasWhisper) fs.symlinkSync(whisperReal, path.join(dataDir, 'models/ggml-large-v3-turbo-q5_0.bin'));

    const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('OE_')));
    Object.assign(env, {
      HOME: H,
      PATH: `${path.join(H, '.local/bin')}:${process.env.PATH}`,
      UV_CACHE_DIR: process.env.UV_CACHE_DIR || path.join(RH, '.cache/uv'),
      UV_PYTHON_INSTALL_DIR: process.env.UV_PYTHON_INSTALL_DIR || path.join(RH, '.local/share/uv/python'),
      HF_HOME: process.env.HF_HOME || path.join(RH, '.cache/huggingface'),
    });

    const steps = {};
    const run = (key, display, { hidden = false, allowFail = false } = {}) => {
      const argv = parseCommand(display, H);
      const bin = argv[0] === 'oe' ? path.join(H, '.local/bin/oe') : argv[0] === 'cp' ? '/bin/cp' : null;
      if (!bin) throw new Error(`unsupported command: ${argv[0]}`);
      const t0 = performance.now();
      const r = spawnSync('/bin/sh', ['-c', 'exec "$0" "$@" 2>&1', bin, ...argv.slice(1)], {
        cwd: repo, env, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024,
      });
      const ms = performance.now() - t0;
      if (r.status !== 0 && !allowFail) throw new Error(`[capture] ${key} failed (${r.status}):\n${scrub(r.stdout)}`);
      const raw = r.stdout;
      if (!hidden) steps[key] = { display: scrub(display), out: scrub(raw).replace(/\s+$/, ''), ms: Math.round(ms) };
      process.stdout.write(`  captured ${key} (${(ms / 1000).toFixed(2)} s)\n`);
      return raw;
    };
    const json = (key, display) => JSON.parse(run(key, display, { hidden: true }));

    // 2. Sources + sync.
    for (const l of LAYOUT) run(`add_${l.name}`, `oe source add ~/${l.to} --name ${l.name}`);
    const before = fingerprint(H);
    const whisperFlag = hasWhisper ? ' \\\n  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin' : '';
    run('sync1', `oe --visual${whisperFlag} \\\n  sync`);
    run('sync2', `oe --visual${whisperFlag} \\\n  sync`);
    const after = fingerprint(H);
    const sourcesUnchanged = JSON.stringify(before) === JSON.stringify(after);
    // A "copy" is any file under the Catalog folder whose bytes match a Source Item.
    const corpusHashes = new Set(Object.values(before));
    const dataFiles = walk(dataDir).filter((f) => !f.includes('/models/')
      && corpusHashes.has(crypto.createHash('sha1').update(fs.readFileSync(f)).digest('hex')));
    const catalogBytes = fs.statSync(path.join(dataDir, 'catalog.sqlite')).size;
    const corpusBytes = Object.keys(before).reduce((a, rel) => a + fs.statSync(path.join(H, rel)).size, 0);

    // 3. Search (human output for the plate, JSON for locators).
    run('search_text', 'oe --visual search "canary 503" --limit 4');
    run('search_visual', 'oe --visual search "red and white striped lighthouse over dark ocean waves" --limit 3');
    run('search_speech', 'oe --visual search "reimbursement ledger approved" --limit 3');
    const canary = json('search_text_json', 'oe --visual --json search "canary 503" --limit 4');
    const seg = canary.find((m) => m.media_kind === 'video' && m.segment_id != null);
    const speech = json('search_speech_json', 'oe --visual --json search "reimbursement ledger approved" --limit 3');
    const tr = speech.find((m) => m.interpretation_kind === 'transcript');
    const homeRel = (loc) => '~/"' + path.relative(H, loc) + '"';

    // 4. Peek.
    const segLoc = seg.locator;
    run('peek_keyframe', `oe peek ${homeRel(segLoc)} --keyframe`);
    const kf = json('peek_keyframe_json', `oe --json peek ${homeRel(segLoc)} --keyframe`);
    fs.writeFileSync(path.join(outDir, 'keyframe.jpg'), Buffer.from(kf.keyframe.data_base64, 'base64'));
    const keyframe = { ...kf.keyframe, data_base64: undefined, locator: scrub(kf.segment.timestamp_locator) };
    if (tr) run('peek_transcript', `oe peek ${homeRel(tr.locator)} --transcript`);

    // 5. Clef triage.
    const instr = `--instructions "${CLUTTER_Q}"`;
    const all = json('triage_all_json', `oe --clef-model ${clefModel} --json triage --source screens --all --question is_throwaway_clutter --kind noul ${instr}`);
    const board = all.selected.map((s) => {
      const d = s.decisions[0];
      return {
        name: scrub(s.matched.relative_path),
        outcome: d.outcome,
        pYes: d.probabilities.yes,
        confidence: d.confidence,
      };
    });
    run('triage_select', `oe --clef-model ${clefModel} triage --source screens --all \\\n  --question is_throwaway_clutter --kind noul \\\n  --expect yes --min-confidence 0.80 \\\n  ${instr}`);
    const receipt = `~/"Desktop/Screens/Receipt Scan 2026-10-14.png"`;
    run('triage_choice', `oe --clef-model ${clefModel} triage --locator ${receipt} \\\n  --question bucket --kind choice \\\n  --option receipt --option reference --option debug --option personal \\\n  --instructions "Which folder bucket does this Item belong in?"`);
    const choice = json('triage_choice_json', `oe --clef-model ${clefModel} --json triage --no-persist --locator ${receipt} --question bucket --kind choice --option receipt --option reference --option debug --option personal --instructions "Which folder bucket does this Item belong in?"`).selected[0].decisions[0];
    const alert = `~/"Desktop/Screens/Screenshot 2026-11-18 at 9.42.10${NNBSP}AM.png"`;
    run('triage_score', `oe --clef-model ${clefModel} triage --locator ${alert} \\\n  --question urgency --kind score --min 0 --max 10 \\\n  --instructions "How urgent is this for an on-call engineer?"`);
    run('search_decision', 'oe search --decision is_throwaway_clutter=yes --min-confidence 0.80');

    // 6. Approval policy, plan, execute, undo.
    fs.mkdirSync(path.join(H, '.config/oe'), { recursive: true });
    const policyPath = path.join(H, '.config/oe/policy.toml');
    const archive = path.join(H, 'Desktop/Screens/_ClutterArchive');
    const policyText = `mode = "auto_rules"

[[auto_approve_rules]]
name = "auto-archive-clutter"
action_kinds = ["archive"]
source_name = "screens"
destination_prefix = "${archive}"

[auto_approve_rules.decision]
question_key = "is_throwaway_clutter"
expected_outcome = "yes"
min_confidence = 0.80
`;
    fs.writeFileSync(policyPath, policyText);
    const selected = all.selected.filter((s) => s.decisions[0].outcome === 'yes' && s.decisions[0].confidence >= 0.8);
    if (!selected.length) throw new Error('No clutter cleared the 0.80 bar; cannot demo auto-approval');
    const archiveArgs = selected.map((s) => `--archive ${homeRel(s.matched.locator)}`).join(' \\\n  ');
    const proposeOut = run('propose_auto', `oe plan propose --policy ~/.config/oe/policy.toml \\\n  ${archiveArgs} \\\n  --dest ~/Desktop/Screens/_ClutterArchive --note "Archive high-confidence clutter"`);
    const planId = proposeOut.match(/Plan (plan-[\w-]+)/)[1];
    run('propose_keeper', `oe plan propose --policy ~/.config/oe/policy.toml \\\n  --archive ~/"Desktop/Screens/Tax Summary 2025 Reference.png" \\\n  --dest ~/Desktop/Screens/_ClutterArchive`);
    run('execute', `oe plan execute ${planId}`);
    const archivedCount = fs.readdirSync(archive).length;
    run('journal', `oe plan journal --plan ${planId}`);
    run('undo', `oe undo --plan ${planId}`);
    const restored = selected.every((s) => fs.existsSync(s.matched.locator)) && fs.readdirSync(archive).length === 0;

    // 7. Always-on + MCP.
    run('drop_new', `cp ~/Pictures/Art/qr_code_terminal_demo.png ~/"Desktop/Screens/Screenshot 2026-12-06 at 9.15.02${NNBSP}AM.png"`);
    run('watch', 'oe --visual watch --interval-secs 2 --max-runs 2');
    run('launchd', 'oe --visual launchd install --interval-secs 300 --no-load');
    run('mcp_setup', 'oe mcp setup --policy ~/.config/oe/policy.toml --policy-only-execution');

    const sync1 = steps.sync1.out;
    const sumField = (txt, f) => [...txt.matchAll(new RegExp(`${f}=(\\d+)`, 'g'))].reduce((a, m) => a + Number(m[1]), 0);
    const session = {
      schema: 1,
      capturedOn: new Date().toISOString().slice(0, 10),
      clefModel,
      whisper: hasWhisper,
      steps,
      policy: scrub(policyText),
      keyframe,
      board,
      choice: { outcome: choice.outcome, confidence: choice.confidence, probabilities: choice.probabilities },
      planId,
      facts: {
        sources: LAYOUT.length,
        itemsIndexed: sumField(sync1, 'indexed'),
        idleSkipped: sumField(steps.sync2.out, 'skipped'),
        idleIndexed: sumField(steps.sync2.out, 'indexed'),
        sync1Ms: steps.sync1.ms,
        sync2Ms: steps.sync2.ms,
        filesCopied: dataFiles.length,
        catalogFolder: walk(dataDir).filter((f) => !f.includes('/models/')).map((f) => scrub(f)),
        sourcesUnchanged,
        catalogBytes,
        corpusBytes,
        archivedCount,
        restored,
        clutterSelected: selected.length,
        screensEvaluated: all.evaluated,
      },
    };
    const text = JSON.stringify(session, null, 2);
    for (const bad of [RH, T, 'oe-guide-', '/Users/']) {
      if (text.includes(bad)) throw new Error(`[capture] scrub failed: found ${bad === RH ? 'real home path' : bad}`);
    }
    fs.writeFileSync(path.join(outDir, 'session.json'), text + '\n');
    return session;
  } finally {
    fs.rmSync(T, { recursive: true, force: true });
  }
}
