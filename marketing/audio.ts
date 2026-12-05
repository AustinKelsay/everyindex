// Synthesizes a 48kHz stereo 120 BPM soundtrack + beat-locked SFX for the 48s Organize Everything launch film.
import { mkdirSync, writeFileSync } from "fs";
import { resolve } from "path";
import timing from "./timing.json";

const SR = 48000;
const DURATION = timing.duration; // 48.0s = 24 bars @ 120 BPM
const N = Math.floor(SR * DURATION);

const dryL = new Float32Array(N);
const dryR = new Float32Array(N);
const wetL = new Float32Array(N);
const wetR = new Float32Array(N);

let seed = 902107;
function rand(): number {
  seed = (seed * 1664525 + 1013904223) >>> 0;
  return (seed / 4294967296) * 2 - 1;
}

function midiToHz(m: number): number {
  return 440 * Math.pow(2, (m - 69) / 12);
}

function addVoice(
  bus: "dry" | "wet",
  startSec: number,
  durSec: number,
  pan: number,
  gen: (t: number, i: number, total: number) => number,
  attackSec = 0.004,
  releaseSec = 0.016,
) {
  const s0 = Math.max(0, Math.floor(startSec * SR));
  const s1 = Math.min(N, Math.floor((startSec + durSec) * SR));
  const total = s1 - s0;
  if (total <= 0) return;
  const gl = Math.cos(((pan + 1) * Math.PI) / 4);
  const gr = Math.sin(((pan + 1) * Math.PI) / 4);
  const outL = bus === "dry" ? dryL : wetL;
  const outR = bus === "dry" ? dryR : wetR;
  const attN = Math.max(1, Math.floor(attackSec * SR));
  const relN = Math.max(1, Math.floor(releaseSec * SR));

  for (let idx = 0; idx < total; idx++) {
    const i = s0 + idx;
    const t = i / SR - startSec;
    let env = 1.0;
    if (idx < attN) env *= idx / attN;
    const rem = total - 1 - idx;
    if (rem < relN) env *= 0.5 - 0.5 * Math.cos((Math.PI * rem) / relN);
    const v = gen(t, idx, total) * env;
    outL[i] += v * gl;
    outR[i] += v * gr;
  }
}

function makeSVF() {
  let low = 0;
  let band = 0;
  return {
    step(input: number, cutoffHz: number, q = 1.2) {
      const f = Math.min(0.85, 2 * Math.sin((Math.PI * Math.min(cutoffHz, SR * 0.42)) / SR));
      low += f * band;
      const high = input - low - band / q;
      band += f * high;
      return { low, band, high };
    },
  };
}

// Kick schedule: starts on Act 2 impact (8.0s), drops for Privacy breakdown (36.0s-42.0s), returns for Finale (42.0s-46.5s)
const kickTimes: number[] = [];
for (let beat = 16; beat < 92; beat++) {
  const t = beat * 0.5;
  if (t >= 36.0 && t < 42.0) continue; // Privacy atmospheric breakdown
  kickTimes.push(t);
}

function sidechain(t: number): number {
  let g = 1.0;
  for (let k = kickTimes.length - 1; k >= 0; k--) {
    const dt = t - kickTimes[k];
    if (dt >= 0 && dt < 0.22) {
      if (dt < 0.006) {
        const u = dt / 0.006;
        g = Math.min(g, 1.0 - 0.52 * (0.5 - 0.5 * Math.cos(Math.PI * u)));
      } else {
        g = Math.min(g, 0.48 + 0.52 * Math.min(1, (dt - 0.006) / 0.19));
      }
      break;
    }
    if (dt >= 0.22) break;
  }
  return g;
}

