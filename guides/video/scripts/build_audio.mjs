#!/usr/bin/env node
// Deterministic musical instrumental soundtrack builder for EveryIndex Product Film.
// Zero TTS / zero voiceover: warm felt piano with soft hammer texture, warm low cello-like
// harmonic bed, gentle rhythmic muted-marimba pulse on active demo scenes, airy transition
// swells, beat-synced reveal chimes, and a luminous F Lydian sunrise resolution.
// Mastered to -16.0 LUFS (LRA <= 5.0 LU, TP <= -1.5 dBTP, final 80 ms pure silence).
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const VIDEO_DIR = path.resolve(SCRIPT_DIR, '..');
const TIMELINE_PATH = path.join(VIDEO_DIR, 'timeline.json');
const WORK_DIR = path.join(VIDEO_DIR, 'work');

const SR = 48000;

function midiHz(m) {
  return 440 * Math.pow(2, (m - 69) / 12);
}

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a |= 0;
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), 1 | a);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

function execOrThrow(cmd, argv, opts = {}) {
  const r = spawnSync(cmd, argv, { encoding: 'utf8', ...opts });
  if (r.status !== 0) {
    throw new Error(`${cmd} ${argv.join(' ')} failed (${r.status}):\n${r.stderr || r.stdout}`);
  }
  return r;
}

// Expressive felt-piano note: 5 warm partials + delicate felt hammer thump + natural decay.
function addFeltNote(L, R, startSec, midi, vel, durSec, pan = 0, rng = null) {
  const f0 = midiHz(midi);
  const start = Math.max(0, Math.round(startSec * SR));
  const len = Math.min(L.length - start, Math.round(durSec * SR));
  if (len <= 0) return;

  const gainL = vel * Math.cos(((pan + 1) * Math.PI) / 4);
  const gainR = vel * Math.sin(((pan + 1) * Math.PI) / 4);
  const atk = Math.max(1, Math.round(0.012 * SR));
  const hammerLen = Math.min(len, Math.round(0.022 * SR));
  const tau1 = durSec * 0.42;
  const tau2 = durSec * 0.21;
  const tau3 = durSec * 0.11;
  const tau4 = durSec * 0.06;
  const w1 = (2 * Math.PI * f0) / SR;
  const w2 = (2 * Math.PI * f0 * 2.0005) / SR;
  const w3 = (2 * Math.PI * f0 * 3.0016) / SR;
  const w4 = (2 * Math.PI * f0 * 4.0038) / SR;

  let lpNoise = 0;
  for (let i = 0; i < len; i++) {
    const t = i / SR;
    const envAtk = i < atk ? 0.5 - 0.5 * Math.cos((Math.PI * i) / atk) : 1.0;
    const tailFade = i > len - 2800 ? (len - i) / 2800 : 1.0;
    let body =
      0.72 * Math.sin(w1 * i) * Math.exp(-t / tau1) +
      0.18 * Math.sin(w2 * i + 0.25) * Math.exp(-t / tau2) +
      0.065 * Math.sin(w3 * i + 0.62) * Math.exp(-t / tau3) +
      0.025 * Math.sin(w4 * i + 1.05) * Math.exp(-t / tau4);
    if (i < hammerLen && rng) {
      lpNoise = lpNoise * 0.82 + (rng() * 2 - 1) * 0.18;
      body += lpNoise * 0.06 * Math.sin((Math.PI * i) / hammerLen);
    }
    const s = envAtk * tailFade * body;
    L[start + i] += s * gainL;
    R[start + i] += s * gainR;
  }
}

// Soft woody marimba/kalimba rhythmic pulse to give active demos gentle forward momentum.
function addSoftPluck(L, R, startSec, midi, vel, pan = 0) {
  const f0 = midiHz(midi);
  const durSec = 0.42;
  const start = Math.max(0, Math.round(startSec * SR));
  const len = Math.min(L.length - start, Math.round(durSec * SR));
  if (len <= 0) return;
  const gainL = vel * Math.cos(((pan + 1) * Math.PI) / 4);
  const gainR = vel * Math.sin(((pan + 1) * Math.PI) / 4);
  const atk = Math.max(1, Math.round(0.004 * SR));
  const w1 = (2 * Math.PI * f0) / SR;
  const w4 = (2 * Math.PI * f0 * 3.98) / SR;
  for (let i = 0; i < len; i++) {
    const t = i / SR;
    const envAtk = i < atk ? i / atk : 1.0;
    const s =
      envAtk *
      (0.86 * Math.sin(w1 * i) * Math.exp(-t / 0.115) +
        0.14 * Math.sin(w4 * i) * Math.exp(-t / 0.028));
    L[start + i] += s * gainL;
    R[start + i] += s * gainR;
  }
}

