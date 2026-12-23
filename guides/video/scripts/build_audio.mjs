#!/usr/bin/env node
// Deterministic minimalist instrumental soundtrack builder for EveryIndex walkthrough video.
// Zero TTS / zero voiceover: warm felt-piano voicings + velvety breathing pad + gentle stereo
// room decay synced to chapter boundaries, mastered to -16.0 LUFS (LRA <= 5 LU, TP <= -1.5 dBTP)
// with pure silence on the final 80 ms (< -100 dBFS).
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

// Deterministic Mulberry32 PRNG for subtle human felt-piano rubato & velocity variation.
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

// Add one warm felt-piano note directly into stereo Float32 buffers.
function addFeltNote(L, R, startSec, midi, vel, durSec, pan = 0) {
  const f0 = midiHz(midi);
  const start = Math.max(0, Math.round(startSec * SR));
  const len = Math.min(L.length - start, Math.round(durSec * SR));
  if (len <= 0) return;

  const gainL = vel * Math.cos(((pan + 1) * Math.PI) / 4);
  const gainR = vel * Math.sin(((pan + 1) * Math.PI) / 4);
  const atk = Math.max(1, Math.round(0.014 * SR));
  const tau1 = durSec * 0.36;
  const tau2 = durSec * 0.16;
  const tau3 = durSec * 0.08;
  const w1 = (2 * Math.PI * f0) / SR;
  const w2 = (2 * Math.PI * f0 * 2.0007) / SR;
  const w3 = (2 * Math.PI * f0 * 3.0022) / SR;

  for (let i = 0; i < len; i++) {
    const t = i / SR;
    const envAtk = i < atk ? 0.5 - 0.5 * Math.cos((Math.PI * i) / atk) : 1.0;
    const tailFade = i > len - 1920 ? (len - i) / 1920 : 1.0;
    const s =
      envAtk *
      tailFade *
      (0.76 * Math.sin(w1 * i) * Math.exp(-t / tau1) +
        0.18 * Math.sin(w2 * i + 0.3) * Math.exp(-t / tau2) +
        0.045 * Math.sin(w3 * i + 0.7) * Math.exp(-t / tau3));
    L[start + i] += s * gainL;
    R[start + i] += s * gainR;
  }
}

// Add a soft breathing warm pad chord spanning [startSec, endSec).
function addPadChord(L, R, startSec, endSec, midis, level = 0.085) {
  const start = Math.max(0, Math.round(startSec * SR));
  const end = Math.min(L.length, Math.round(endSec * SR));
  const len = end - start;
  if (len <= 0) return;

  const fadeIn = Math.min(Math.round(1.6 * SR), Math.floor(len * 0.35));
  const fadeOut = Math.min(Math.round(2.2 * SR), Math.floor(len * 0.4));
  const perVoice = level / Math.max(1, midis.length);

  for (let v = 0; v < midis.length; v++) {
    const f = midiHz(midis[v]);
    const detuneL = 1 - 0.0014 * (v % 2 === 0 ? 1 : -1);
    const detuneR = 1 + 0.0016 * (v % 2 === 0 ? 1 : -1);
    const wL = (2 * Math.PI * f * detuneL) / SR;
    const wR = (2 * Math.PI * f * detuneR) / SR;
    const lfoW = (2 * Math.PI * (0.11 + v * 0.03)) / SR;
    const ph = v * 1.37;

    for (let i = 0; i < len; i++) {
      let env = 1.0;
      if (i < fadeIn) env *= 0.5 - 0.5 * Math.cos((Math.PI * i) / fadeIn);
      if (i > len - fadeOut) env *= 0.5 - 0.5 * Math.cos((Math.PI * (len - i)) / fadeOut);
      const breath = 0.88 + 0.12 * Math.sin(lfoW * i + ph);
      const amp = perVoice * env * breath;
      L[start + i] += amp * (0.86 * Math.sin(wL * i + ph) + 0.14 * Math.sin(2 * wL * i));
      R[start + i] += amp * (0.86 * Math.sin(wR * i + ph + 0.4) + 0.14 * Math.sin(2 * wR * i + 0.2));
    }
  }
}