// Uplifting modern electronic progression in C minor / Eb major (warm, bright, clear):
// Cm9 | Abmaj9 | Ebmaj9 | Bb6/9  (2.0s per bar @ 120 BPM)
const chords: number[][] = [
  [48, 55, 58, 62, 63, 67], // Cm9
  [44, 51, 55, 58, 60, 67], // Abmaj9
  [51, 58, 62, 65, 67, 70], // Ebmaj9
  [46, 53, 58, 60, 62, 65], // Bb6/9
];
const arpNotes: number[][] = [
  [60, 63, 67, 70, 74, 75],
  [56, 60, 63, 67, 70, 72],
  [63, 67, 70, 74, 75, 79],
  [58, 62, 65, 67, 70, 74],
];
const bassRoots = [36, 32, 39, 34]; // C2, Ab1, Eb2, Bb1

// 1. Lush warm pads across all 24 bars
for (let bar = 0; bar < 24; bar++) {
  const t0 = bar * 2.0;
  const chord = chords[bar % 4];
  const isIntro = bar < 4;
  const isPrivacy = bar >= 18 && bar < 21;
  const isFinale = bar >= 21;
  const baseGain = isIntro ? 0.055 : isPrivacy ? 0.068 : isFinale ? 0.082 : 0.065;

  chord.forEach((midi, idx) => {
    const hz = midiToHz(midi);
    const pan = ((idx / (chord.length - 1)) * 2 - 1) * 0.55;
    const svf = makeSVF();
    let ph1 = 0;
    let ph2 = 0.25;
    addVoice(
      "wet",
      t0,
      2.35,
      pan,
      (t) => {
        const absT = t0 + t;
        ph1 = (ph1 + hz / SR) % 1;
        ph2 = (ph2 + (hz * 1.0035) / SR) % 1;
        const saw = (ph1 * 2 - 1) * 0.5 + (ph2 * 2 - 1) * 0.5;
        const sine = Math.sin(2 * Math.PI * ph1) * 0.55;
        const cutoff = isPrivacy ? 720 : isIntro ? 850 + t * 140 : 1550 + 400 * Math.sin(absT * 0.6);
        const filtered = svf.step(saw * 0.55 + sine * 0.45, cutoff, 0.9).low;
        return filtered * baseGain * sidechain(absT);
      },
      0.16,
      0.38,
    );
  });
}

// 2. Clean punchy kick + sub-bass
for (const kt of kickTimes) {
  addVoice(
    "dry",
    kt,
    0.26,
    0,
    (t) => {
      const f = 44 + 108 * Math.exp(-t * 36);
      const body = Math.sin(2 * Math.PI * f * t) * Math.exp(-t * 13);
      const click = Math.sin(2 * Math.PI * 1900 * t) * Math.exp(-t * 180) * 0.18;
      return (body * 0.46 + click) * 0.85;
    },
    0.002,
    0.02,
  );
}

// Sub-bass pulsing on bars 4..17 and 21..23
for (let bar = 4; bar < 24; bar++) {
  if (bar >= 18 && bar < 21) continue; // drop bass in privacy
  const root = bassRoots[bar % 4];
  const hz = midiToHz(root);
  const t0 = bar * 2.0;
  let ph = 0;
  addVoice(
    "dry",
    t0,
    1.98,
    0,
    (t) => {
      const absT = t0 + t;
      ph = (ph + hz / SR) % 1;
      const sub = Math.sin(2 * Math.PI * ph);
      const warm = Math.sin(4 * Math.PI * ph) * 0.16;
      return (sub + warm) * 0.22 * sidechain(absT);
    },
    0.015,
    0.05,
  );
}

// 3. Crisp light hi-hats & soft claps on driving sections
for (let step = 32; step < 184; step++) {
  const t = step * 0.25; // 8th notes
  if (t >= 36.0 && t < 42.0) continue;
  const offbeat = step % 2 === 1;
  const svf = makeSVF();
  addVoice(
    "dry",
    t,
    offbeat ? 0.065 : 0.032,
    offbeat ? 0.18 : -0.14,
    (lt) => {
      const n = rand();
      const hp = svf.step(n, offbeat ? 8200 : 10200, 1.4).high;
      return hp * Math.exp(-lt * (offbeat ? 48 : 85)) * (offbeat ? 0.065 : 0.032);
    },
    0.001,
    0.01,
  );
}