// Delicate harmonic bell shimmer synced to visual proof reveals & transitions.
function addRevealChime(L, R, startSec, midi, vel = 0.085, pan = 0) {
  const f0 = midiHz(midi);
  const durSec = 1.9;
  const start = Math.max(0, Math.round(startSec * SR));
  const len = Math.min(L.length - start, Math.round(durSec * SR));
  if (len <= 0) return;
  const gainL = vel * Math.cos(((pan + 1) * Math.PI) / 4);
  const gainR = vel * Math.sin(((pan + 1) * Math.PI) / 4);
  const atk = Math.max(1, Math.round(0.018 * SR));
  const w1 = (2 * Math.PI * f0) / SR;
  const w2 = (2 * Math.PI * f0 * 2.001) / SR;
  const w3 = (2 * Math.PI * f0 * 2.997) / SR;
  for (let i = 0; i < len; i++) {
    const t = i / SR;
    const envAtk = i < atk ? 0.5 - 0.5 * Math.cos((Math.PI * i) / atk) : 1.0;
    const s =
      envAtk *
      (0.75 * Math.sin(w1 * i) * Math.exp(-t / 0.65) +
        0.18 * Math.sin(w2 * i + 0.4) * Math.exp(-t / 0.32) +
        0.07 * Math.sin(w3 * i + 0.9) * Math.exp(-t / 0.16));
    L[start + i] += s * gainL;
    R[start + i] += s * gainR;
  }
}

// Airy filtered noise swell for seamless scene transitions.
function addTransitionSwell(L, R, centerSec, spanSec = 0.9, level = 0.032, rng) {
  const startSec = Math.max(0, centerSec - spanSec * 0.55);
  const start = Math.round(startSec * SR);
  const len = Math.min(L.length - start, Math.round(spanSec * SR));
  if (len <= 0) return;
  let lp1 = 0;
  let lp2 = 0;
  let prev = 0;
  for (let i = 0; i < len; i++) {
    const p = i / len;
    const env = Math.sin(Math.PI * p) * Math.sin(Math.PI * p);
    const white = rng() * 2 - 1;
    // Gentle band-limited breath (warm mid-air sweep).
    lp1 = lp1 * 0.93 + white * 0.07;
    lp2 = lp2 * 0.85 + lp1 * 0.15;
    const air = lp2 - prev * 0.65;
    prev = lp2;
    const v = air * env * level * 4.5;
    L[start + i] += v * 0.96;
    R[start + i] += v * 1.04;
  }
}

// Warm stereo breathing pad + soft bowed bass root.
function addPadChord(L, R, startSec, endSec, midis, level = 0.095) {
  const start = Math.max(0, Math.round(startSec * SR));
  const end = Math.min(L.length, Math.round(endSec * SR));
  const len = end - start;
  if (len <= 0) return;

  const fadeIn = Math.min(Math.round(1.4 * SR), Math.floor(len * 0.36));
  const fadeOut = Math.min(Math.round(2.0 * SR), Math.floor(len * 0.40));
  const perVoice = level / Math.max(1, midis.length);

  for (let v = 0; v < midis.length; v++) {
    const f = midiHz(midis[v]);
    const detuneL = 1 - 0.0014 * (v % 2 === 0 ? 1 : -1);
    const detuneR = 1 + 0.0016 * (v % 2 === 0 ? 1 : -1);
    const wL = (2 * Math.PI * f * detuneL) / SR;
    const wR = (2 * Math.PI * f * detuneR) / SR;
    const lfoW = (2 * Math.PI * (0.14 + v * 0.028)) / SR;
    const ph = v * 1.37;

    for (let i = 0; i < len; i++) {
      let env = 1.0;
      if (i < fadeIn) env *= 0.5 - 0.5 * Math.cos((Math.PI * i) / fadeIn);
      if (i > len - fadeOut) env *= 0.5 - 0.5 * Math.cos((Math.PI * (len - i)) / fadeOut);
      const breath = 0.86 + 0.14 * Math.sin(lfoW * i + ph);
      const amp = perVoice * env * breath;
      L[start + i] += amp * (0.85 * Math.sin(wL * i + ph) + 0.15 * Math.sin(2 * wL * i));
      R[start + i] += amp * (0.85 * Math.sin(wR * i + ph + 0.36) + 0.15 * Math.sin(2 * wR * i + 0.21));
    }
  }
}