// Gentle stereo velvet reverb using 4 cross-coupled feedback delay lines.
function applyVelvetSpace(L, R, wet = 0.28) {
  const n = L.length;
  const tapsL = [Math.round(0.037 * SR), Math.round(0.071 * SR), Math.round(0.119 * SR), Math.round(0.173 * SR)];
  const tapsR = [Math.round(0.043 * SR), Math.round(0.083 * SR), Math.round(0.131 * SR), Math.round(0.191 * SR)];
  const decays = [0.46, 0.38, 0.31, 0.24];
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
    lpL = lpL * 0.68 + rL * 0.32;
    lpR = lpR * 0.68 + rR * 0.32;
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
  buf.writeUInt16LE(1, 20); // PCM
  buf.writeUInt16LE(2, 22); // stereo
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

export function buildTimelineAndAudio() {
  const spec = JSON.parse(fs.readFileSync(TIMELINE_PATH, 'utf8'));
  const fps = spec.fps || 30;
  fs.mkdirSync(WORK_DIR, { recursive: true });

  // Build integer-frame half-open [inFrame, outFrame) schedule with WPM reading-pace check.
  let cursor = 0;
  const beats = [];
  for (let i = 0; i < spec.beats.length; i++) {
    const b = spec.beats[i];
    const frames = Math.round(b.durationSec * fps);
    const words = b.captions.join(' ').trim().split(/\s+/).filter(Boolean).length;
    const wpm = Math.round((words / (frames / fps)) * 60);
    if (wpm > 185) {
      throw new Error(`Pacing QA failed on beat ${b.id}: ${wpm} WPM exceeds 185 WPM cap`);
    }
    const inFrame = cursor;
    const outFrame = cursor + frames;
    cursor = outFrame;
    beats.push({
      index: i,
      id: b.id,
      chapter: b.chapter,
      captions: b.captions,
      inFrame,
      outFrame,
      frames,
      durationSec: Number((frames / fps).toFixed(4)),
      wpm,
    });
  }

  const totalFrames = cursor;
  const totalSec = totalFrames / fps;
  const totalSamples = Math.round(totalSec * SR);
  const L = new Float32Array(totalSamples);
  const R = new Float32Array(totalSamples);
  const rng = mulberry32(20261223);

  // Serene harmonic progression across the 6 chapters (D Dorian / F Major palette).
  const chapterHarmony = [
    { pad: [50, 57, 62, 65, 69], arp: [62, 65, 69, 72, 76, 69, 65, 74] }, // Dm9
    { pad: [46, 53, 58, 62, 65], arp: [62, 65, 69, 74, 72, 69, 65, 62] }, // Bbmaj7
    { pad: [41, 48, 53, 57, 64], arp: [60, 64, 67, 72, 69, 64, 67, 72] }, // Fmaj9
    { pad: [48, 55, 60, 62, 67], arp: [60, 62, 67, 72, 74, 72, 67, 62] }, // Csus2
    { pad: [43, 50, 55, 58, 65], arp: [62, 65, 69, 70, 74, 69, 65, 62] }, // Gm9
    { pad: [41, 48, 53, 57, 60], arp: [60, 64, 69, 72, 69, 64, 60] },     // Fmaj7 calm resolution
  ];

  for (let i = 0; i < beats.length; i++) {
    const b = beats[i];
    const h = chapterHarmony[i % chapterHarmony.length];
    const startSec = b.inFrame / fps;
    const endSec = b.outFrame / fps;
    const isLast = i === beats.length - 1;

    // Gentle warm pad spanning chapter (overlapping softly at chapter boundary)
    addPadChord(L, R, Math.max(0, startSec - 0.25), isLast ? endSec - 0.5 : endSec + 0.35, h.pad, 0.11);

    // Chapter-entry warm low bass felt note
    addFeltNote(L, R, startSec + 0.08, h.pad[0], 0.21, 5.2, -0.18);

    // Sparse, unhurried minimalist felt-piano motif across the chapter
    const stepSec = 1.28;
    const stopAt = isLast ? endSec - 2.3 : endSec - 0.55;
    let step = 0;
    for (let t = startSec + 0.45; t < stopAt; t += stepSec) {
      const midi = h.arp[step % h.arp.length];
      const jitter = (rng() - 0.5) * 0.032;
      const vel = (0.145 + rng() * 0.045) * (step === 0 ? 1.12 : 1.0);
      const pan = ((step % 4) - 1.5) * 0.22;
      addFeltNote(L, R, t + jitter, midi, vel, 3.4, pan);
      step++;
    }
    if (isLast) {
      // Final peaceful resolving dyad
      addFeltNote(L, R, endSec - 2.4, 53, 0.18, 2.2, -0.1);
      addFeltNote(L, R, endSec - 2.35, 60, 0.16, 2.15, 0.12);
    }
  }

  const [revL, revR] = applyVelvetSpace(L, R, 0.3);

  // Smooth opening fade (0.45s), closing fade (1.6s), and pure silence on final 100ms (< -100 dBFS).
  const fadeInN = Math.round(0.45 * SR);
  const silenceTailN = Math.round(0.1 * SR);
  const fadeOutN = Math.round(1.6 * SR);
  const fadeOutStart = Math.max(fadeInN, totalSamples - silenceTailN - fadeOutN);

  for (let i = 0; i < totalSamples; i++) {
    let g = 1.0;
    if (i < fadeInN) {
      g *= 0.5 - 0.5 * Math.cos((Math.PI * i) / fadeInN);
    }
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

  // Two-pass EBU R128 loudnorm to -16.0 LUFS, LRA <= 5 LU, TP <= -1.5 dBTP, preserving exact duration & clean tail.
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
  const plan = {
    fps,
    totalFrames,
    durationSec: Number(totalSec.toFixed(4)),
    masterAudioRel: 'work/master-mix.wav',
    audioStyle: spec.audioStyle,
    loudness,
    beats,
  };
  fs.writeFileSync(path.join(WORK_DIR, 'timed-plan.json'), JSON.stringify(plan, null, 2) + '\n');
  return plan;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const plan = buildTimelineAndAudio();
  console.log(
    `[audio] OK ${plan.totalFrames} frames (${plan.durationSec}s), ` +
    `LUFS=${plan.loudness.integratedLufs}, LRA=${plan.loudness.lraLu}, TP=${plan.loudness.truePeakDbtp} dBTP`,
  );
}
