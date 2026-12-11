// Procedural ambient soundtrack for the Everyindex (eidx) explainer.
// Calm detuned pad + scene-locked felt chimes + a soft dawn shimmer, 48 kHz stereo,
// exactly timing.duration seconds long (frame-locked to the video).
// Loudness mastering (two-pass ffmpeg loudnorm to -16 LUFS, TP -1.5, LRA <= 5) happens in render.ts.
//
// Usage: bun marketing/audio.ts [out.wav]   (default: marketing/out/.work/soundtrack.raw.wav)
import { mkdirSync, writeFileSync } from "fs";
import { dirname, resolve } from "path";
import timing from "./timing.json";

export const SAMPLE_RATE = 48000;

type Scene = { id: string; kind: string; start: number; end: number; stages?: number[] };

export function synthesizeSoundtrack(outWav: string): { samples: number; seconds: number } {
  const SR = SAMPLE_RATE;
  const DUR = timing.duration;
  const N = Math.round(DUR * SR);
  const L = new Float32Array(N);
  const R = new Float32Array(N);
  const wetL = new Float32Array(N);
  const wetR = new Float32Array(N);
  const scenes = timing.scenes as Scene[];

  let seed = 7319;
  const rand = () => {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed / 4294967296;
  };
  const panGains = (pan: number) => [Math.cos(((pan + 1) * Math.PI) / 4), Math.sin(((pan + 1) * Math.PI) / 4)];

  // ---- Chord pad, changing on chapter boundaries ----
  const C = { // Hz voicings, warm mid register
    Cmaj9: [130.81, 196.0, 246.94, 293.66, 329.63],
    Am9: [110.0, 164.81, 196.0, 246.94, 261.63],
    Fmaj9: [87.31, 174.61, 220.0, 261.63, 329.63],
    G69: [98.0, 146.83, 196.0, 220.0, 293.66],
    Em7: [82.41, 164.81, 196.0, 246.94, 293.66],
    CmajBright: [130.81, 196.0, 261.63, 329.63, 392.0, 493.88],
  };
  const at = (id: string) => scenes.find((s) => s.id === id)!.start;
  const changes: [number, number[]][] = [
    [0, C.Cmaj9],
    [at("overview"), C.Am9],
    [at("part1"), C.Fmaj9],
    [at("part2"), C.G69],
    [at("search"), C.Em7],
    [at("rerank"), C.Am9],
    [at("clef"), C.Em7],
    [at("part3"), C.Fmaj9],
    [at("always"), C.G69],
    [scenes.find((s) => s.id === "always")!.stages![1], C.Am9],
    [at("dawn"), C.CmajBright],
  ];
  const ATT = 2.2;
  const REL = 2.6;
  changes.forEach(([t0, notes], ci) => {
    const t1 = ci + 1 < changes.length ? changes[ci + 1][0] : DUR;
    const dur = Math.min(DUR - t0, t1 - t0 + REL);
    const i0 = Math.floor(t0 * SR);
    const i1 = Math.min(N, Math.floor((t0 + dur) * SR));
    const relStart = t1 - t0; // start releasing when the next chord arrives
    notes.forEach((f, ni) => {
      const pan = ((ni / (notes.length - 1)) * 2 - 1) * 0.38;
      const [gL, gR] = panGains(pan);
      const amp = (ni === 0 ? 0.05 : 0.042) * (f > 380 ? 0.6 : 1);
      const wL = (2 * Math.PI * (f - 0.21)) / SR;
      const wR = (2 * Math.PI * (f + 0.21)) / SR;
      const wV = (2 * Math.PI * (0.11 + ni * 0.023)) / SR;
      let pL = ni * 1.3, pR = ni * 1.3 + 0.7, pV = ni;
      for (let i = i0; i < i1; i++) {
        const dt = (i - i0) / SR;
        const att = dt < ATT ? 0.5 - 0.5 * Math.cos((Math.PI * dt) / ATT) : 1;
        const rel = dt > relStart ? Math.max(0, 0.5 + 0.5 * Math.cos((Math.PI * Math.min(dt - relStart, REL)) / REL)) : 1;
        const breathe = 0.88 + 0.12 * Math.sin(pV);
        const e = att * rel * amp * breathe;
        L[i] += (Math.sin(pL) + 0.16 * Math.sin(2 * pL) + 0.05 * Math.sin(3 * pL)) * e * gL;
        R[i] += (Math.sin(pR) + 0.16 * Math.sin(2 * pR) + 0.05 * Math.sin(3 * pR)) * e * gR;
        pL += wL; pR += wR; pV += wV;
      }
    });
  });

  // ---- Felt chimes: one per scene start, a softer one per beat stage swap ----
  const BELL = [523.25, 587.33, 659.25, 783.99, 880.0, 1046.5];
  function chime(t: number, f: number, pan: number, amp: number, decay = 1.6) {
    const [gL, gR] = panGains(pan);
    const i0 = Math.floor(t * SR);
    const i1 = Math.min(N, Math.floor((t + decay * 4.5) * SR));
    let ph = 0;
    const w = (2 * Math.PI * f) / SR;
    for (let i = i0; i < i1; i++) {
      const dt = (i - i0) / SR;
      const env = Math.min(1, dt / 0.012) * Math.exp(-dt / decay) * amp;
      const v = (Math.sin(ph) + 0.22 * Math.sin(2.01 * ph) * Math.exp(-dt * 2.5) + 0.06 * Math.sin(3.98 * ph) * Math.exp(-dt * 5)) * env;
      L[i] += v * gL * 0.7; R[i] += v * gR * 0.7;
      wetL[i] += v * gL; wetR[i] += v * gR;
      ph += w;
    }
  }
  scenes.forEach((s, idx) => {
    if (s.id === "title") {
      chime(0.6, 523.25, -0.2, 0.05, 2.2);
      chime(0.95, 783.99, 0.2, 0.04, 2.2);
      return;
    }
    if (s.id === "dawn") return; // the dawn has its own swell
    const f = BELL[idx % BELL.length];
    const pan = (idx % 2 === 0 ? -1 : 1) * 0.3;
    chime(s.start + 0.08, f, pan, s.kind === "card" ? 0.05 : 0.04);
    if (s.kind === "card" && s.id.startsWith("part")) chime(s.start + 0.32, f * 1.5, -pan, 0.03);
    (s.stages || []).slice(1).forEach((st) => chime(st + 0.2, f * 1.25, -pan * 0.6, 0.028, 1.2));
  });

  // ---- Dawn: soft filtered-noise shimmer swell + bright chime pair ----
  const sr = timing.sunrise;
  {
    const i0 = Math.floor(sr.start * SR);
    const i1 = Math.min(N, Math.floor((sr.end + 3.2) * SR));
    let lpL = 0, lpR = 0, bpL = 0, bpR = 0;
    for (let i = i0; i < i1; i++) {
      const t = i / SR;
      const x = (t - sr.start) / (sr.end - sr.start);
      const env = (x < 1 ? 0.5 - 0.5 * Math.cos(Math.PI * Math.max(0, x)) : Math.exp(-(t - sr.end) / 1.2)) * 0.022;
      const nL = rand() * 2 - 1, nR = rand() * 2 - 1;
      lpL += 0.06 * (nL - lpL); lpR += 0.06 * (nR - lpR);
      bpL += 0.25 * (lpL - bpL); bpR += 0.25 * (lpR - bpR);
      wetL[i] += (lpL - bpL) * env * 6; wetR[i] += (lpR - bpR) * env * 6;
    }
    chime(sr.cardIn, 659.25, -0.25, 0.045, 2.4);
    chime(sr.cardIn + 0.22, 987.77, 0.25, 0.035, 2.4);
  }

  // ---- Simple stereo feedback-delay reverb on the wet bus ----
  const d1 = Math.floor(0.043 * SR), d2 = Math.floor(0.067 * SR), d3 = Math.floor(0.101 * SR);
  const rvL = new Float32Array(N), rvR = new Float32Array(N);
  for (let i = 0; i < N; i++) {
    const a = (i >= d1 ? rvL[i - d1] * 0.34 : 0) + (i >= d3 ? rvR[i - d3] * 0.26 : 0);
    const b = (i >= d2 ? rvR[i - d2] * 0.34 : 0) + (i >= d3 ? rvL[i - d3] * 0.26 : 0);
    rvL[i] = wetL[i] + a;
    rvR[i] = wetR[i] + b;
  }

  // ---- Mix, fade in/out, clean silent tail, 16-bit PCM WAV ----
  const fadeIn = 1.2, fadeOut = 2.0, tail = 0.08;
  const pcm = Buffer.alloc(44 + N * 4);
  pcm.write("RIFF", 0); pcm.writeUInt32LE(36 + N * 4, 4); pcm.write("WAVEfmt ", 8);
  pcm.writeUInt32LE(16, 16); pcm.writeUInt16LE(1, 20); pcm.writeUInt16LE(2, 22);
  pcm.writeUInt32LE(SR, 24); pcm.writeUInt32LE(SR * 4, 28); pcm.writeUInt16LE(4, 32); pcm.writeUInt16LE(16, 34);
  pcm.write("data", 36); pcm.writeUInt32LE(N * 4, 40);
  for (let i = 0; i < N; i++) {
    const t = i / SR;
    let g = 1;
    if (t < fadeIn) g *= 0.5 - 0.5 * Math.cos((Math.PI * t) / fadeIn);
    const fo0 = DUR - fadeOut - tail;
    if (t > fo0) g *= t >= DUR - tail ? 0 : 0.5 + 0.5 * Math.cos((Math.PI * (t - fo0)) / fadeOut);
    const l = Math.tanh((L[i] + rvL[i] * 0.42) * 1.1) * g;
    const r = Math.tanh((R[i] + rvR[i] * 0.42) * 1.1) * g;
    pcm.writeInt16LE(Math.max(-32767, Math.min(32767, Math.round(l * 32767))), 44 + i * 4);
    pcm.writeInt16LE(Math.max(-32767, Math.min(32767, Math.round(r * 32767))), 46 + i * 4);
  }
  mkdirSync(dirname(outWav), { recursive: true });
  writeFileSync(outWav, pcm);
  return { samples: N, seconds: N / SR };
}

if (import.meta.main) {
  const out = resolve(process.argv[2] || resolve(import.meta.dir, "out/.work/soundtrack.raw.wav"));
  const r = synthesizeSoundtrack(out);
  console.log(`Wrote ${out} (${r.samples} samples, ${r.seconds.toFixed(3)}s @ ${SAMPLE_RATE} Hz stereo)`);
}
