// Deterministic 1920x1080 30fps renderer: Bun + headless Ardia (CDP) + ffmpeg.
//
// Usage (from the repo root or anywhere):
//   bun marketing/render.ts             full render + QA -> marketing/out/
//   bun marketing/render.ts --preview   QA + still PNGs at the contact-sheet beats -> marketing/out/preview/
//   bun marketing/render.ts --determinism  QA + capture every 6th frame twice in parallel tabs and compare hashes
//
// Full render writes exactly these artifacts (and removes anything stale in marketing/out/):
//   everyindex-explainer.mp4           H.264 yuv420p BT.709 (1/1/1), +faststart, AAC -16 LUFS, native chapters
//   chapters.json                      [{ title, startSec, label }]
//   poster.png                         crisp 1920x1080 title card (rendered straight from the scene)
//   video-contact-sheet.png            4x3 sheet of beat midpoints extracted from the FINAL encoded MP4
import { spawn, spawnSync } from "bun";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join, resolve } from "path";
import timing from "./timing.json";
import { SAMPLE_RATE, synthesizeSoundtrack } from "./audio.ts";
import { executable, renderProfile } from "./ardia.mjs";

const MK = resolve(import.meta.dir);
const OUT_DIR = join(MK, "out");
const FINAL = join(OUT_DIR, "everyindex-explainer.mp4");
const FPS = timing.fps;
const TOTAL_FRAMES = Math.round(timing.duration * FPS);
const PREVIEW = process.argv.includes("--preview");
const WORKERS = Number(process.env.EIDX_RENDER_WORKERS || 6);
const LUFS = -16.0, TP = -1.5, LRA = 5;

if (Math.abs(TOTAL_FRAMES / FPS - timing.duration) > 1e-9) throw new Error("duration must be a whole number of frames");
mkdirSync(OUT_DIR, { recursive: true });

function run(cmd: string[], label = cmd[0]): string {
  const p = spawnSync({ cmd, stdout: "pipe", stderr: "pipe" });
  const err = p.stderr.toString();
  if (p.exitCode !== 0) throw new Error(`${label} failed (${p.exitCode}):\n${err.slice(-4000)}`);
  return p.stdout.toString() + err;
}
const ff = (...args: string[]) => run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", ...args], "ffmpeg");

// ---------------- static server + Ardia ----------------
const server = Bun.serve({
  port: 0,
  hostname: "127.0.0.1",
  async fetch(req) {
    const rel = decodeURIComponent(new URL(req.url).pathname).replace(/^\/+/, "");
    const full = resolve(MK, rel);
    if (!full.startsWith(MK + "/")) return new Response("Forbidden", { status: 403 });
    const file = Bun.file(full);
    if (!(await file.exists())) return new Response("Not found", { status: 404 });
    return new Response(file);
  },
});
const sceneUrl = `http://127.0.0.1:${server.port}/scene.html`;
const { dir: userDataDir, env } = renderProfile();
let debugPort: number;
const browser = spawn({
  env,
  cmd: [
    executable, "--headless=new", "--remote-debugging-port=0", `--user-data-dir=${userDataDir}`,
    "--window-size=1920,1080", "--force-device-scale-factor=1", "--hide-scrollbars", "--mute-audio",
    "--run-all-compositor-stages-before-draw", "--disable-backgrounding-occluded-windows", "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--disable-gpu-sandbox",
    "--force-color-profile=srgb", ...(process.env.EIDX_CHROME_GPU ? [] : ["--disable-gpu", "--disable-gpu-compositing"]), "--no-first-run", "--no-default-browser-check", "about:blank",
  ],
  stdout: "ignore",
  stderr: "ignore",
});