function applyVelvetSpace(L, R, wet = 0.30) {
  const n = L.length;
  const tapsL = [Math.round(0.037 * SR), Math.round(0.071 * SR), Math.round(0.119 * SR), Math.round(0.173 * SR)];
  const tapsR = [Math.round(0.043 * SR), Math.round(0.083 * SR), Math.round(0.131 * SR), Math.round(0.191 * SR)];
  const decays = [0.46, 0.38, 0.30, 0.23];
  const outL = new Float32Array(n);
  const outR = new Float32Array(n);

  let lpL = 0;
  let lpR = 0;
  for (let i = 0; i < n; i++) {
    let rL = 0;
    let rR = 0;
    for (let k = 0; k < 4; k++) {
      const idxL = i - tapsL[k];
      const idxR = i - tapsR[k];
      if (idxL >= 0) rL += (L[idxL] * 0.65 + outR[idxL] * 0.35) * decays[k];
      if (idxR >= 0) rR += (R[idxR] * 0.65 + outL[idxR] * 0.35) * decays[k];
    }
    lpL = lpL * 0.70 + rL * 0.30;
    lpR = lpR * 0.70 + rR * 0.30;
    outL[i] = L[i] * (1 - wet * 0.32) + lpL * wet;
    outR[i] = R[i] * (1 - wet * 0.32) + lpR * wet;
  }
  return [outL, outR];
}

function writeStereoWav16(filePath, L, R) {
  const n = L.length;
  const dataBytes = n * 4;
  const buf = Buffer.alloc(44 + dataBytes);
  buf.write('RIFF', 0);
  buf.writeUInt32LE(36 + dataBytes, 4);
  buf.write('WAVE', 8);
  buf.write('fmt ', 12);
  buf.writeUInt32LE(16, 16);
  buf.writeUInt16LE(1, 20);
  buf.writeUInt16LE(2, 22);
  buf.writeUInt32LE(SR, 24);
  buf.writeUInt32LE(SR * 4, 28);
  buf.writeUInt16LE(4, 32);
  buf.writeUInt16LE(16, 34);
  buf.write('data', 36);
  buf.writeUInt32LE(dataBytes, 40);

  let off = 44;
  for (let i = 0; i < n; i++) {
    const sL = Math.max(-0.98, Math.min(0.98, L[i]));
    const sR = Math.max(-0.98, Math.min(0.98, R[i]));
    buf.writeInt16LE(Math.round(sL * 32767), off);
    buf.writeInt16LE(Math.round(sR * 32767), off + 2);
    off += 4;
  }
  fs.writeFileSync(filePath, buf);
}

function measureLoudness(audioPath) {
  const r = spawnSync(
    'ffmpeg',
    ['-v', 'info', '-i', audioPath, '-af', 'ebur128=peak=true', '-f', 'null', '-'],
    { encoding: 'utf8' },
  );
  const text = r.stderr || '';
  const summaryIdx = text.lastIndexOf('Summary:');
  const tail = summaryIdx >= 0 ? text.slice(summaryIdx) : text;
  const iMatch = tail.match(/I:\s*(-?\d+(?:\.\d+)?)\s*LUFS/);
  const lraMatch = tail.match(/LRA:\s*(-?\d+(?:\.\d+)?)\s*LU/);
  const tpMatch = tail.match(/Peak:\s*(-?\d+(?:\.\d+)?)\s*dBFS/);
  return {
    integratedLufs: iMatch ? Number(iMatch[1]) : null,
    lraLu: lraMatch ? Number(lraMatch[1]) : null,
    truePeakDbtp: tpMatch ? Number(tpMatch[1]) : null,
  };
}

