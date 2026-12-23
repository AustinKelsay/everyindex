#!/usr/bin/env node
// Generates 48 kHz stereo narration stems from guides/video/narration.json,
// computes exact integer-frame timing BEFORE rendering animation, and mixes
// spoken narration + a subtle low-volume ambient bed mastered to -16.0 LUFS
// (LRA <= 5 LU, TP <= -1.5 dBTP).
//
// Modular voice swap: drop custom WAV takes at
//   guides/video/assets/narration/<beat-id>.wav (48 kHz stereo or mono)
// and run with --use-existing-stems to re-time & remix without calling `say`.
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const VIDEO_DIR = path.resolve(SCRIPT_DIR, '..');
const NARRATION_JSON = path.join(VIDEO_DIR, 'narration.json');
const STEMS_DIR = path.join(VIDEO_DIR, 'assets/narration');
const WORK_DIR = path.join(VIDEO_DIR, 'work');
const args = new Set(process.argv.slice(2));

function execOrThrow(cmd, argv, opts = {}) {
  const r = spawnSync(cmd, argv, { encoding: 'utf8', ...opts });
  if (r.status !== 0) {
    throw new Error(`${cmd} ${argv.join(' ')} failed (${r.status}):\n${r.stderr || r.stdout}`);
  }
  return r;
}

function probeDurationSec(file) {
  const r = execOrThrow('ffprobe', [
    '-v', 'error',
    '-show_entries', 'format=duration',
    '-of', 'default=noprint_wrappers=1:nokey=1',
    file,
  ]);
  const sec = Number(r.stdout.trim());
  if (!Number.isFinite(sec) || sec <= 0) throw new Error(`Invalid duration for ${file}: ${r.stdout}`);
  return sec;
}