class CDP {
  private id = 1;
  private pending = new Map<number, { res: (v: any) => void; rej: (e: any) => void }>();
  errors: string[] = [];
  lastFrame?: Buffer;
  constructor(private ws: WebSocket) {
    ws.onmessage = (ev) => {
      const m = JSON.parse(String(ev.data));
      if (m.id && this.pending.has(m.id)) {
        const p = this.pending.get(m.id)!;
        this.pending.delete(m.id);
        m.error ? p.rej(new Error(JSON.stringify(m.error))) : p.res(m.result);
      } else if (m.method === "Runtime.exceptionThrown") {
        this.errors.push(JSON.stringify(m.params.exceptionDetails).slice(0, 600));
      } else if (m.method === "Network.loadingFailed" && !m.params.canceled) {
        this.errors.push(`network: ${m.params.errorText}`);
      }
    };
  }
  static connect(url: string) {
    return new Promise<CDP>((res, rej) => {
      const ws = new WebSocket(url);
      ws.onopen = () => res(new CDP(ws));
      ws.onerror = rej;
    });
  }
  send(method: string, params: Record<string, any> = {}): Promise<any> {
    const id = this.id++;
    return new Promise((res, rej) => {
      this.pending.set(id, { res, rej });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async eval<T = any>(expression: string): Promise<T> {
    const r = await this.send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (r?.exceptionDetails) throw new Error(`eval failed: ${JSON.stringify(r.exceptionDetails).slice(0, 800)}`);
    return r?.result?.value as T;
  }
  close() { this.ws.close(); }
}

async function waitForArdia() {
  for (let i = 0; i < 100; i++) {
    const file = join(userDataDir, "DevToolsActivePort");
    if (existsSync(file)) {
      debugPort = parseInt(readFileSync(file, "utf8"), 10);
      if (debugPort) return;
    }
    await Bun.sleep(100);
  }
  throw new Error("Ardia DevTools did not start in time");
}

async function openTab(): Promise<CDP> {
  const tab: any = await (await fetch(`http://127.0.0.1:${debugPort}/json/new?${encodeURIComponent("about:blank")}`, { method: "PUT" })).json();
  const cdp = await CDP.connect(tab.webSocketDebuggerUrl);
  await cdp.send("Runtime.enable");
  await cdp.send("Network.enable");
  await cdp.send("Page.enable");
  await cdp.send("Emulation.setDeviceMetricsOverride", { width: 1920, height: 1080, deviceScaleFactor: 1, mobile: false });
  await cdp.send("Page.navigate", { url: sceneUrl });
  for (let i = 0; i < 200; i++) {
    const ok = await cdp.eval<boolean>(`(async () => {
      if (window.__sceneReady !== true) return false;
      await document.fonts.ready;
      return true;
    })()`).catch(() => false);
    if (ok) break;
    if (i === 199) throw new Error(`Timed out waiting for scene.html (errors: ${cdp.errors.join("; ")})`);
    await Bun.sleep(50);
  }
  if (cdp.errors.length) throw new Error(`scene.html errors: ${cdp.errors.join("; ")}`);
  // Warm-up: the first captures on a fresh tab can differ by a few raster LSBs; discard them.
  for (const t of [timing.poster, timing.duration / 2, 0]) await capture(cdp, t);
  return cdp;
}

async function capture(cdp: CDP, t: number): Promise<Buffer> {
  // All motion is driven by renderAt. Reuse the last raster only on identical DOM frames.
  const unchanged = await cdp.eval<boolean>(`(() => {
    window.renderAt(${t.toFixed(6)});
    void document.body.offsetHeight;
    const frame = document.getElementById("stage").innerHTML;
    const same = frame === window.lastFrame;
    window.lastFrame = frame;
    return same;
  })()`);
  if (unchanged && cdp.lastFrame) return cdp.lastFrame;
  const shot = await cdp.send("Page.captureScreenshot", { format: "png", optimizeForSpeed: t !== timing.poster, fromSurface: true, captureBeyondViewport: false });
  cdp.lastFrame = Buffer.from(shot.data, "base64");
  return cdp.lastFrame;
}

// ---------------- QA: copy, pacing, layout ----------------
const words = (s: string) => s.replace(/\s+/g, " ").trim().split(" ").filter((w) => /[A-Za-z0-9]/.test(w)).length;

async function runQa(cdp: CDP) {
  // Copy QA: zero em-dashes (or en-dashes) anywhere a viewer or chapter list could see.
  const raw = [
    ["scene.html", readFileSync(join(MK, "scene.html"), "utf8")],
    ["timing.json", readFileSync(join(MK, "timing.json"), "utf8")],
    ["rendered text", await cdp.eval<string>("window.__allText()")],
  ];
  const currentUser = process.env.USER || process.env.LOGNAME || "";
  for (const [label, text] of raw) {
    if (/[\u2014\u2013]|&mdash;|&ndash;/.test(text)) throw new Error(`Copy QA failed (${label}): em/en dash found`);
    if (/\/Users\/|\/home\//.test(text) || (currentUser && text.includes(currentUser))) {
      throw new Error(`Privacy QA failed (${label}): personal path found`);
    }
  }
  // Brand QA: Everyindex is strictly read-only. No legacy brand, CLI name, or mutation vocabulary may survive.
  const BANNED: [RegExp, string][] = [
    [/organize-everything/i, '"organize-everything"'],
    [/organize everything/i, '"Organize Everything"'],
    [/(^|[^A-Za-z0-9_.\/-])oe\s/m, '"oe "'],
    [/\bfinite\b|action plan/i, "legacy copy"],
    [/undo/i, '"undo"'],
    [/policy\.toml/i, '"policy.toml"'],
    [/approved_by_owner|auto_approve|plan (propose|execute)/i, "Action/plan vocabulary"],
  ];
  const brandTargets = [...raw, ["chapters", chapterList().map((c) => `${c.title} ${c.label}`).join("\n")]];
  for (const [label, text] of brandTargets) {
    for (const [re, name] of BANNED) {
      const m = text.match(re);
      if (m) throw new Error(`Brand QA failed (${label}): found ${name} near "${text.slice(Math.max(0, (m.index ?? 0) - 30), (m.index ?? 0) + 40).replace(/\n/g, " ")}"`);
    }
  }
  console.log("Copy QA passed | 0 em-dashes, 0 personal paths | Brand QA: 0 organize-everything, 0 Organize Everything, 0 \"oe \", 0 undo, 0 policy.toml");

  // Pacing QA: cards <= 215 WPM visible; beat callouts <= 205 WPM solid, <= 240 WPM visible.
  const man: any[] = await cdp.eval("window.__copyManifest()");
  let peakCard = 0, peakCallout = 0, peakVis = 0;
  for (const s of man) {
    if (s.kind === "card") {
      const wpm = (s.words / s.visible) * 60;
      peakCard = Math.max(peakCard, wpm);
      console.log(`  ${s.id.padEnd(10)} card ${String(s.words).padStart(3)}w / ${s.visible.toFixed(1)}s = ${wpm.toFixed(0)} WPM`);
      if (wpm > 215) throw new Error(`Pacing QA failed (${s.id}): ${wpm.toFixed(1)} > 215 WPM`);
    } else {
      s.stages.forEach((st: any, k: number) => {
        const dur = st.end - st.start;
        const solid = dur - (k === 0 ? 0.6 : 0.55);
        const cw = (st.capWords / solid) * 60;
        const vw = ((st.headWords + st.capWords) / dur) * 60;
        peakCallout = Math.max(peakCallout, cw);
        peakVis = Math.max(peakVis, vw);
        console.log(`  ${(s.id + "#" + k).padEnd(10)} beat ${st.headWords}+${st.capWords}w / ${dur.toFixed(1)}s | callout ${cw.toFixed(0)} WPM | vis ${vw.toFixed(0)} WPM`);
        if (cw > 205) throw new Error(`Pacing QA failed (${s.id}#${k}): callout ${cw.toFixed(1)} > 205 WPM`);
        if (vw > 240) throw new Error(`Pacing QA failed (${s.id}#${k}): visible ${vw.toFixed(1)} > 240 WPM`);
      });
    }
  }
  console.log(`Pacing QA passed | peak card ${peakCard.toFixed(0)} (<=215) | peak callout ${peakCallout.toFixed(0)} (<=205) | peak beat vis ${peakVis.toFixed(0)} (<=240)`);

  // Layout QA: check every frame, including the short transitions between beats.
  const issues = new Set<string>();
  for (let f = 0; f < TOTAL_FRAMES; f++) {
    const res: string[] = await cdp.eval(`window.__layoutQa(${(f / FPS).toFixed(6)})`);
    res.forEach((r) => issues.add(`t=${(f / FPS).toFixed(2)} ${r}`));
  }
  if (process.env.EIDX_DUMP_TERMS) console.log(JSON.stringify(await cdp.eval("window.__termRows()"), null, 1));
  if (issues.size) {
    const msg = `Layout QA failed:\n${[...issues].slice(0, 40).join("\n")}`;
    if (PREVIEW && process.env.EIDX_QA_WARN) console.warn(msg);
    else throw new Error(msg);
  }
  console.log(`Layout QA passed | ${TOTAL_FRAMES} frames: 0 clipped text, 0 overlaps, 0 safe-area breaches`);
}

// ---------------- audio mastering ----------------
function lufsStats(path: string) {
  const out = run(["ffmpeg", "-hide_banner", "-nostats", "-i", path, "-map", "0:a", "-af", "ebur128=peak=true", "-f", "null", "-"]);
  const sum = out.slice(out.lastIndexOf("Summary:"));
  const num = (re: RegExp) => Number((sum.match(re) || [])[1]);
  return { I: num(/I:\s*(-?[\d.]+) LUFS/), LRA: num(/LRA:\s*(-?[\d.]+) LU/), TP: num(/Peak:\s*(-?[\d.]+) dBFS/) };
}

function masterAudio(work: string): string {
  const raw = join(work, "soundtrack.raw.wav");
  const master = join(work, "soundtrack.master.wav");
  synthesizeSoundtrack(raw);
  const target = `I=${LUFS}:TP=${TP}:LRA=${LRA}`;
  const p1 = run(["ffmpeg", "-hide_banner", "-nostats", "-i", raw, "-af", `loudnorm=${target}:print_format=json`, "-f", "null", "-"]);
  const m = JSON.parse(p1.slice(p1.lastIndexOf("{"), p1.lastIndexOf("}") + 1));
  ff(
    "-i", raw,
    "-af", `loudnorm=${target}:measured_I=${m.input_i}:measured_TP=${m.input_tp}:measured_LRA=${m.input_lra}:measured_thresh=${m.input_thresh}:offset=${m.target_offset}:linear=true,aresample=${SAMPLE_RATE},atrim=end_sample=${TOTAL_FRAMES / FPS * SAMPLE_RATE},apad=whole_len=${TOTAL_FRAMES / FPS * SAMPLE_RATE}`,
    "-ar", String(SAMPLE_RATE), "-c:a", "pcm_s24le", master,
  );
  const s = lufsStats(master);
  console.log(`Audio master | raw I=${m.input_i} LUFS LRA=${m.input_lra} TP=${m.input_tp} -> I=${s.I} LUFS, LRA=${s.LRA} LU, TP=${s.TP} dBFS`);
  if (Math.abs(s.I - LUFS) > 0.5) throw new Error(`Audio QA failed: integrated ${s.I} LUFS (target ${LUFS})`);
  if (s.LRA > LRA) throw new Error(`Audio QA failed: LRA ${s.LRA} > ${LRA}`);
  if (s.TP > TP + 0.05) throw new Error(`Audio QA failed: true peak ${s.TP} > ${TP}`);
  return master;
}

// ---------------- chapters ----------------
type Chapter = { title: string; startSec: number; label: string };
function chapterList(): Chapter[] {
  return (timing.chapters as { startId: string; stage?: number; title: string; label: string }[]).map((c) => {
    const s = timing.scenes.find((x) => x.id === c.startId) as { start: number; stages?: number[] } | undefined;
    if (!s) throw new Error(`unknown chapter scene ${c.startId}`);
    const start = c.stage != null ? s.stages?.[c.stage] : s.start;
    if (start == null) throw new Error(`unknown chapter stage ${c.startId}#${c.stage}`);
    return { title: c.title, startSec: Number(start.toFixed(3)), label: c.label };
  });
}
function ffmeta(chs: Chapter[]): string {
  const e = (s: string) => s.replace(/([=;#\\\n])/g, "\\$1");
  const totalMs = Math.round(timing.duration * 1000);
  const lines = [";FFMETADATA1", `title=${e(timing.title)}`, "artist=Everyindex", ""];
  chs.forEach((c, i) => {
    const start = Math.round(c.startSec * 1000);
    const end = i + 1 < chs.length ? Math.round(chs[i + 1].startSec * 1000) : totalMs;
    lines.push("[CHAPTER]", "TIMEBASE=1/1000", `START=${start}`, `END=${end}`, `title=${e(c.title)}`, "");
  });
  return lines.join("\n");
}

// ---------------- verification ----------------
function verify(chs: Chapter[]) {
  const info = JSON.parse(run(["ffprobe", "-v", "error", "-show_format", "-show_streams", "-show_chapters", "-count_frames", "-of", "json", FINAL]));
  const v = info.streams.find((s: any) => s.codec_type === "video");
  const a = info.streams.find((s: any) => s.codec_type === "audio");
  const fail = (m: string) => { throw new Error(`verify: ${m}`); };
  if (!v || !a) fail("missing video or audio stream");
  if (v.codec_name !== "h264" || a.codec_name !== "aac" || a.channels !== 2) fail("expected H.264 and stereo AAC");
  if (v.width !== 1920 || v.height !== 1080) fail(`size ${v.width}x${v.height}`);
  if (v.pix_fmt !== "yuv420p") fail(`pix_fmt ${v.pix_fmt}`);
  if (v.r_frame_rate !== `${FPS}/1`) fail(`r_frame_rate ${v.r_frame_rate}`);
  if (Number(v.nb_read_frames) !== TOTAL_FRAMES) fail(`frames ${v.nb_read_frames} != ${TOTAL_FRAMES}`);
  if (v.color_primaries !== "bt709" || v.color_transfer !== "bt709" || v.color_space !== "bt709") fail(`color ${v.color_primaries}/${v.color_transfer}/${v.color_space}`);
  if (v.color_range !== "tv") fail(`range ${v.color_range}`);
  if (info.chapters.length !== chs.length) fail(`chapters ${info.chapters.length} != ${chs.length}`);
  info.chapters.forEach((c: any, i: number) => {
    if (Math.abs(Number(c.start_time) - chs[i].startSec) > 0.001) fail(`chapter ${i} start ${c.start_time} != ${chs[i].startSec}`);
    if (c.tags?.title !== chs[i].title) fail(`chapter ${i} title ${c.tags?.title}`);
  });
  const vdur = Number(v.duration);
  if (Math.abs(vdur - timing.duration) > 0.5 / FPS) fail(`video duration ${vdur}`);
  const adur = Number(a.duration);
  if (Math.abs(adur - timing.duration) > 0.05) fail(`audio duration ${adur}`);
  // faststart: moov atom must precede mdat
  const head = readFileSync(FINAL).subarray(0, 1 << 20).toString("latin1");
  const moov = head.indexOf("moov"), mdat = head.indexOf("mdat");
  if (moov < 0 || (mdat >= 0 && moov > mdat)) fail("moov atom is not at the front (+faststart)");
  const loud = lufsStats(FINAL);
  if (!Number.isFinite(loud.I) || Math.abs(loud.I - LUFS) > 0.5) fail(`encoded audio ${loud.I} LUFS`);
  return {
    file: "marketing/out/everyindex-explainer.mp4",
    sizeMB: Number((Number(info.format.size) / 1048576).toFixed(2)),
    formatDuration: Number(info.format.duration),
    video: { codec: v.codec_name, profile: v.profile, width: v.width, height: v.height, pix_fmt: v.pix_fmt, r_frame_rate: v.r_frame_rate, frames: Number(v.nb_read_frames), duration: vdur, color: `${v.color_primaries}/${v.color_transfer}/${v.color_space}`, range: v.color_range },
    audio: { codec: a.codec_name, sample_rate: Number(a.sample_rate), channels: a.channels, duration: adur, ...loud },
    chapters: info.chapters.map((c: any) => ({ start: Number(c.start_time), end: Number(c.end_time), title: c.tags?.title })),
    faststart: true,
  };
}

// ---------------- main ----------------
const work = mkdtempSync(join(tmpdir(), "eidx-render-"));
try {
  await waitForArdia();
  const qa = await openTab();
  await runQa(qa);

  if (process.argv.includes("--determinism")) {
    // Capture every 6th frame twice with parallel tabs (as the real render does) and compare hashes.
    const frames = Array.from({ length: Math.ceil(TOTAL_FRAMES / 6) }, (_, i) => i * 6);
    const pass = async () => {
      const hashes = new Map<number, string>();
      await Promise.all(Array.from({ length: WORKERS }, async (_, w) => {
        const cdp = await openTab();
        for (let i = w; i < frames.length; i += WORKERS) {
          const png = await capture(cdp, frames[i] / FPS);
          hashes.set(frames[i], new Bun.CryptoHasher("md5").update(png).digest("hex"));
        }
        cdp.close();
      }));
      return hashes;
    };
    const a = await pass(), b = await pass();
    const diff = frames.filter((f) => a.get(f) !== b.get(f));
    console.log(`Determinism: ${frames.length - diff.length}/${frames.length} sampled frames identical across two parallel passes`);
    if (diff.length) throw new Error(`  differing frames: ${diff.slice(0, 30).map((f) => `${f} (${(f / FPS).toFixed(2)}s)`).join(", ")}`);
    qa.close();
  } else if (PREVIEW) {
    const dir = join(OUT_DIR, "preview");
    rmSync(dir, { recursive: true, force: true });
    mkdirSync(dir, { recursive: true });
    const times = [...timing.contactSheet.times, ...timing.qaTransitions];
    for (const t of times) {
      writeFileSync(join(dir, `t${t.toFixed(2).padStart(5, "0")}.png`), await capture(qa, t));
    }
    console.log(`Wrote ${times.length} preview stills to ${dir}`);
    qa.close();
  } else {
    // Clean stale artifacts so marketing/out/ only holds this render's deliverables.
    for (const f of readdirSync(OUT_DIR)) rmSync(join(OUT_DIR, f), { recursive: true, force: true });

    writeFileSync(join(OUT_DIR, "poster.png"), await capture(qa, timing.poster));
    qa.close();

    // 1. Frames -> lossless BT.709 chunks (parallel tabs)
    const t0 = performance.now();
    const per = Math.ceil(TOTAL_FRAMES / WORKERS);
    const chunks: string[] = [];
    const toYuv = "scale=in_range=full:out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format=yuv420p,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv";
    await Promise.all(Array.from({ length: WORKERS }, async (_, w) => {
      const start = w * per, end = Math.min(TOTAL_FRAMES, start + per);
      if (start >= end) return;
      const chunk = join(work, `chunk-${String(w).padStart(2, "0")}.mkv`);
      chunks[w] = chunk;
      const cdp = await openTab();
      const enc = spawn({
        cmd: ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "image2pipe", "-c:v", "png", "-framerate", String(FPS), "-i", "-",
          "-vf", toYuv, "-c:v", "libx264", "-preset", "ultrafast", "-qp", "0", "-pix_fmt", "yuv420p",
          "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "-color_range", "tv", chunk],
        stdin: "pipe", stdout: "inherit", stderr: "inherit",
      });
      for (let f = start; f < end; f++) {
        enc.stdin!.write(await capture(cdp, f / FPS));
        await enc.stdin!.flush();
        if ((f - start) % 150 === 0 || f === end - 1) console.log(`[worker ${w}] frame ${f}/${end - 1}`);
      }
      await enc.stdin!.end();
      const code = await enc.exited;
      if (cdp.errors.length) throw new Error(`worker ${w} page errors: ${cdp.errors.join("; ")}`);
      cdp.close();
      if (code !== 0) throw new Error(`ffmpeg worker ${w} exited ${code}`);
    }));
    console.log(`Captured ${TOTAL_FRAMES} frames in ${((performance.now() - t0) / 1000).toFixed(1)}s`);

    // 2. Final H.264 encode (single pass over the whole film)
    const list = join(work, "concat.txt");
    writeFileSync(list, chunks.filter(Boolean).map((c) => `file '${c}'`).join("\n") + "\n");
    const videoOnly = join(work, "video.mp4");
    ff("-f", "concat", "-safe", "0", "-i", list,
      "-vf", `settb=1/${FPS},setpts=N,format=yuv420p,setsar=1,setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv`,
      "-r", String(FPS), "-frames:v", String(TOTAL_FRAMES),
      "-c:v", "libx264", "-preset", "slow", "-crf", "16", "-g", String(FPS * 4), "-keyint_min", String(FPS), "-pix_fmt", "yuv420p",
      "-x264-params", "sar=1:1:colorprim=bt709:transfer=bt709:colormatrix=bt709:aq-mode=3",
      "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", "-color_range", "tv", "-an", videoOnly);

    // 3. Audio master (-16 LUFS / TP -1.5 / LRA <= 5), frame-locked length
    const master = masterAudio(work);

    // 4. Mux video + audio + native chapters, +faststart
    const chs = chapterList();
    const metaPath = join(work, "chapters.ffmeta");
    writeFileSync(metaPath, ffmeta(chs));
    ff("-i", videoOnly, "-i", master, "-f", "ffmetadata", "-i", metaPath,
      "-map", "0:v", "-map", "1:a", "-map_metadata", "2", "-map_chapters", "2",
      "-c:v", "copy", "-c:a", "aac", "-b:a", "192k", "-ar", String(SAMPLE_RATE),
      "-t", timing.duration.toFixed(6), "-movflags", "+faststart", FINAL);
    writeFileSync(join(OUT_DIR, "chapters.json"), JSON.stringify(chs, null, 2) + "\n");

    // 5. Contact sheet from the FINAL encoded MP4 (exact frame numbers)
    const frames = timing.contactSheet.times.map((t) => Math.round(t * FPS));
    const [cols, rows] = timing.contactSheet.grid;
    if (frames.length !== cols * rows) throw new Error("contactSheet.times must fill the grid");
    const midDir = join(work, "sheet");
    mkdirSync(midDir);
    ff("-i", FINAL, "-vf", `select='${frames.map((n) => `eq(n\\,${n})`).join("+")}',scale=480:270:flags=lanczos:in_color_matrix=bt709:in_range=tv:out_range=pc,format=rgb24`,
      "-fps_mode", "vfr", "-start_number", "0", join(midDir, "m_%02d.png"));
    ff("-framerate", "1", "-i", join(midDir, "m_%02d.png"), "-vf", `tile=${cols}x${rows}`, "-frames:v", "1", join(OUT_DIR, "video-contact-sheet.png"));

    // 6. ffprobe verification
    const report = verify(chs);
    console.log(JSON.stringify(report, null, 2));
    console.log(`DONE in ${((performance.now() - t0) / 1000).toFixed(1)}s -> ${readdirSync(OUT_DIR).join(", ")}`);
  }
} finally {
  browser.kill();
  await browser.exited;
  server.stop(true);
  rmSync(userDataDir, { recursive: true, force: true });
  rmSync(work, { recursive: true, force: true });
}