// Compute exact integer-frame schedule with overlapping live incoming transitions:
// Transition i -> i+1 consumes the first `transFrames` frames of Scene i+1 live, and
// Scene i+1's standalone segment continues seamlessly at frame `transFrames`.
export function computeSchedule() {
  const spec = JSON.parse(fs.readFileSync(TIMELINE_PATH, 'utf8'));
  const fps = spec.fps || 30;
  let cursor = 0;
  let prevTransFrames = 0;
  const scenes = [];
  for (let i = 0; i < spec.scenes.length; i++) {
    const s = spec.scenes[i];
    const animFrames = s.animFrames;
    const solidFrames = Math.round((s.solidSec || 0) * fps);
    const fadeOutFrames = s.fadeOutFrames || 0;
    const transFrames = s.trans ? (s.transFrames || 18) : 0;
    const leadInFrames = i === 0 ? 0 : prevTransFrames;
    const standaloneAnimFrames = Math.max(1, animFrames - leadInFrames);
    // Chapter starts right when this scene begins appearing in the incoming transition.
    const inFrame = Math.max(0, cursor - leadInFrames);
    const bodyStartFrame = cursor;
    const bodyFrames = standaloneAnimFrames + solidFrames + fadeOutFrames;
    const bodyOutFrame = bodyStartFrame + bodyFrames;
    const outFrame = bodyOutFrame + transFrames;
    cursor = outFrame;
    prevTransFrames = transFrames;
    scenes.push({
      ...s,
      index: i,
      inFrame,
      bodyStartFrame,
      leadInFrames,
      animFrames,
      standaloneAnimFrames,
      solidFrames,
      fadeOutFrames,
      bodyFrames,
      bodyOutFrame,
      transFrames,
      outFrame,
    });
  }
  return {
    fps,
    title: spec.title,
    audioStyle: spec.audioStyle,
    totalFrames: cursor,
    durationSec: Number((cursor / fps).toFixed(4)),
    scenes,
  };
}

