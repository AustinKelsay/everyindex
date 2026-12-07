// Minimal headless Chrome driver over the DevTools Protocol (no npm deps).
// Uses Node's global WebSocket and fetch.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const CHROME_CANDIDATES = [
  process.env.CHROME_BIN,
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/usr/bin/google-chrome',
  '/usr/bin/chromium',
].filter(Boolean);

export function findChrome() {
  const hit = CHROME_CANDIDATES.find((c) => fs.existsSync(c));
  if (!hit) throw new Error('Chrome not found; set CHROME_BIN');
  return hit;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

class Page {
  constructor(ws) {
    this.ws = ws;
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
          this.errors.push(msg.params.exceptionDetails?.exception?.description || msg.params.exceptionDetails?.text);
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
      const timer = setTimeout(() => { this.pending.delete(id); reject(new Error(`${method} timed out`)); }, timeoutMs);
      this.pending.set(id, { resolve: (v) => { clearTimeout(timer); resolve(v); }, reject: (e) => { clearTimeout(timer); reject(e); }, method });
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
  async setViewport(width, height, scale = 1) {
    await this.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: scale, mobile: false });
  }
  async goto(fileOrUrl) {
    const url = /^[a-z]+:/.test(fileOrUrl) ? fileOrUrl : pathToFileURL(fileOrUrl).href;
    const loaded = this.once('Page.loadEventFired');
    await this.send('Page.navigate', { url });
    await Promise.race([loaded, sleep(30000).then(() => { throw new Error(`load timed out: ${url.slice(0, 80)}`); })]);
    await this.eval(`(async () => {
      await document.fonts.ready;
      const imgs = [...document.images];
      imgs.forEach((i) => { i.loading = 'eager'; });
      await Promise.all(imgs.map((i) => (i.complete && i.naturalWidth) ? 1 : new Promise((r) => {
        i.addEventListener('load', r, { once: true }); i.addEventListener('error', r, { once: true });
        setTimeout(r, 15000);
      })));
      return 1;
    })()`);
    await sleep(60);
  }
  async eval(expression) {
    const r = await this.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(`eval failed: ${r.exceptionDetails.exception?.description || r.exceptionDetails.text}`);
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
  }
}

export async function launchChrome() {
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'eidx-guide-chrome-'));
  const proc = spawn(findChrome(), [
    '--headless=new',
    '--remote-debugging-port=0',
    `--user-data-dir=${userDataDir}`,
    '--hide-scrollbars',
    '--mute-audio',
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-gpu-sandbox',
    '--allow-file-access-from-files',
    'about:blank',
  ], { stdio: 'ignore' });
  const portFile = path.join(userDataDir, 'DevToolsActivePort');
  let port;
  for (let i = 0; i < 200; i++) {
    if (fs.existsSync(portFile)) {
      const txt = fs.readFileSync(portFile, 'utf8').split('\n')[0].trim();
      if (txt) { port = Number(txt); break; }
    }
    await sleep(50);
  }
  if (!port) throw new Error('Chrome DevTools did not start');
  const base = `http://127.0.0.1:${port}`;
  return {
    async newPage() {
      const res = await fetch(`${base}/json/new?about:blank`, { method: 'PUT' });
      const tab = await res.json();
      const ws = new WebSocket(tab.webSocketDebuggerUrl);
      await new Promise((resolve, reject) => { ws.onopen = resolve; ws.onerror = reject; });
      const page = new Page(ws);
      await page.send('Page.enable');
      await page.send('Runtime.enable');
      return page;
    },
    async close() {
      proc.kill();
      await sleep(150);
      fs.rmSync(userDataDir, { recursive: true, force: true });
    },
  };
}
