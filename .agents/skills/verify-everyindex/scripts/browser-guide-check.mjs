#!/usr/bin/env node
// Verify the static HTML visual guide (guide/index.html) using headless Ardia
// via CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation (disposable profile,
// never Google Chrome). Captures a PNG screenshot and DOM/console proof JSON.
//
// Usage:
//   CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation \
//     node .agents/skills/verify-everyindex/scripts/browser-guide-check.mjs \
//     --out-dir /tmp/eidx-verify-evidence-<RUN_ID>/guide

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, '../../../..');

function parseArgs(argv) {
  const opts = {
    html: path.join(REPO_ROOT, 'guide', 'index.html'),
    outDir: '',
    width: 1280,
    height: 800,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--out-dir') opts.outDir = argv[++i];
    else if (arg === '--html') opts.html = argv[++i];
    else if (arg === '--width') opts.width = Number(argv[++i]);
    else if (arg === '--height') opts.height = Number(argv[++i]);
    else throw new Error(`Unknown flag: ${arg}`);
  }
  if (!opts.outDir) throw new Error('--out-dir is required');
  return opts;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (!fs.existsSync(opts.html)) {
    throw new Error(`HTML guide not found: ${opts.html}`);
  }
  fs.mkdirSync(opts.outDir, { recursive: true });

  const executable = process.env.CHROME_BIN || '/Users/plebdev/.local/bin/ardia-automation';
  if (/google chrome/i.test(executable)) {
    throw new Error(`Refusing Google Chrome executable: ${executable}. Use Ardia via CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation.`);
  }
  if (!fs.existsSync(executable)) {
    throw new Error(`Browser launcher not found: ${executable}`);
  }

  const profileDir = fs.mkdtempSync(path.join(os.tmpdir(), 'eidx-verify-ardia-'));
  const proc = spawn(
    executable,
    [
      '--headless=new',
      '--remote-debugging-port=0',
      `--user-data-dir=${profileDir}`,
      '--hide-scrollbars',
      '--mute-audio',
      '--no-first-run',
      '--no-default-browser-check',
      '--allow-file-access-from-files',
      'about:blank',
    ],
    { stdio: 'ignore' },
  );

  const cleanup = () => {
    try { proc.kill('SIGTERM'); } catch {}
    try { fs.rmSync(profileDir, { recursive: true, force: true }); } catch {}
  };

  try {
    const portFile = path.join(profileDir, 'DevToolsActivePort');
    let port;
    for (let i = 0; i < 200; i += 1) {
      if (fs.existsSync(portFile)) {
        const first = fs.readFileSync(portFile, 'utf8').split('\n')[0].trim();
        if (first) { port = Number(first); break; }
      }
      await sleep(50);
    }
    if (!port) throw new Error('Ardia DevToolsActivePort did not appear within 10s');

    const tabRes = await fetch(`http://127.0.0.1:${port}/json/new?about:blank`, { method: 'PUT' });
    const tab = await tabRes.json();
    const ws = new WebSocket(tab.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      ws.onopen = resolve;
      ws.onerror = reject;
    });

    let seq = 0;
    const pending = new Map();
    const listeners = new Map();
    const runtimeErrors = [];

    ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
      if (msg.id && pending.has(msg.id)) {
        const { resolve, reject, method } = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.error) reject(new Error(`${method}: ${msg.error.message}`));
        else resolve(msg.result);
      } else if (msg.method) {
        if (msg.method === 'Runtime.exceptionThrown') {
          runtimeErrors.push(
            msg.params?.exceptionDetails?.exception?.description
            || msg.params?.exceptionDetails?.text
            || 'unknown runtime exception',
          );
        }
        for (const fn of listeners.get(msg.method) || []) fn(msg.params);
      }
    });

    const send = (method, params = {}) => {
      const id = ++seq;
      ws.send(JSON.stringify({ id, method, params }));
      return new Promise((resolve, reject) => {
        const timer = setTimeout(() => {
          pending.delete(id);
          reject(new Error(`${method} timed out`));
        }, 30000);
        pending.set(id, {
          resolve: (v) => { clearTimeout(timer); resolve(v); },
          reject: (e) => { clearTimeout(timer); reject(e); },
          method,
        });
      });
    };

    const once = (method) => new Promise((resolve) => {
      const fn = (params) => {
        listeners.set(method, (listeners.get(method) || []).filter((f) => f !== fn));
        resolve(params);
      };
      listeners.set(method, [...(listeners.get(method) || []), fn]);
    });

    await send('Page.enable');
    await send('Runtime.enable');
    await send('Emulation.setDeviceMetricsOverride', {
      width: opts.width,
      height: opts.height,
      deviceScaleFactor: 1,
      mobile: false,
    });

    const loaded = once('Page.loadEventFired');
    const url = pathToFileURL(path.resolve(opts.html)).href;
    await send('Page.navigate', { url });
    await loaded;

    const evalRes = await send('Runtime.evaluate', {
      expression: `(async () => {
        if (document.fonts) await document.fonts.ready;
        const sourced = [...document.images].filter((img) => Boolean(img.getAttribute('src')));
        sourced.forEach((img) => { img.loading = 'eager'; });
        await Promise.all(sourced.map((img) => (
          (img.complete && img.naturalWidth > 0)
            ? Promise.resolve()
            : new Promise((resolve) => {
                img.addEventListener('load', resolve, { once: true });
                img.addEventListener('error', resolve, { once: true });
                setTimeout(resolve, 10000);
              })
        )));
        return {
          title: document.title,
          h1: document.querySelector('h1')?.textContent?.trim() || null,
          headings: [...document.querySelectorAll('h1,h2')].map((el) => el.textContent.trim()).slice(0, 12),
          brokenImages: sourced.filter((img) => img.naturalWidth === 0).map((img) => img.getAttribute('src')),
          totalImages: sourced.length,
        };
      })()`,
      awaitPromise: true,
      returnByValue: true,
    });
    const dom = evalRes.result.value;

    const shot = await send('Page.captureScreenshot', { format: 'png' });
    const screenshotPath = path.join(opts.outDir, 'guide.png');
    fs.writeFileSync(screenshotPath, Buffer.from(shot.data, 'base64'));

    const report = {
      ok: runtimeErrors.length === 0 && Boolean(dom.title) && dom.brokenImages.length === 0,
      browser: executable,
      url,
      screenshot: screenshotPath,
      runtimeErrors,
      dom,
    };
    const reportPath = path.join(opts.outDir, 'guide-report.json');
    fs.writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);

    try { await send('Page.close'); } catch {}
    try { ws.close(); } catch {}
    if (!report.ok) process.exitCode = 1;
  } finally {
    cleanup();
  }
}

main().catch((err) => {
  process.stderr.write(`browser-guide-check: error: ${err.message}\n`);
  process.exit(1);
});
