// The same vector artwork prints in the PDF, works offline, and animates
// from the film clock. Each strand is a slice through a twisting ribbon.
const count = 84;
const focus = 51;
const end = 425;
const fmt = n => n.toFixed(2);
function strand(index, phase) {
  const z = index / (count - 1);
  const twist = z * Math.PI * 1.38 + phase;
  const a = Math.sin(twist), b = Math.cos(twist);
  const y = 251 + 62 * a;
  const crest = 124 + 64 * b + 42 * z;
  const valley = 315 + 67 * b - 30 * z;
  // Use identical x controls for the scan point and the middle cubic.
  const start = 174 + 31 * a;
  const top = 327 + 38 * a;
  const drop = 480 - 31 * b;
  const points = [start, y, top, crest - 198 + 96 * z, drop, valley + 205 - 95 * z, 622, 221 + 50 * b];
  const d = 'M-20 ' + fmt(223 + 66 * b) +
    ' C48 ' + fmt(236 + 50 * b) + ' ' + fmt(start - (top - start) * .32) + ' ' + fmt(y + (y - points[3]) * .32) + ' ' + fmt(start) + ' ' + fmt(y) +
    ' C' + points.slice(2).map(fmt).join(' ') +
    ' C' + fmt(622 + (622-drop)*.39) + ' ' + fmt(points[7] + (points[7]-points[5])*.39) +
    ' 740 ' + fmt(128 + 92 * a) + ' 840 ' + fmt(202 + 40 * b);
  return { d, points };
}

function onTrace(points, x) {
  function at(t, k) {
    const s = 1 - t;
    return s ** 3 * points[k] + 3 * s * s * t * points[k+2] +
      3 * s * t * t * points[k+4] + t ** 3 * points[k+6];
  }
  let lo = 0, hi = 1;
  for (let i = 0; i < 16; i++) {
    const mid = (lo + hi) / 2;
    if (at(mid, 0) < x) lo = mid;
    else hi = mid;
  }
  return fmt(at(lo, 1));
}

export function signal(id = 'signal') {
  const rows = Array.from({ length: count }, (_, i) => {
    const opacity = .38 + .51 * Math.pow(Math.cos(i / 13), 2);
    return `<path d="${strand(i, 0).d}" opacity="${fmt(opacity)}" stroke-width="${i === focus ? 2.8 : 1.05}"/>`;
  });
  const ticks = Array.from({length: 81}, (_, i) => `M${i*8+66} 427v${i%10 ? 5 : 12}`).join('');
  return `<svg class="signal" viewBox="0 0 760 480" aria-hidden="true">
    <defs>
      <linearGradient id="${id}-ramp" gradientUnits="userSpaceOnUse" x1="0" x2="760" y1="0" y2="0">
        <stop stop-color="currentColor" stop-opacity="0"/>
        <stop offset=".22" stop-color="currentColor" stop-opacity=".63"/>
        <stop offset=".48" stop-color="currentColor"/>
        <stop offset=".56" stop-color="var(--hot)"/>
        <stop offset=".76" stop-color="currentColor"/>
        <stop offset="1" stop-color="currentColor" stop-opacity=".24"/>
      </linearGradient>
      <radialGradient id="${id}-shine">
        <stop stop-color="currentColor" stop-opacity=".32"/><stop offset="1" stop-color="currentColor" stop-opacity="0"/>
      </radialGradient>
      <pattern id="${id}-grid" width="19" height="19" patternUnits="userSpaceOnUse"><circle cx="1" cy="1" r=".95" fill="currentColor" opacity=".23"/></pattern>
    </defs>
    <rect x="66" y="46" width="640" height="364" fill="url(#${id}-grid)"/>
    <path d="M60 45h12m-6 -6v12M700 45h12m-6 -6v12M60 408h12m-6 -6v12M700 408h12m-6 -6v12" stroke="currentColor" opacity=".7"/>
    <path d="${ticks}" opacity=".46" stroke="currentColor"/>
    <g class="strands" fill="none" stroke="url(#${id}-ramp)">${rows.join('\n')}</g>
    <g class="scan" transform="translate(${end} 0)">
      <path stroke="currentColor" opacity=".8" d="M0 52V418"/>
      <path fill="currentColor" d="M-5 418h10l-5 8z"/>
      <g class="point" transform="translate(0 ${onTrace(strand(focus, 0).points, end)})">
        <circle r="104" fill="url(#${id}-shine)"/>
        <circle r="15" fill="var(--base)" stroke="currentColor"/>
        <circle r="7" fill="currentColor"/>
      </g>
      <rect x="-41" y="15" width="82" height="31" rx="4" fill="currentColor"/>
      <path d="M-4 46h8l-4 5z" fill="currentColor"/>
      <text y="37" text-anchor="middle" fill="var(--on-accent)" style="font: bold 19px var(--mono)">00:12</text>
    </g>
  </svg>`;
}

export function scan(svg, progress, phase) {
  const x = 212 + (end - 212) * progress;
  const marker = svg.querySelector('.scan');
  marker.setAttribute('transform', `translate(${x} 0)`);
  svg.querySelectorAll('.strands path').forEach((line, i) => {
    const {d, points} = strand(i, phase);
    line.setAttribute('d', d);
    if (i === focus) marker.querySelector('.point').setAttribute('transform', `translate(0 ${onTrace(points, x)})`);
  });
  marker.querySelector('text').textContent = '00:' + String(Math.floor(12 * progress)).padStart(2, '0');
}