export function buildTimelineAndAudio() {
  const plan = computeSchedule();
  const { fps, totalFrames, scenes } = plan;
  fs.mkdirSync(WORK_DIR, { recursive: true });

  const totalSec = totalFrames / fps;
  const totalSamples = Math.round(totalSec * SR);
  const L = new Float32Array(totalSamples);
  const R = new Float32Array(totalSamples);
  const rng = mulberry32(20261228);

  // Expressive harmonic journey: D minor 9 -> Bbmaj9 -> Fmaj9 -> Csus2 -> Gm9 -> Bbmaj9 -> F Lydian sunrise
  const harmony = [
    { pad: [50, 57, 62, 65, 69], melody: [[0.35, 62, 0.20, 3.2], [1.45, 69, 0.17, 2.8], [2.40, 74, 0.16, 2.6], [3.25, 72, 0.15, 2.2]], pulse: null, chimes: [0.95] },
    { pad: [46, 53, 58, 62, 65], melody: [[0.30, 62, 0.18, 2.8], [1.10, 65, 0.16, 2.4], [2.25, 69, 0.17, 2.8], [3.55, 74, 0.19, 3.0], [4.65, 72, 0.15, 2.4], [5.85, 69, 0.17, 2.8], [6.95, 74, 0.18, 2.8], [8.10, 77, 0.16, 2.4]], pulse: [58, 62, 65, 69], chimes: [1.3, 4.3, 7.2] },
    { pad: [41, 48, 53, 57, 64], melody: [[0.35, 60, 0.18, 2.8], [1.25, 64, 0.16, 2.5], [2.30, 67, 0.17, 2.6], [3.60, 72, 0.21, 3.4], [4.70, 69, 0.17, 2.8], [5.90, 72, 0.16, 2.6], [7.20, 76, 0.17, 2.6], [8.25, 72, 0.14, 2.2]], pulse: [53, 57, 60, 64], chimes: [3.45, 4.65] },
    { pad: [48, 55, 60, 62, 67], melody: [[0.35, 60, 0.18, 2.8], [1.40, 67, 0.17, 2.6], [2.55, 69, 0.16, 2.5], [3.65, 72, 0.19, 3.0], [4.85, 74, 0.19, 3.2], [6.10, 72, 0.16, 2.6], [7.30, 67, 0.15, 2.4]], pulse: [60, 62, 67, 69], chimes: [2.65, 4.70] },
    { pad: [43, 50, 55, 58, 65], melody: [[0.40, 62, 0.18, 3.0], [1.55, 65, 0.17, 2.8], [2.80, 69, 0.18, 3.0], [4.15, 70, 0.17, 2.8], [5.40, 74, 0.18, 3.0], [6.65, 69, 0.16, 2.6]], pulse: null, chimes: [1.8, 4.2, 6.0] },
    { pad: [46, 53, 57, 62, 69], melody: [[0.30, 62, 0.18, 2.8], [1.20, 65, 0.16, 2.5], [2.25, 69, 0.18, 2.8], [3.40, 72, 0.17, 2.8], [4.55, 74, 0.19, 3.0], [5.75, 76, 0.18, 2.8], [6.90, 74, 0.17, 2.8], [7.95, 72, 0.16, 2.4]], pulse: [58, 62, 65, 69], chimes: [1.4, 3.0, 4.6, 6.2, 7.6] },
    { pad: [41, 48, 53, 57, 60, 67], melody: [[0.45, 60, 0.18, 3.0], [1.35, 64, 0.17, 2.8], [2.25, 69, 0.17, 2.6], [3.10, 72, 0.19, 2.4]], pulse: null, chimes: [0.55] },
  ];

  const beatSec = 0.56; // Calm ~107 BPM half-time pulse

  for (let i = 0; i < scenes.length; i++) {
    const s = scenes[i];
    const h = harmony[i % harmony.length];
    const startSec = s.inFrame / fps;
    const endSec = s.outFrame / fps;
    const durSec = endSec - startSec;
    const isLast = i === scenes.length - 1;
    const hasSunrise = s.trans === 'sunrise';

    // Warm breathing chord bed + low root cello note
    addPadChord(L, R, Math.max(0, startSec - 0.25), isLast ? endSec - 0.55 : endSec + 0.35, h.pad, isLast ? 0.125 : 0.098);
    addFeltNote(L, R, startSec + 0.06, h.pad[0], 0.22, 4.8, -0.22, rng);

    // Expressive felt-piano melodic motif (non-mechanical phrasing)
    for (let m = 0; m < h.melody.length; m++) {
      const [offset, midi, vel, ndur] = h.melody[m];
      const t = startSec + offset;
      if (t >= (isLast ? endSec - 1.6 : endSec - 0.35)) continue;
      const pan = ((m % 5) - 2) * 0.16;
      addFeltNote(L, R, t + (rng() - 0.5) * 0.02, midi, vel, Math.min(ndur, endSec - t), pan, rng);
    }

    // Subtle rhythmic muted marimba pulse on active showcase chapters
    if (h.pulse) {
      let step = 0;
      for (let t = startSec + 0.45; t < endSec - 0.75; t += beatSec) {
        const accent = step % 4 === 0 ? 1.0 : step % 2 === 0 ? 0.68 : 0.48;
        const midi = h.pulse[step % h.pulse.length];
        const pan = ((step % 4) - 1.5) * 0.18;
        addSoftPluck(L, R, t, midi, 0.044 * accent, pan);
        step++;
      }
    }

    // Beat-synced delicate harmonic pings on key reveals
    for (let c = 0; c < (h.chimes || []).length; c++) {
      const t = startSec + h.chimes[c];
      if (t < endSec - 0.8) {
        addRevealChime(L, R, t, h.pad[h.pad.length - 1] + 12, 0.062, (c % 2 === 0 ? 0.26 : -0.26));
      }
    }

    // Airy transition swell centered on outgoing transition
    if (s.trans && s.transFrames > 0) {
      const transMid = (s.bodyOutFrame + s.transFrames * 0.5) / fps;
      addTransitionSwell(L, R, transMid, hasSunrise ? 1.85 : 0.78, hasSunrise ? 0.044 : 0.026, rng);
    }

    // Luminous F Lydian sunrise bloom across the 48-frame dawn relight
    if (hasSunrise) {
      const sunStart = s.bodyOutFrame / fps;
      addPadChord(L, R, sunStart - 0.15, endSec + 0.9, [53, 60, 64, 67, 72, 76], 0.12);
      addFeltNote(L, R, sunStart + 0.12, 69, 0.17, 3.0, -0.18, rng);
      addFeltNote(L, R, sunStart + 0.55, 72, 0.17, 2.8, 0.14, rng);
      addFeltNote(L, R, sunStart + 0.96, 76, 0.16, 2.6, 0.28, rng);
      addRevealChime(L, R, sunStart + 0.80, 81, 0.075, 0.15);
    }

    if (isLast) {
      // Gentle major-9 closing cadence fading smoothly to pure silence
      const cad = Math.max(startSec + durSec * 0.52, endSec - 2.25);
      addFeltNote(L, R, cad, 53, 0.18, 2.0, -0.14, rng);
      addFeltNote(L, R, cad + 0.06, 60, 0.16, 1.9, 0.14, rng);
      addFeltNote(L, R, cad + 0.14, 69, 0.13, 1.8, 0.04, rng);
    }
  }

  const [revL, revR] = applyVelvetSpace(L, R, 0.30);

  const fadeInN = Math.round(0.40 * SR);
  const silenceTailN = Math.round(0.10 * SR);
  const fadeOutN = Math.round(1.45 * SR);
  const fadeOutStart = Math.max(fadeInN, totalSamples - silenceTailN - fadeOutN);

  for (let i = 0; i < totalSamples; i++) {
    let g = 1.0;
    if (i < fadeInN) g *= 0.5 - 0.5 * Math.cos((Math.PI * i) / fadeInN);
    if (i >= totalSamples - silenceTailN) {
      g = 0.0;
    } else if (i >= fadeOutStart) {
      const p = (i - fadeOutStart) / fadeOutN;
      g *= 0.5 + 0.5 * Math.cos(Math.PI * p);
    }
    revL[i] *= g;
    revR[i] *= g;
  }

  const rawWav = path.join(WORK_DIR, 'soundtrack-raw.wav');
  const masterWav = path.join(WORK_DIR, 'master-mix.wav');
  writeStereoWav16(rawWav, revL, revR);

  const pass1 = spawnSync(
    'ffmpeg',
    [
      '-v', 'info', '-i', rawWav,
      '-af', 'lowpass=f=7400,loudnorm=I=-16.0:TP=-1.5:LRA=4.5:print_format=json',
      '-f', 'null', '-',
    ],
    { encoding: 'utf8' },
  );
  const m = (pass1.stderr || '').match(/\{[\s\S]*"input_i"[\s\S]*\}/);
  let normFilter = 'lowpass=f=7400,loudnorm=I=-16.0:TP=-1.5:LRA=4.5';
  if (m) {
    const s = JSON.parse(m[0]);
    normFilter =
      `lowpass=f=7400,loudnorm=I=-16.0:TP=-1.5:LRA=4.5:linear=true:` +
      `measured_I=${s.input_i}:measured_LRA=${s.input_lra}:measured_TP=${s.input_tp}:` +
      `measured_thresh=${s.input_thresh}:offset=${s.target_offset}`;
  }
  const fadeOutSec = Math.max(0.5, totalSec - 0.14);
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-i', rawWav,
    '-af', `${normFilter},afade=t=out:st=${fadeOutSec.toFixed(3)}:d=0.06,atrim=0:${totalSec.toFixed(6)},asetpts=PTS-STARTPTS`,
    '-ar', String(SR),
    '-ac', '2',
    '-c:a', 'pcm_s16le',
    masterWav,
  ]);

  const loudness = measureLoudness(masterWav);
  const out = {
    ...plan,
    masterAudioRel: 'work/master-mix.wav',
    loudness,
  };
  fs.writeFileSync(path.join(WORK_DIR, 'timed-plan.json'), JSON.stringify(out, null, 2) + '\n');
  return out;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const plan = buildTimelineAndAudio();
  console.log(
    `[audio] OK ${plan.totalFrames} frames (${plan.durationSec}s), ` +
    `LUFS=${plan.loudness.integratedLufs}, LRA=${plan.loudness.lraLu}, TP=${plan.loudness.truePeakDbtp} dBTP`,
  );
}
