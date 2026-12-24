// Minimal headless Ardia driver over the Chrome DevTools Protocol (no npm deps).
// Always launches Ardia via CHROME_BIN (defaulting to ~/.local/bin/ardia-automation)
// in a fresh disposable profile. Never launches Google Chrome.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

export function resolveArdiaExecutable() {
  const fromEnv = process.env.CHROME_BIN;
  if (fromEnv) {
    if (/google\s*chrome/i.test(fromEnv)) {
      throw new Error(`Refusing non-Ardia browser executable in CHROME_BIN: ${fromEnv}`);
    }
    return fromEnv;
  }
  const launcher = path.join(os.homedir(), '.local/bin/ardia-automation');
  if (fs.existsSync(launcher)) return launcher;
  return '/Applications/Ardia.app/Contents/MacOS/Ardia';
}

function createDisposableProfile() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'everyindex-ardia-'));
  fs.writeFileSync(
    path.join(dir, 'onboarding.json'),
    JSON.stringify({ version: 1, completedAt: Math.floor(Date.now() / 1000) * 1000 }) + '\n',
  );
  return {
    dir,
    env: {
      ...process.env,
      ARDIA_DATA_DIR: dir,
      ARDIA_BACKGROUND: '1',
    },
  };
}

class Page {
  constructor(ws, base, targetId) {
    this.ws = ws;
    this.base = base;
    this.targetId = targetId;
    this.id = 0;
    this.pending = new Map();
    this.listeners = new Map();
    this.errors = [];
    ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(typeof ev.data === 'string' ? ev.data : ev.data.toString());
      if (msg.id && this.pending.has(msg.id)) {
        const { resolve, reject, method } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) reject(new Error(`${method}: ${msg.error.message}`));
        else resolve(msg.result);
      } else if (msg.method) {
        if (msg.method === 'Runtime.exceptionThrown') {
          this.errors.push(
            msg.params.exceptionDetails?.exception?.description
              || msg.params.exceptionDetails?.text
              || 'Runtime exception',
          );
        } else if (msg.method === 'Runtime.consoleAPICalled' && msg.params?.type === 'error') {
          const text = (msg.params.args || [])
            .map((a) => a.value ?? a.description ?? a.type)
            .join(' ');
          this.errors.push(`console.error: ${text}`);
        }
        const ls = this.listeners.get(msg.method) || [];
        for (const fn of ls) fn(msg.params);
      }
    });
  }

  send(method, params = {}, timeoutMs = 120000) {
    const id = ++this.id;
    this.ws.send(JSON.stringify({ id, method, params }));
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${method} timed out`));
      }, timeoutMs);
      this.pending.set(id, {
        resolve: (v) => { clearTimeout(timer); resolve(v); },
        reject: (e) => { clearTimeout(timer); reject(e); },
        method,
      });
    });
  }

  once(method) {
    return new Promise((resolve) => {
      const fn = (p) => {
        this.listeners.set(method, (this.listeners.get(method) || []).filter((f) => f !== fn));
        resolve(p);
      };
      this.listeners.set(method, [...(this.listeners.get(method) || []), fn]);
    });
  }

  async setViewport(width, height, scale = 1, mobile = false) {
    await this.send('Emulation.setDeviceMetricsOverride', {
      width,
      height,
      deviceScaleFactor: scale,
      mobile,
    });
  }

  async goto(fileOrUrl, { settleMs = 60 } = {}) {
    this.errors = [];
    const url = /^[a-z]+:/.test(fileOrUrl) ? fileOrUrl : pathToFileURL(fileOrUrl).href;
    const loaded = this.once('Page.loadEventFired');
    await this.send('Page.navigate', { url });
    let timer;
    try {
      await Promise.race([
        loaded,
        new Promise((_, reject) => {
          timer = setTimeout(() => reject(new Error(`load timed out: ${url.slice(0, 120)}`)), 30000);
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }
    await this.eval(`(async () => {
      await document.fonts.ready;
      const imgs = [...document.images].filter((i) => i.getAttribute('src'));
      imgs.forEach((i) => { i.loading = 'eager'; });
      await Promise.all(imgs.map((i) => (i.complete && i.naturalWidth) ? 1 : new Promise((r) => {
        i.addEventListener('load', r, { once: true });
        i.addEventListener('error', r, { once: true });
        setTimeout(r, 15000);
      })));
      await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
      return 1;
    })()`);
    if (settleMs > 0) await sleep(settleMs);
  }

  async eval(expression) {
    const r = await this.send('Runtime.evaluate', {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (r.exceptionDetails) {
      throw new Error(
        `eval failed: ${r.exceptionDetails.exception?.description || r.exceptionDetails.text}`,
      );
    }
    return r.result.value;
  }

  async screenshot(outPath, width, height) {
    const r = await this.send('Page.captureScreenshot', {
      format: 'png',
      clip: { x: 0, y: 0, width, height, scale: 1 },
      captureBeyondViewport: false,
    });
    fs.writeFileSync(outPath, Buffer.from(r.data, 'base64'));
  }

  async pdf(outPath) {
    const r = await this.send('Page.printToPDF', {
      paperWidth: 13.3333,
      paperHeight: 7.5,
      marginTop: 0,
      marginBottom: 0,
      marginLeft: 0,
      marginRight: 0,
      printBackground: true,
      preferCSSPageSize: true,
      displayHeaderFooter: false,
    });
    fs.writeFileSync(outPath, Buffer.from(r.data, 'base64'));
  }

  async close() {
    try { await this.send('Page.close', {}, 5000); } catch {}
    try { this.ws.close(); } catch {}
    await sleep(80);
  }
}

export async function launchArdia() {
  const executable = resolveArdiaExecutable();
  const { dir: userDataDir, env } = createDisposableProfile();
  const proc = spawn(
    executable,
    [
      '--headless=new',
      '--remote-debugging-port=0',
      `--user-data-dir=${userDataDir}`,
      '--hide-scrollbars',
      '--mute-audio',
      '--no-first-run',
      '--no-default-browser-check',
      '--run-all-compositor-stages-before-draw',
      '--disable-gpu',
      '--disable-gpu-compositing',
      '--force-color-profile=srgb',
      '--allow-file-access-from-files',
      'about:blank',
    ],
    { env, stdio: 'ignore' },
  );
  const portFile = path.join(userDataDir, 'DevToolsActivePort');
  let port;
  for (let i = 0; i < 240; i++) {
    if (fs.existsSync(portFile)) {
      const txt = fs.readFileSync(portFile, 'utf8').split('\n')[0].trim();
      if (txt) {
        port = Number(txt);
        break;
      }
    }
    await sleep(50);
  }
  if (!port) {
    proc.kill();
    fs.rmSync(userDataDir, { recursive: true, force: true });
    throw new Error(`Ardia DevTools did not start via ${executable}`);
  }
  const base = `http://127.0.0.1:${port}`;
  return {
    executable,
    async newPage() {
      const res = await fetch(`${base}/json/new?about:blank`, { method: 'PUT' });
      const tab = await res.json();
      const ws = new WebSocket(tab.webSocketDebuggerUrl);
      await new Promise((resolve, reject) => {
        ws.onopen = resolve;
        ws.onerror = (ev) => reject(new Error(`WebSocket failed for ${tab.webSocketDebuggerUrl}: ${ev.message || ev.type}`));
      });
      const page = new Page(ws, base, tab.id);
      await page.send('Page.enable');
      await page.send('Runtime.enable');
      return page;
    },
    async close() {
      proc.kill();
      await sleep(200);
      fs.rmSync(userDataDir, { recursive: true, force: true });
    },
  };
}