// Soft claps on beats 2 & 4 (bars 6..17 and 21..22)
for (let bar = 6; bar < 23; bar++) {
  if (bar >= 18 && bar < 21) continue;
  for (const offset of [0.5, 1.5]) {
    const ct = bar * 2.0 + offset;
    const svf = makeSVF();
    addVoice(
      "wet",
      ct,
      0.16,
      offset === 0.5 ? -0.12 : 0.12,
      (lt) => {
        const bp = svf.step(rand(), 1550, 1.3).band;
        return bp * Math.exp(-lt * 26) * 0.11;
      },
      0.002,
      0.03,
    );
  }
}

// 4. Sparkling glass arpeggio (bars 4..23, gentler in privacy)
for (let bar = 4; bar < 24; bar++) {
  const notes = arpNotes[bar % 4];
  const isPrivacy = bar >= 18 && bar < 21;
  const stepDur = isPrivacy ? 0.5 : 0.25;
  const count = Math.floor(2.0 / stepDur);
  for (let s = 0; s < count; s++) {
    const nt = bar * 2.0 + s * stepDur;
    if (nt > 46.8) break;
    const midi = notes[(s + bar) % notes.length];
    const hz = midiToHz(midi);
    const pan = Math.sin(s * 1.1) * 0.45;
    addVoice(
      "wet",
      nt,
      isPrivacy ? 0.65 : 0.34,
      pan,
      (lt) => {
        const env = Math.exp(-lt * (isPrivacy ? 5.5 : 10.5));
        const bell = Math.sin(2 * Math.PI * hz * lt) * 0.72 + Math.sin(2 * Math.PI * hz * 2 * lt) * 0.28 * Math.exp(-lt * 20);
        return bell * env * (isPrivacy ? 0.055 : 0.068) * sidechain(nt + lt);
      },
      0.003,
      0.04,
    );
  }
}

// 5. Story-locked SFX
function addRiser(startSec: number, durSec: number, peakGain = 0.16) {
  const svf = makeSVF();
  addVoice(
    "wet",
    startSec,
    durSec,
    0,
    (t) => {
      const u = t / durSec;
      const cutoff = 280 + 4800 * u * u;
      const bp = svf.step(rand(), cutoff, 2.2).band;
      return bp * (u * u) * peakGain;
    },
    0.05,
    0.03,
  );
}

function addImpact(atSec: number, gain = 0.34) {
  addVoice(
    "dry",
    atSec,
    0.9,
    0,
    (t) => {
      const f = 38 + 85 * Math.exp(-t * 14);
      return Math.sin(2 * Math.PI * f * t) * Math.exp(-t * 3.8) * gain;
    },
    0.002,
    0.08,
  );
  addVoice(
    "wet",
    atSec,
    1.1,
    0,
    (t) => {
      const hz = midiToHz(72); // C5 shimmer
      return (Math.sin(2 * Math.PI * hz * t) + 0.5 * Math.sin(2 * Math.PI * midiToHz(79) * t)) * Math.exp(-t * 3.5) * 0.09;
    },
    0.005,
    0.1,
  );
}

function addChime(atSec: number, midi: number, pan = 0, gain = 0.11) {
  const hz = midiToHz(midi);
  addVoice(
    "wet",
    atSec,
    0.55,
    pan,
    (t) => {
      const tone = Math.sin(2 * Math.PI * hz * t) + 0.35 * Math.sin(2 * Math.PI * hz * 2.0 * t) * Math.exp(-t * 16);
      return tone * Math.exp(-t * 6.5) * gain;
    },
    0.003,
    0.05,
  );
}

// Act 1 sweep riser -> Act 2 reveal impact (8.0s)
addRiser(6.2, 1.8, 0.18);
addImpact(8.0, 0.38);

// Act 3 four lens activations (13.5, 15.0, 16.5, 18.0)
addChime(13.5, 72, -0.4, 0.11); // C5
addChime(15.0, 75, -0.15, 0.11); // Eb5
addChime(16.5, 79, 0.15, 0.11); // G5
addChime(18.0, 84, 0.4, 0.12); // C6

