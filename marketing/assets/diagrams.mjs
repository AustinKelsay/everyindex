// Isometric line illustrations. Each plate has its own depth and motion.
function sheet(i) {
  return `<g data-plane="${i}">
    <path d="M73 173 228 92 406 181 406 193 250 277 73 186Z" fill="var(--base)" stroke="currentColor"/>
    <path d="M73 173 228 92 406 181 250 264Z" fill="var(--surface)" stroke="currentColor"/>
    <path d="M250 264v13M73 180l177 90 156-83" opacity=".5"/>
    <g transform="matrix(1 .51 -1 .525 228 102)">
      <rect width="158" height="136" fill="var(--tint)" stroke="none"/>
      <path d="M14 17h130v32H14Z" fill="currentColor"/>
      <path d="M14 68h118M14 82h94M14 96h111M14 110h64" stroke-width="3"/>
    </g>
  </g>`;
}

function lens() {
  const rings = Array.from({ length: 15 }, (_, i) =>
    `<ellipse cx="${190+i*2.7}" cy="${175+i*1.65}" rx="103" ry="120" fill="var(--base)" opacity="${.32+i*.045}"/>`).join('');
  return `<path d="M296 268l76 76q12 10 30-7t7-31l-74-73" fill="var(--tint)" stroke-width="2"/>
    <path d="M326 250l77 74M320 256l77 75M314 262l76 75M308 268l76 74" opacity=".7"/>
    ${rings}
    <ellipse cx="228" cy="198" rx="93" ry="110" fill="var(--tint)" stroke-width="2"/>
    <g transform="translate(228 198)">
      <path d="M-54 -30v-26h22M54 -30v-26H32M-54 30v26h22M54 30v26H32" stroke-width="3"/>
      <path d="M-33 -29h59M-33 -14h66M-33 1h50M-33 16h62M-33 31h38" opacity=".7" stroke-width="4"/>
      <g class="read"><path d="M-72 0H72" stroke-width="3"/><circle cx="-72" r="5" fill="currentColor"/></g>
    </g>`;
}

function lock() {
  const arch = Array.from({ length: 12 }, (_, i) =>
    `<path d="M${152+i*3} 185v-69a64 64 0 0 1 128 0v69" stroke-width="1.5" opacity="${.3+i*.055}"/>`).join('');
  const hatch = Array.from({length: 20}, (_, i) =>
    `<path d="M${99+i*3} ${166+i*1.5}v132" opacity=".66"/>`).join('');
  return `<g class="shackle">${arch}</g>
    <path d="M99 166l216 -37 60 30v132l-216 37-60-30Z" fill="var(--base)" stroke-width="2"/>
    ${hatch}<path d="M99 166l60 30 216-37-60-30Z" fill="var(--tint)"/>
    <g transform="matrix(1 -.17 0 1 159 196)">
      <rect width="216" height="132" fill="var(--surface)" stroke-width="2"/>
      <g transform="translate(108 66)">
        ${Array.from({length: 36}, (_, i) => `<path transform="rotate(${i*10})" d="M0 -50v${i%3 ? 4 : 9}"/>`).join('')}
        <circle r="33" fill="currentColor"/>
        <path d="M-16 0l11 11 21-23" stroke="var(--base)" stroke-width="6" stroke-linecap="round" stroke-linejoin="round"/>
      </g>
    </g>`;
}

export function drawing(part) {
  const art = part === 1 ? [1,0,-1].map(sheet).join('') : part === 2 ? lens() : lock();
  return `<svg class="drawing" viewBox="0 0 480 400" fill="none" stroke="currentColor" stroke-linejoin="round" aria-hidden="true">
    <path d="M24 200h432M240 15v370M26 86l428 228M26 314 454 86" opacity=".24" stroke-dasharray="3 6"/>
    <path d="M23 40h14m-7 -7v14M443 40h14m-7 -7v14M23 360h14m-7 -7v14M443 360h14m-7 -7v14" opacity=".6"/>
    ${art}
  </svg>`;
}

export function animateDrawing(host, time) {
  const t = Math.max(0, time);
  const ease = 1 - Math.pow(1 - Math.min(1, t / .95), 4);
  const svg = host.querySelector('svg');
  svg.style.transform = `translateY(${5 * Math.sin(t * 2)}px)`;
  for (const plane of svg.querySelectorAll('[data-plane]')) {
    plane.setAttribute('transform', `translate(0 ${20 + plane.dataset.plane * (12 + 65 * ease)})`);
  }
  svg.querySelector('.read')?.setAttribute('transform', `translate(0 ${-51 * Math.cos(t * 3)})`);
  svg.querySelector('.shackle')?.setAttribute('transform', `translate(0 ${-32 * (1 - ease)})`);
}
