// Deterministic 60fps 1080p renderer using Bun + Headless Chrome CDP + ffmpeg.
// Usage:
//   bun marketing/render.ts --preview   -> writes keyframe PNGs to marketing/out/preview-*.png
//   bun marketing/render.ts             -> renders 48s 1080p60 BT.709 MP4 with soundtrack
import { spawn } from "bun";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join, resolve } from "path";
import timing from "./timing.json";

const CHROME = process.env.CHROME_BIN || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const ROOT = resolve(".");
const OUT_DIR = resolve("marketing/out");
mkdirSync(OUT_DIR, { recursive: true });

const FPS = timing.fps;
const DURATION = timing.duration;
const TOTAL_FRAMES = Math.round(DURATION * FPS);
const PREVIEW_MODE = process.argv.includes("--preview");
const WORKERS = PREVIEW_MODE ? 1 : 4;

const server = Bun.serve({
  port: 0,
  hostname: "127.0.0.1",
  async fetch(req) {
    const url = new URL(req.url);
    const rel = decodeURIComponent(url.pathname).replace(/^\/+/, "");
    const full = resolve(ROOT, rel);
    if (!full.startsWith(ROOT)) return new Response("Forbidden", { status: 403 });
    const file = Bun.file(full);
    if (!(await file.exists())) return new Response("Not found", { status: 404 });
    return new Response(file);
  },
});

const sceneUrl = `http://127.0.0.1:${server.port}/marketing/scene.html`;
const userDataDir = mkdtempSync(join(tmpdir(), "oe-chrome-"));
const debugPort = 19422 + Math.floor(Math.random() * 1000);

const chrome = spawn({
  cmd: [
    CHROME,
    "--headless=new",
    `--remote-debugging-port=${debugPort}`,
    `--user-data-dir=${userDataDir}`,
    "--window-size=1920,1080",
    "--force-device-scale-factor=1",
    "--hide-scrollbars",
    "--mute-audio",
    "--disable-background-timer-throttling",
    "--disable-renderer-backgrounding",
    "--disable-gpu-sandbox",
    "--no-first-run",
    "--no-default-browser-check",
    "about:blank",
  ],
  stdout: "ignore",
  stderr: "ignore",
});

class CDPClient {
  private ws: WebSocket;
  private nextId = 1;
  private pending = new Map<number, { resolve: (v: any) => void; reject: (e: any) => void }>();

  constructor(ws: WebSocket) {
    this.ws = ws;
    ws.onmessage = (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (msg.id && this.pending.has(msg.id)) {
        const p = this.pending.get(msg.id)!;
        this.pending.delete(msg.id);
        if (msg.error) p.reject(new Error(JSON.stringify(msg.error)));
        else p.resolve(msg.result);
      }
    };
  }

  static async connect(wsUrl: string): Promise<CDPClient> {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(wsUrl);
      ws.onopen = () => resolve(new CDPClient(ws));
      ws.onerror = (e) => reject(e);
    });
  }

  send(method: string, params: Record<string, any> = {}): Promise<any> {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }

  close() {
    this.ws.close();
  }
}

async function waitForChrome(port: number) {
  for (let i = 0; i < 80; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}/json/version`);
      if (res.ok) return;
    } catch {}
    await Bun.sleep(100);
  }
  throw new Error("Chrome DevTools did not start in time");
}

async function openTab(): Promise<CDPClient> {
  const res = await fetch(`http://127.0.0.1:${debugPort}/json/new?${encodeURIComponent(sceneUrl)}`, {
    method: "PUT",
  });
  const tab: any = await res.json();
  const cdp = await CDPClient.connect(tab.webSocketDebuggerUrl);
  await cdp.send("Page.enable");
  await cdp.send("Emulation.setDeviceMetricsOverride", {
    width: 1920,
    height: 1080,
    deviceScaleFactor: 1,
    mobile: false,
  });

  let ready = false;
  for (let i = 0; i < 120; i++) {
    const r = await cdp.send("Runtime.evaluate", {
      expression: `(async () => {
        if (typeof window.renderAt !== 'function' || window.__sceneReady !== true) return false;
        await document.fonts.ready;
        const faces = Array.from(document.fonts).filter(f => f.family.replace(/['"]/g, '') === 'Space Grotesk');
        if (faces.length === 0) throw new Error('Space Grotesk @font-face missing');
        await Promise.all(faces.map(f => f.load()));
        if (!faces.some(f => f.status === 'loaded')) throw new Error('Space Grotesk font failed to load');
        return true;
      })()`,
      awaitPromise: true,
      returnByValue: true,
    });
    if (r?.exceptionDetails) {
      throw new Error(`Scene init exception: ${JSON.stringify(r.exceptionDetails)}`);
    }
    if (r?.result?.value === true) {
      ready = true;
      break;
    }
    await Bun.sleep(50);
  }
  if (!ready) throw new Error("Timed out waiting for scene.html");
  return cdp;
}