// Act 4 subtle mechanical typing ticks (21.5s - 23.3s)
for (let i = 0; i < 16; i++) {
  const tt = 21.55 + i * 0.11;
  const svf = makeSVF();
  addVoice(
    "dry",
    tt,
    0.018,
    (i % 2 === 0 ? -0.1 : 0.1),
    (lt) => svf.step(rand(), 3400 + (i % 4) * 350, 2.5).band * Math.exp(-lt * 180) * 0.09,
    0.001,
    0.005,
  );
}
// Matches snap in (23.6s) + Peek frame opens (25.4s)
addChime(23.6, 79, -0.2, 0.12);
addChime(25.4, 82, 0.25, 0.13);

// Act 5 Approve click confirmation chord (32.5s) + Undo rewind shimmer (34.2s)
addChime(32.5, 72, -0.2, 0.12);
addChime(32.56, 76, 0.0, 0.12);
addChime(32.62, 79, 0.2, 0.13);
addChime(34.2, 79, 0.25, 0.10);
addChime(34.32, 75, 0.0, 0.10);
addChime(34.44, 72, -0.25, 0.11);

// Act 6 Privacy shield chime + riser into Finale (42.0s)
addChime(37.5, 67, 0, 0.12);
addRiser(40.6, 1.4, 0.15);
addImpact(42.0, 0.36);

// Simple lush stereo Schroeder-style feedback delay reverb on wet bus
const d1 = Math.floor(0.037 * SR);
const d2 = Math.floor(0.059 * SR);
const d3 = Math.floor(0.089 * SR);
const revL = new Float32Array(N);
const revR = new Float32Array(N);
for (let i = 0; i < N; i++) {
  const inL = wetL[i];
  const inR = wetR[i];
  const tapL = (i >= d1 ? revL[i - d1] * 0.32 : 0) + (i >= d3 ? revR[i - d3] * 0.24 : 0);
  const tapR = (i >= d2 ? revR[i - d2] * 0.32 : 0) + (i >= d3 ? revL[i - d3] * 0.24 : 0);
  revL[i] = inL + tapL;
  revR[i] = inR + tapR;
}

// Mix, smooth ending fade (47.2s - 48.0s), soft-limit, write 16-bit stereo WAV
const pcm = Buffer.alloc(44 + N * 4);
pcm.write("RIFF", 0);
pcm.writeUInt32LE(36 + N * 4, 4);
pcm.write("WAVEfmt ", 8);
pcm.writeUInt32LE(16, 16);
pcm.writeUInt16LE(1, 20);
pcm.writeUInt16LE(2, 22);
pcm.writeUInt32LE(SR, 24);
pcm.writeUInt32LE(SR * 4, 28);
pcm.writeUInt16LE(4, 32);
pcm.writeUInt16LE(16, 34);
pcm.write("data", 36);
pcm.writeUInt32LE(N * 4, 40);

for (let i = 0; i < N; i++) {
  const t = i / SR;
  let fade = 1.0;
  if (t < 0.15) fade = t / 0.15;
  if (t > 47.0) fade = Math.max(0, 1.0 - (t - 47.0) / 1.0);
  const l = Math.tanh((dryL[i] + wetL[i] * 0.72 + revL[i] * 0.38) * 1.15 * fade) * 0.92;
  const r = Math.tanh((dryR[i] + wetR[i] * 0.72 + revR[i] * 0.38) * 1.15 * fade) * 0.92;
  pcm.writeInt16LE(Math.round(l * 32767), 44 + i * 4);
  pcm.writeInt16LE(Math.round(r * 32767), 44 + i * 4 + 2);
}

const outDir = resolve("marketing/out");
mkdirSync(outDir, { recursive: true });
const wavPath = resolve(outDir, "soundtrack.wav");
writeFileSync(wavPath, pcm);
console.log(`Wrote ${wavPath} (${DURATION}s @ ${SR}Hz stereo, ${(pcm.length / 1024 / 1024).toFixed(2)} MB)`);
