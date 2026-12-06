// Organize Everything's own guide artwork: an eye-lens mark and a
// twilight-to-dawn mountain horizon, drawn as deterministic inline SVG.

function rng(seed) {
  let s = seed >>> 0;
  return () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 4294967296;
  };
}

function ridge(rand, w, base, amp, steps, jag) {
  const pts = [];
  let y = base;
  for (let i = 0; i <= steps; i++) {
    const x = (i / steps) * w;
    const wave = Math.sin(i * 0.55 + rand() * 0.4) * amp * 0.55 + Math.sin(i * 0.19) * amp * 0.45;
    y = base - Math.abs(wave) - rand() * jag;
    pts.push(`${x.toFixed(1)},${y.toFixed(1)}`);
  }
  return pts;
}

const PALETTES = {
  twilight: {
    sky: ['#05090b', '#0a1417', '#11221f', '#1f322b', '#5b6648'],
    glow: 'rgba(214,190,128,0.34)',
    glowCore: 'rgba(239,214,150,0.55)',
    ridges: ['#1b2b27', '#13201d', '#0d1615', '#090f0f'],
    stars: true,
    haze: 'rgba(175,197,142,0.10)',
  },
  dawn: {
    sky: ['#cfdcd4', '#e2e8dc', '#efeedf', '#f6e6c4', '#f3cf98'],
    glow: 'rgba(250,214,150,0.55)',
    glowCore: 'rgba(255,240,205,0.9)',
    ridges: ['#b4c4a8', '#94a98a', '#71886b', '#52664f'],
    stars: false,
    haze: 'rgba(255,255,255,0.30)',
  },
};

// Returns an SVG string sized w x h (viewBox), suitable for inline or data-URI use.
export function skySvg(mode = 'twilight', w = 1600, h = 900, seed = 7) {
  const p = PALETTES[mode];
  const rand = rng(seed);
  const horizon = h * 0.7;
  const stops = p.sky.map((c, i) => `<stop offset="${(i / (p.sky.length - 1)) * 100}%" stop-color="${c}"/>`).join('');
  let stars = '';
  if (p.stars) {
    for (let i = 0; i < 140; i++) {
      const x = rand() * w;
      const y = Math.pow(rand(), 1.6) * horizon * 0.82;
      const r = rand() < 0.08 ? 1.5 : 0.5 + rand() * 0.7;
      const o = 0.25 + rand() * 0.6;
      stars += `<circle cx="${x.toFixed(1)}" cy="${y.toFixed(1)}" r="${r.toFixed(2)}" fill="#f3f5f0" opacity="${o.toFixed(2)}"/>`;
    }
  }
  const layers = p.ridges.map((c, i) => {
    const base = horizon + i * h * 0.075;
    const amp = h * (0.16 - i * 0.025);
    const pts = ridge(rand, w, base, amp, 22 + i * 6, h * 0.02);
    return `<polygon points="0,${h} ${pts.join(' ')} ${w},${h}" fill="${c}"/>`;
  }).join('');
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" preserveAspectRatio="xMidYMid slice">
  <defs>
    <linearGradient id="sky-${mode}" x1="0" y1="0" x2="0" y2="1">${stops}</linearGradient>
    <radialGradient id="glow-${mode}" cx="0.62" cy="${(horizon / h).toFixed(3)}" r="0.55">
      <stop offset="0%" stop-color="${p.glowCore}"/>
      <stop offset="22%" stop-color="${p.glow}"/>
      <stop offset="100%" stop-color="rgba(0,0,0,0)"/>
    </radialGradient>
    <linearGradient id="haze-${mode}" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0%" stop-color="rgba(0,0,0,0)"/>
      <stop offset="100%" stop-color="${p.haze}"/>
    </linearGradient>
  </defs>
  <rect width="${w}" height="${h}" fill="url(#sky-${mode})"/>
  <rect width="${w}" height="${h}" fill="url(#glow-${mode})"/>
  ${stars}
  <rect y="${(horizon - h * 0.2).toFixed(1)}" width="${w}" height="${(h * 0.2).toFixed(1)}" fill="url(#haze-${mode})"/>
  ${layers}
</svg>`;
}

export function skyDataUri(mode, w, h, seed) {
  return `data:image/svg+xml;base64,${Buffer.from(skySvg(mode, w, h, seed)).toString('base64')}`;
}

// Eye-lens mark: an almond lid, a ringed iris, and a sage pupil with a glint.
export function emblemSvg({ size = 64, tone = 'night' } = {}) {
  const night = tone === 'night';
  const tile = night ? '#161d1c' : '#f6f7f1';
  const edge = night ? 'rgba(175,197,142,0.55)' : 'rgba(70,100,55,0.45)';
  const lid = night ? '#afc58e' : '#466437';
  const iris = night ? '#f3f5f0' : '#20251f';
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 64 64" role="img" aria-label="Organize Everything">
  <rect x="1.5" y="1.5" width="61" height="61" rx="16" fill="${tile}" stroke="${edge}" stroke-width="1.5"/>
  <path d="M10 32 C18 19.5 25 15.5 32 15.5 C39 15.5 46 19.5 54 32 C46 44.5 39 48.5 32 48.5 C25 48.5 18 44.5 10 32 Z" fill="none" stroke="${lid}" stroke-width="2.6" stroke-linejoin="round"/>
  <circle cx="32" cy="32" r="9.5" fill="none" stroke="${iris}" stroke-width="2"/>
  <circle cx="32" cy="32" r="4.6" fill="${lid}"/>
  <path d="M27.2 27.6 A6.4 6.4 0 0 1 31 25.7" fill="none" stroke="${iris}" stroke-width="1.6" stroke-linecap="round" opacity="0.85"/>
  <path d="M6 32 H9.5 M54.5 32 H58" stroke="${lid}" stroke-width="2" stroke-linecap="round" opacity="0.55"/>
</svg>`;
}

export function emblemDataUri(opts) {
  return `data:image/svg+xml;base64,${Buffer.from(emblemSvg(opts)).toString('base64')}`;
}
