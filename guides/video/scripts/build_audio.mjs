#!/usr/bin/env node
// Deterministic minimalist instrumental soundtrack builder for EveryIndex Product Film.
// Zero TTS / zero voiceover: warm felt-piano voicings, velvety breathing pads, subtle stereo
// room space, harmonic chapter blooms, and a warm F Lydian / major sunrise resolution into the
// closing card. Mastered to -16.0 LUFS (LRA <= 5.0 LU, TP <= -1.5 dBTP, final 80 ms < -100 dBFS).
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

// Warm acoustic felt-piano note with soft hammer transient, natural harmonic rolloff, and micro-detune.
function addFeltNote(L, R, startSec, midi, vel, durSec, pan = 0) {
  const f0 = midiHz(midi);
  const start = Math.max(0, Math.round(startSec * SR));
  const len = Math.min(L.length - start, Math.round(durSec * SR));
  if (len <= 0) return;

  const gainL = vel * Math.cos(((pan + 1) * Math.PI) / 4);
  const gainR = vel * Math.sin(((pan + 1) * Math.PI) / 4);
  const atk = Math.max(1, Math.round(0.016 * SR));
  const tau1 = durSec * 0.38;
  const tau2 = durSec * 0.17;
  const tau3 = durSec * 0.08;
  const w1 = (2 * Math.PI * f0) / SR;
  const w2 = (2 * Math.PI * f0 * 2.0006) / SR;
  const w3 = (2 * Math.PI * f0 * 3.0019) / SR;

  for (let i = 0; i < len; i++) {
    const t = i / SR;
    const envAtk = i < atk ? 0.5 - 0.5 * Math.cos((Math.PI * i) / atk) : 1.0;
    const tailFade = i > len - 2400 ? (len - i) / 2400 : 1.0;
    const s =
      envAtk *
      tailFade *
      (0.78 * Math.sin(w1 * i) * Math.exp(-t / tau1) +
        0.17 * Math.sin(w2 * i + 0.28) * Math.exp(-t / tau2) +
        0.04 * Math.sin(w3 * i + 0.65) * Math.exp(-t / tau3));
    L[start + i] += s * gainL;
    R[start + i] += s * gainR;
  }
}

function addPadChord(L, R, startSec, endSec, midis, level = 0.095) {
  const start = Math.max(0, Math.round(startSec * SR));
  const end = Math.min(L.length, Math.round(endSec * SR));
  const len = end - start;
  if (len <= 0) return;

  const fadeIn = Math.min(Math.round(1.8 * SR), Math.floor(len * 0.38));
  const fadeOut = Math.min(Math.round(2.4 * SR), Math.floor(len * 0.42));
  const perVoice = level / Math.max(1, midis.length);

  for (let v = 0; v < midis.length; v++) {
    const f = midiHz(midis[v]);
    const detuneL = 1 - 0.0015 * (v % 2 === 0 ? 1 : -1);
    const detuneR = 1 + 0.0017 * (v % 2 === 0 ? 1 : -1);
    const wL = (2 * Math.PI * f * detuneL) / SR;
    const wR = (2 * Math.PI * f * detuneR) / SR;
    const lfoW = (2 * Math.PI * (0.10 + v * 0.025)) / SR;
    const ph = v * 1.41;

    for (let i = 0; i < len; i++) {
      let env = 1.0;
      if (i < fadeIn) env *= 0.5 - 0.5 * Math.cos((Math.PI * i) / fadeIn);
      if (i > len - fadeOut) env *= 0.5 - 0.5 * Math.cos((Math.PI * (len - i)) / fadeOut);
      const breath = 0.87 + 0.13 * Math.sin(lfoW * i + ph);
      const amp = perVoice * env * breath;
      L[start + i] += amp * (0.87 * Math.sin(wL * i + ph) + 0.13 * Math.sin(2 * wL * i));
      R[start + i] += amp * (0.87 * Math.sin(wR * i + ph + 0.38) + 0.13 * Math.sin(2 * wR * i + 0.22));
    }
  }
}

