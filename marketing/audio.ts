// Procedural ambient soundtrack for the Everyindex (eidx) explainer.
// 120 BPM bass and keys, soft percussion, UI foley and a closing chord, 48 kHz stereo,
// exactly timing.duration seconds long (frame-locked to the video).
// Loudness mastering (two-pass ffmpeg loudnorm to -16 LUFS, TP -1.5, LRA <= 5) happens in render.ts.
//
// Usage: bun marketing/audio.ts [out.wav]   (default: marketing/out/.work/soundtrack.raw.wav)
import { mkdirSync, writeFileSync } from "fs";
import { dirname, resolve } from "path";
import timing from "./timing.json";

export const SAMPLE_RATE = 48000;

export function synthesizeSoundtrack(outWav: string): { samples: number; seconds: number } {
  const SR = SAMPLE_RATE;
  const DUR = timing.duration;
  const N = Math.round(DUR * SR);
  const L = new Float32Array(N);
  const R = new Float32Array(N);
  const wetL = new Float32Array(N);
  const wetR = new Float32Array(N);
  const scenes = timing.scenes;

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
    [0, C.Am9], [3, C.G69],
    [at("people"), C.Em7], [at("people")+4, C.Fmaj9], [at("people")+5.5, C.Cmaj9],
    [at("reveal"), C.Cmaj9], [at("reveal")+3, C.Fmaj9],
    [at("peers"), C.Am9], [at("peers")+2, C.Fmaj9], [at("peers")+5, C.Cmaj9],
    [at("sources"), C.G69], [at("sources")+3, C.Em7],
    [at("video"), C.Am9], [at("video")+3, C.G69], [at("video")+5, C.Cmaj9],
    [at("photo"), C.Fmaj9], [at("photo")+3, C.Cmaj9], [at("photo")+6, C.G69],
    [at("model"), C.Em7], [at("model")+2, C.Am9],
    [at("size"), C.Fmaj9],
    [at("tools"), C.Am9], [at("tools")+3, C.Fmaj9],
    [at("privacy"), C.G69],
    [at("closing"), C.CmajBright],
  ];
  const ATT = .43, REL = .76;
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
  // Keep the percussive transients dry. Seed the noise so two passes
  // produce the same waveform, including the quiet stereo swells.
  let seed = 7742;
  function noise() {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 2147483648 - 1;
  }
  function voice(start: number, length: number, pan: number, sample: (t: number) => number) {
    const [l, r] = panGains(pan);
    const first = Math.round(start * SR);
    const end = Math.min(N, first + Math.round(length * SR));
    for (let i = Math.max(first, 0); i < end; i++) {
      const t = (i - first) / SR;
      const v = sample(t) * Math.min(1, t * 1500, (end - i) / (SR * .006));
      L[i] += v * l;
      R[i] += v * r;
    }
  }
  const tau = 2 * Math.PI;
  function tap(t: number, f: number, pan: number, amp: number) {
    voice(t, .079, pan, x => amp * Math.exp(-83*x) *
      (.58*Math.sin(tau*f*x) + .28*Math.sin(tau*f*1.65*x) + .34*noise()));
  }
  function rise(t: number, length: number) {
    for (const pan of [-.65,.65]) {
      let low = 0, high = 0;
      voice(t-length, length+.18, pan, x => {
        const u = Math.min(x/length, 1);
        const n = noise();
        low += (.02 + .21*u*u) * (n-low);
        high += .016 * (low-high);
        return .068 * u*u * Math.exp(-20*Math.max(0,x-length)) * (low-high);
      });
    }
  }

  // Offbeat bass answers the soft kick. Leave space above it for each query.
  for (let beat = 0; beat*.5 < at("closing"); beat++) {
    const t = beat*.5;
    const notes = changes.filter(([start]) => start<=t).at(-1)![1];
    const bass = notes[0] / (notes[0] > 100 ? 2 : 1);
    const sparse = t < at("people") || t >= at("privacy");
    const typing = scenes.some(s => s.query && t>=s.start && t<s.start+s.snap!);
    if (!sparse || beat%2===0) {
      voice(t, .36, 0, x => .125*Math.exp(-14*x)*Math.sin(tau*(52*x+2.5*(1-Math.exp(-44*x)))));
      voice(t+.035, .42, 0, x => {
        const p = tau*bass*x;
        return .096 * Math.min(1,x*50) * Math.exp(-6*x) *
          (Math.sin(p) + .39*Math.sin(2*p) + .15*Math.sin(3*p));
      });
    }
    if (!sparse && !typing) {
      if (beat%2) tap(t, 355, .12, .046);
      let prev = 0;
      voice(t+.25, .093, beat%2 ? -.28 : .28, x => {
        const next = noise(), hat = next-prev;
        prev = next;
        return .012*hat*Math.exp(-41*x);
      });
      const index = [1,3,2,4,1,2,3,2][beat%8];
      chime(t+(beat%4===3 ? .125 : .25), notes[index]*2, beat%2 ? -.43 : .43, .029, .18);
    }
  }
  for (const s of scenes) {
    if (s.start) rise(s.start, s.id==="reveal" || s.id==="closing" ? .83 : .4);
    if (s.query) {
      [...s.query].forEach((_, i) =>
        tap(s.start+s.typeAt!+i*s.interval!, 615+(i*83)%233, (i%5-2)*.1, .046));
      tap(s.start+s.typeAt!+s.query.length*s.interval!, 310, 0, .086);
      rise(s.start+s.snap!, .42);
      chime(s.start+s.snap!, 659.25, -.15, .062, .45);
      chime(s.start+s.snap!+.125, 987.77, .15, .042, .61);
    }
    if (s.reply != null) {
      // The Calendar result answers the two high notes of the Contacts match.
      chime(s.start+s.reply, 523.25, -.2, .072, .65);
      chime(s.start+s.reply+.125, 783.99, .2, .061, .86);
    }
    s.samples?.forEach((dt,i) => tap(s.start+dt, 400+160*i, (i-1)*.38, .07));
    s.cards?.forEach((dt,i) => {
      const pan = (i - (s.cards!.length - 1) / 2) * .36;
      tap(s.start+dt, 380, pan, .048);
      chime(s.start+dt, [392,493.88,659.25,783.99][i], pan, .048, .45);
    });
  }
  // The same three-note signature opens the wordmark and resolves the film.
  for (const id of ["reveal", "closing"]) {
    [392,523.25,659.25].forEach((f,i) => chime(at(id)+i*.125, f, (i-1)*.27, .055, id==="reveal" ? .76 : 1.6));
  }
  chime(.07, 523.25, -.3, .056, .75);
  chime(.32, 659.25, .3, .041, .75);
  chime(2.1, 493.88, 0, .046, .58);
  // The three remote hits answer the search from left to right.
  [523.25, 659.25, 783.99].forEach((f,i) => chime(at("peers")+3.5+i*.25, f, (i-1)*.56, .056, .64));
  // Land on the discovery command, then pan across the two warm timings.
  chime(at("peers")+4.5, 1046.5, 0, .042, .74);
  chime(at("size"), 523.25, -.35, .058, .95);
  chime(at("size")+.5, 659.25, .35, .058, .85);
  chime(at("size")+1, 783.99, 0, .053, .95);
  chime(at("privacy")+.25, 587.33, 0, .056, 1);
  chime(at("closing")+.85, 783.99, 0, .055, 1.9);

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
  const fadeIn = .04, fadeOut = 2.0, tail = 0.08;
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
