// A stacked line drawing shared by the offline guide and the film.
// A point follows the highlighted trace until the ledger slide appears.
const focus = 24;
const end = 234;
function trace(row, x) {
  const v = (x - row * 1.15) / 380;
  const peak = (center, width) => Math.exp(-(((v - center) / width) ** 2));
  return 94 + row * 3.38
    - (66 + 25 * Math.cos(row / 6)) * peak(.57 + .04 * Math.sin(row / 5), .126)
    - (25 + 16 * Math.sin(row / 6)) * peak(.325, .085)
    - 16 * peak(.79, .056) + 3 * Math.sin(v * 28 + row * .22);
}

export function signal() {
  const rows = Array.from({ length: 38 }, (_, row) => {
    const points = Array.from({ length: 96 }, (_, i) => {
      const x = 4 * i + row * 1.15;
      return x.toFixed(1) + ',' + trace(row, x).toFixed(1);
    });
    const opacity = 1 - .026 * Math.abs(row - focus);
    return `<polyline opacity="${opacity.toFixed(2)}" stroke-width="${row === focus ? 1.6 : .82}" points="${points.join(' ')}"/>`;
  });
  return `<svg class="signal" viewBox="-2 0 428 252" aria-hidden="true">
    <g fill="none" stroke="currentColor">${rows.join('')}</g>
    <g class="scan" transform="translate(${end} 0)">
      <path stroke="currentColor" opacity=".8" d="M0 16V230"/>
      <circle cy="${trace(focus, end)}" r="5" stroke="var(--base)" stroke-width="2" fill="var(--ink)"/>
      <text x="9" y="26" fill="currentColor" style="font: 12px var(--mono); paint-order: stroke; stroke: var(--base); stroke-width: 4px">00:12</text>
    </g>
  </svg>`;
}

export function scan(svg, progress) {
  const x = 32 + (end - 32) * progress;
  const marker = svg.querySelector('.scan');
  marker.setAttribute('transform', `translate(${x} 0)`);
  marker.querySelector('circle').setAttribute('cy', trace(focus, x));
  marker.querySelector('text').textContent = '00:' + String(Math.floor(12 * progress)).padStart(2, '0');
}