export function buildNarrationAndMix({ useExisting = false } = {}) {
  const spec = JSON.parse(fs.readFileSync(NARRATION_JSON, 'utf8'));
  const fps = spec.fps || 30;
  fs.mkdirSync(STEMS_DIR, { recursive: true });
  fs.mkdirSync(WORK_DIR, { recursive: true });

  const timeline = [];
  let cursorFrames = 0;

  for (let i = 0; i < spec.beats.length; i++) {
    const beat = spec.beats[i];
    const stemWav = path.join(STEMS_DIR, `${String(i + 1).padStart(2, '0')}-${beat.id}.wav`);
    const rawAiff = path.join(WORK_DIR, `${beat.id}.aiff`);

    if (!useExisting || !fs.existsSync(stemWav)) {
      execOrThrow('say', [
        '-v', spec.voice || 'Daniel',
        '-r', String(spec.rateWpm || 172),
        '-o', rawAiff,
        beat.spoken,
      ]);
      // Trim leading/trailing digital silence, normalize voice stem gently, resample to 48kHz stereo PCM.
      execOrThrow('ffmpeg', [
        '-y', '-v', 'error',
        '-i', rawAiff,
        '-af', 'silenceremove=start_periods=1:start_silence=0.04:start_threshold=-45dB,areverse,silenceremove=start_periods=1:start_silence=0.05:start_threshold=-45dB,areverse,highpass=f=75,acompressor=threshold=-20dB:ratio=2.4:attack=8:release=90:makeup=2',
        '-ar', '48000', '-ac', '2', '-c:a', 'pcm_s24le',
        stemWav,
      ]);
    } else {
      // Ensure custom stem is 48 kHz stereo PCM in work dir if needed.
      const normWav = path.join(WORK_DIR, `${beat.id}-norm.wav`);
      execOrThrow('ffmpeg', [
        '-y', '-v', 'error',
        '-i', stemWav,
        '-ar', '48000', '-ac', '2', '-c:a', 'pcm_s24le',
        normWav,
      ]);
      fs.copyFileSync(normWav, stemWav);
    }

    const speechSec = probeDurationSec(stemWav);
    const leadSec = i === 0 ? (spec.leadInSec ?? 0.45) : 0.35;
    const tailSec = i === spec.beats.length - 1 ? (spec.closingHoldSec ?? 1.35) : (spec.tailPadSec ?? 0.55);
    const shotFrames = Math.ceil((leadSec + speechSec + tailSec) * fps);
    const inFrame = cursorFrames;
    const outFrame = inFrame + shotFrames;
    const speechStartSec = (inFrame / fps) + leadSec;

    // Build exact per-beat padded WAV matching shotFrames / fps to the sample.
    const beatFullSec = shotFrames / fps;
    const beatPadded = path.join(WORK_DIR, `beat-${String(i + 1).padStart(2, '0')}.wav`);
    const delayMs = Math.round(leadSec * 1000);
    execOrThrow('ffmpeg', [
      '-y', '-v', 'error',
      '-i', stemWav,
      '-af', `adelay=${delayMs}|${delayMs},apad=whole_dur=${beatFullSec.toFixed(6)},atrim=0:${beatFullSec.toFixed(6)}`,
      '-ar', '48000', '-ac', '2', '-c:a', 'pcm_s24le',
      beatPadded,
    ]);

    timeline.push({
      index: i,
      id: beat.id,
      chapter: beat.chapter,
      spoken: beat.spoken,
      captions: beat.captions,
      stemRel: path.relative(VIDEO_DIR, stemWav),
      inFrame,
      outFrame,
      frames: shotFrames,
      startSec: Number((inFrame / fps).toFixed(4)),
      endSec: Number((outFrame / fps).toFixed(4)),
      speechStartOffsetSec: Number(leadSec.toFixed(4)),
      speechDurationSec: Number(speechSec.toFixed(4)),
      speechStartSec: Number(speechStartSec.toFixed(4)),
    });
    cursorFrames = outFrame;
  }

  const totalFrames = cursorFrames;
  const totalSec = totalFrames / fps;

  // Concatenate exact padded voice beats into one continuous narration track.
  const concatList = path.join(WORK_DIR, 'voice-concat.txt');
  fs.writeFileSync(
    concatList,
    timeline.map((_, i) => `file 'beat-${String(i + 1).padStart(2, '0')}.wav'`).join('\n') + '\n',
  );
  const voiceTrack = path.join(WORK_DIR, 'voice-full.wav');
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-f', 'concat', '-safe', '0', '-i', concatList,
    '-ar', '48000', '-ac', '2', '-c:a', 'pcm_s24le',
    voiceTrack,
  ]);

  // Synthesize a very subtle, warm low-volume ambient pad (A2 + E3 + B3 + C#4 soft fifth/add9 drone),
  // low-passed to 420 Hz, cleanly ducked underneath voice (~22 dB below narration) so consonants stay crystal clear.
  const bedTrack = path.join(WORK_DIR, 'ambient-bed.wav');
  const fadeOutStart = Math.max(0, totalSec - 1.8).toFixed(3);
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-f', 'lavfi',
    '-i', `aevalsrc=exprs='0.018*sin(2*PI*110*t)+0.012*sin(2*PI*164.81*t)+0.009*sin(2*PI*220*t)+0.006*sin(2*PI*246.94*t)*(0.85+0.15*sin(2*PI*0.18*t))':s=48000:d=${totalSec.toFixed(6)}:c=stereo`,
    '-af', `lowpass=f=380,highpass=f=65,volume=-16dB,afade=t=in:st=0:d=1.2,afade=t=out:st=${fadeOutStart}:d=1.8`,
    '-ar', '48000', '-ac', '2', '-c:a', 'pcm_s24le',
    bedTrack,
  ]);

  // Mix voice + sidechain-ducked bed, then two-pass EBU R128 loudnorm to -16.0 LUFS, LRA <= 5 LU, TP <= -1.5 dBTP.
  const preMix = path.join(WORK_DIR, 'premix.wav');
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-i', voiceTrack,
    '-i', bedTrack,
    '-filter_complex',
    `[0:a]asplit=2[vmain][vsc];[1:a][vsc]sidechaincompress=threshold=0.015:ratio=6:attack=15:release=320[ducked];[vmain][ducked]amix=inputs=2:duration=first:normalize=0,atrim=0:${totalSec.toFixed(6)}[mix]`,
    '-map', '[mix]',
    '-ar', '48000', '-ac', '2', '-c:a', 'pcm_s24le',
    preMix,
  ]);

  // Pass 1: measure loudnorm stats.
  const pass1 = execOrThrow('ffmpeg', [
    '-v', 'info',
    '-i', preMix,
    '-af', 'loudnorm=I=-16:TP=-1.5:LRA=5:print_format=json',
    '-f', 'null', '-',
  ]);
  const jsonMatch = pass1.stderr.match(/\{[\s\S]*"input_i"[\s\S]*\}/);
  if (!jsonMatch) throw new Error('Could not parse loudnorm pass 1 stats');
  const stats = JSON.parse(jsonMatch[0]);

  const masterWav = path.join(WORK_DIR, 'master-audio.wav');
  execOrThrow('ffmpeg', [
    '-y', '-v', 'error',
    '-i', preMix,
    '-af', [
      `loudnorm=I=-16:TP=-1.5:LRA=5:linear=true`,
      `measured_I=${stats.input_i}`,
      `measured_LRA=${stats.input_lra}`,
      `measured_TP=${stats.input_tp}`,
      `measured_thresh=${stats.input_thresh}`,
      `offset=${stats.target_offset}`,
    ].join(':') + `,atrim=0:${totalSec.toFixed(6)},apad=whole_dur=${totalSec.toFixed(6)}`,
    '-ar', '48000', '-ac', '2', '-c:a', 'pcm_s24le',
    masterWav,
  ]);

  // Measure final mastered loudness for verification log.
  const verify = execOrThrow('ffmpeg', [
    '-v', 'info',
    '-i', masterWav,
    '-af', 'loudnorm=I=-16:TP=-1.5:LRA=5:print_format=json',
    '-f', 'null', '-',
  ]);
  const finalMatch = verify.stderr.match(/\{[\s\S]*"input_i"[\s\S]*\}/);
  const finalStats = finalMatch ? JSON.parse(finalMatch[0]) : null;

  const timedPlan = {
    fps,
    totalFrames,
    lastFrame: totalFrames - 1,
    durationSec: Number(totalSec.toFixed(4)),
    voice: spec.voice,
    rateWpm: spec.rateWpm,
    masterAudioRel: path.relative(VIDEO_DIR, masterWav),
    loudness: finalStats
      ? {
          integratedLufs: Number(finalStats.input_i),
          truePeakDbtp: Number(finalStats.input_tp),
          lraLu: Number(finalStats.input_lra),
        }
      : null,
    beats: timeline,
  };
  fs.writeFileSync(path.join(WORK_DIR, 'timed-plan.json'), JSON.stringify(timedPlan, null, 2) + '\n');
  return timedPlan;
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const plan = buildNarrationAndMix({ useExisting: args.has('--use-existing-stems') });
  console.log(
    `Narration & master mix ready: ${plan.totalFrames} frames (${plan.durationSec}s @ ${plan.fps} fps), ` +
    `LUFS=${plan.loudness?.integratedLufs}, LRA=${plan.loudness?.lraLu}, TP=${plan.loudness?.truePeakDbtp} dBTP`,
  );
  for (const b of plan.beats) {
    console.log(`  [${String(b.inFrame).padStart(4)}, ${String(b.outFrame).padStart(4)})  ${b.startSec.toFixed(2)}s..${b.endSec.toFixed(2)}s  ${b.id} — ${b.chapter}`);
  }
}