function applyVelvetSpace(L, R, wet = 0.32) {
  const n = L.length;
  const tapsL = [Math.round(0.039 * SR), Math.round(0.074 * SR), Math.round(0.123 * SR), Math.round(0.179 * SR)];
  const tapsR = [Math.round(0.045 * SR), Math.round(0.087 * SR), Math.round(0.135 * SR), Math.round(0.197 * SR)];
  const decays = [0.48, 0.40, 0.32, 0.25];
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
    lpL = lpL * 0.69 + rL * 0.31;
    lpR = lpR * 0.69 + rR * 0.31;
    outL[i] = L[i] * (1 - wet * 0.35) + lpL * wet;
    outR[i] = R[i] * (1 - wet * 0.35) + lpR * wet;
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

export function computeSchedule() {
  const spec = JSON.parse(fs.readFileSync(TIMELINE_PATH, 'utf8'));
  const fps = spec.fps || 30;
  let cursor = 0;
  const scenes = [];
  for (let i = 0; i < spec.scenes.length; i++) {
    const s = spec.scenes[i];
    const animFrames = s.animFrames;
    const solidFrames = Math.round(s.solidSec * fps);
    const fadeOutFrames = s.fadeOutFrames || 0;
    const transFrames = s.trans ? (s.transFrames || 20) : 0;
    const inFrame = cursor;
    const bodyFrames = animFrames + solidFrames + fadeOutFrames;
    const bodyOutFrame = inFrame + bodyFrames;
    const outFrame = bodyOutFrame + transFrames;
    cursor = outFrame;
    scenes.push({
      ...s,
      index: i,
      inFrame,
      animFrames,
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
  const rng = mulberry32(20261224);

  // Serene twilight-to-dawn harmonic journey (D Dorian -> warm F Lydian sunrise resolution).
  const harmony = [
    { pad: [50, 57, 62, 65, 69], arp: [62, 69, 72, 74] },                 // intro: Dm9 stillness
    { pad: [46, 53, 58, 62, 65], arp: [62, 65, 69, 74, 72, 69, 65, 62] }, // branch: Bbmaj7 flow
    { pad: [41, 48, 53, 57, 64], arp: [60, 64, 67, 72, 69, 64, 67, 72] }, // optical-proof: Fmaj9 focus
    { pad: [48, 55, 60, 62, 67], arp: [60, 62, 67, 72, 74, 72, 67, 62] }, // agent: Csus2 clarity
    { pad: [43, 50, 55, 58, 65], arp: [62, 65, 69, 70, 74, 69, 65, 62] }, // layers: Gm9 calm trust
    { pad: [46, 53, 57, 62, 69], arp: [62, 65, 69, 72, 76, 74, 72, 69] }, // orbit + sunrise bloom: Bbmaj9 -> Lydian lift
    { pad: [41, 48, 53, 57, 60, 67], arp: [60, 64, 69, 72, 69] },         // outro (daylight): luminous Fmaj9 resolution
  ];

  for (let i = 0; i < scenes.length; i++) {
    const s = scenes[i];
    const h = harmony[i % harmony.length];
    const startSec = s.inFrame / fps;
    const endSec = s.outFrame / fps;
    const isLast = i === scenes.length - 1;
    const hasSunrise = s.trans === 'sunrise';

    addPadChord(L, R, Math.max(0, startSec - 0.25), isLast ? endSec - 0.55 : endSec + 0.4, h.pad, isLast ? 0.13 : 0.105);
    addFeltNote(L, R, startSec + 0.08, h.pad[0], 0.21, 5.4, -0.18);

    const stepSec = i === 0 ? 1.45 : 1.24;
    const stopAt = isLast ? endSec - 2.1 : endSec - 0.45;
    let step = 0;
    for (let t = startSec + 0.42; t < stopAt; t += stepSec) {
      const midi = h.arp[step % h.arp.length];
      const jitter = (rng() - 0.5) * 0.03;
      const vel = (0.145 + rng() * 0.04) * (step === 0 ? 1.14 : 1.0);
      const pan = ((step % 4) - 1.5) * 0.22;
      addFeltNote(L, R, t + jitter, midi, vel, 3.6, pan);
      step++;
    }

    // Sunrise shimmer bloom during the 54-frame dark-to-light relight into the closing daylight card.
    if (hasSunrise) {
      const sunStart = s.bodyOutFrame / fps;
      addPadChord(L, R, sunStart - 0.2, endSec + 0.8, [53, 60, 64, 67, 72, 76], 0.12);
      addFeltNote(L, R, sunStart + 0.18, 69, 0.17, 3.2, -0.2);
      addFeltNote(L, R, sunStart + 0.62, 72, 0.16, 3.0, 0.15);
      addFeltNote(L, R, sunStart + 1.08, 76, 0.15, 2.8, 0.28);
    }

    if (isLast) {
      addFeltNote(L, R, endSec - 2.2, 53, 0.18, 2.0, -0.12);
      addFeltNote(L, R, endSec - 2.15, 60, 0.16, 1.95, 0.12);
      addFeltNote(L, R, endSec - 2.05, 69, 0.12, 1.85, 0.04);
    }
  }

  const [revL, revR] = applyVelvetSpace(L, R, 0.32);

  const fadeInN = Math.round(0.45 * SR);
  const silenceTailN = Math.round(0.1 * SR);
  const fadeOutN = Math.round(1.5 * SR);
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
      '-af', 'lowpass=f=6800,loudnorm=I=-16.0:TP=-1.5:LRA=4.5:print_format=json',
      '-f', 'null', '-',
    ],
    { encoding: 'utf8' },
  );
  const m = (pass1.stderr || '').match(/\{[\s\S]*"input_i"[\s\S]*\}/);
  let normFilter = 'lowpass=f=6800,loudnorm=I=-16.0:TP=-1.5:LRA=4.5';
  if (m) {
    const s = JSON.parse(m[0]);
    normFilter =
      `lowpass=f=6800,loudnorm=I=-16.0:TP=-1.5:LRA=4.5:linear=true:` +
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