async function renderFrame(
  cdp: CDPClient,
  worker: number,
  frame: number,
  t: number,
  format: "png" | "jpeg" = "jpeg",
): Promise<Buffer> {
  const evalRes = await cdp.send("Runtime.evaluate", {
    expression: `window.renderAt(${t.toFixed(6)}); void document.body.offsetHeight;`,
    returnByValue: true,
  });
  if (evalRes?.exceptionDetails) {
    throw new Error(`[worker ${worker}] frame ${frame} exception: ${JSON.stringify(evalRes.exceptionDetails)}`);
  }
  const shot = await cdp.send("Page.captureScreenshot", {
    format,
    ...(format === "jpeg" ? { quality: 98 } : {}),
    fromSurface: true,
  });
  return Buffer.from(shot.data, "base64");
}

try {
  await waitForChrome(debugPort);

  if (PREVIEW_MODE) {
    const cdp = await openTab();
    const samples: [string, number][] = [
      ["01-chaos", 3.2],
      ["02-sweep", 7.1],
      ["03-reveal", 10.2],
      ["04-lenses", 19.2],
      ["05-search-peek", 27.2],
      ["06-actions-undo", 34.8],
      ["07-privacy", 40.2],
      ["08-finale", 45.2],
    ];
    for (let idx = 0; idx < samples.length; idx++) {
      const [name, sec] = samples[idx];
      const png = await renderFrame(cdp, 0, idx, sec, "png");
      const outPath = join(OUT_DIR, `preview-${name}.png`);
      writeFileSync(outPath, png);
      console.log(`Captured ${outPath} @ t=${sec}s`);
    }
    cdp.close();
  } else {
    const t0 = performance.now();
    const perWorker = Math.ceil(TOTAL_FRAMES / WORKERS);
    const chunkPaths: string[] = [];

    const vf =
      "scale=in_range=full:out_color_matrix=bt709:out_range=tv," +
      "format=yuv420p," +
      "noise=alls=2:allf=t," +
      "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv";

    const jobs = Array.from({ length: WORKERS }, async (_, w) => {
      const start = w * perWorker;
      const end = Math.min(TOTAL_FRAMES, start + perWorker);
      if (start >= end) return;
      const chunkPath = join(OUT_DIR, `chunk-${w}.mp4`);
      chunkPaths[w] = chunkPath;

      const cdp = await openTab();
      const ff = spawn({
        cmd: [
          "ffmpeg",
          "-y",
          "-loglevel", "error",
          "-f", "image2pipe",
          "-vcodec", "mjpeg",
          "-framerate", String(FPS),
          "-i", "-",
          "-vf", vf,
          "-c:v", "libx264",
          "-preset", "medium",
          "-crf", "17",
          "-pix_fmt", "yuv420p",
          "-color_range", "tv",
          "-colorspace", "bt709",
          "-color_primaries", "bt709",
          "-color_trc", "bt709",
          "-x264-params", "colorprim=bt709:transfer=bt709:colormatrix=bt709:keyint=60:min-keyint=60:scenecut=0",
          chunkPath,
        ],
        stdin: "pipe",
        stdout: "inherit",
        stderr: "inherit",
      });

      const sink = ff.stdin!;
      for (let f = start; f < end; f++) {
        const t = f / FPS;
        const jpg = await renderFrame(cdp, w, f, t, "jpeg");
        sink.write(jpg);
        if ((f - start) % 180 === 0 || f === end - 1) {
          const pct = (((f - start + 1) / (end - start)) * 100).toFixed(0);
          console.log(`[worker ${w}] frame ${f}/${end - 1} (${pct}%)`);
        }
      }
      await sink.end();
      const code = await ff.exited;
      cdp.close();
      if (code !== 0) throw new Error(`ffmpeg worker ${w} exited with ${code}`);
    });

    await Promise.all(jobs);

    const concatList = join(OUT_DIR, "concat.txt");
    writeFileSync(
      concatList,
      chunkPaths.filter(Boolean).map((p) => `file '${p}'`).join("\n") + "\n",
    );
    const finalPath = join(OUT_DIR, "organize-everything-explainer.mp4");
    const mux = spawn({
      cmd: [
        "ffmpeg",
        "-y",
        "-loglevel", "warning",
        "-f", "concat",
        "-safe", "0",
        "-i", concatList,
        "-i", join(OUT_DIR, "soundtrack.wav"),
        "-c:v", "copy",
        "-c:a", "aac",
        "-b:a", "192k",
        "-movflags", "+faststart",
        "-shortest",
        finalPath,
      ],
      stdout: "inherit",
      stderr: "inherit",
    });
    const muxCode = await mux.exited;
    if (muxCode !== 0) throw new Error(`ffmpeg mux exited with ${muxCode}`);

    rmSync(concatList, { force: true });
    for (const p of chunkPaths) if (p) rmSync(p, { force: true });

    const elapsed = ((performance.now() - t0) / 1000).toFixed(1);
    console.log(`Rendered ${finalPath} (${TOTAL_FRAMES} frames @ ${FPS}fps) in ${elapsed}s`);
  }
} finally {
  chrome.kill();
  server.stop();
  rmSync(userDataDir, { recursive: true, force: true });
}
