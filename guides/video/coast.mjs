// The striped tower in the visual search example, reimagined at dusk and dawn.
// Both title shots use identical coastline coordinates. The beam turns in depth,
// so its projected length and brightness change together as it faces the viewer.
export function coast(day) {
  const water = day ? '#478d91' : '#104657';
  const rock = day ? '#203f44' : '#071827';
  const lit = day ? '#fff6db' : '#cce3de';
  let seed = 123;
  const rand = () => (seed = seed * 16807 % 2147483647) / 2147483647;
  const glints = Array.from({length: 260}, () => {
    const y = rand() ** 2;
    const x = 1480 + (rand() - .5) * (90 + y * 470);
    return '<path d="M' + Math.round(x) + ' ' + Math.round(803+y*281) + 'h' + Math.round(4 + rand()*78*y) + '" opacity="' + (.08+rand()*.45).toFixed(2) + '"/>';
  }).join('');
  return `<svg class="coast" viewBox="0 0 1920 1080" aria-hidden="true">
    <defs>
      <linearGradient id="sea" x2="0" y2="1">
        <stop stop-color="${water}"/><stop offset="1" stop-color="${day?'#174455':'#030e1a'}"/>
      </linearGradient>
      <radialGradient id="haze">
        <stop stop-color="${day?'#fff0b2':'#5ff4cb'}" stop-opacity=".62"/>
        <stop offset="1" stop-color="${day?'#ffe3a6':'#30b8bf'}" stop-opacity="0"/>
      </radialGradient>
      <linearGradient id="ray">
        <stop stop-color="#fff8c7" stop-opacity=".92"/><stop offset="1" stop-color="#ffe591" stop-opacity="0"/>
      </linearGradient>
      <radialGradient id="lamp">
        <stop stop-color="white"/><stop offset=".13" stop-color="#ffdf91" stop-opacity=".95"/>
        <stop offset=".4" stop-color="#ffca68" stop-opacity=".26"/><stop offset="1" stop-color="#ffd98c" stop-opacity="0"/>
      </radialGradient>
      <pattern id="ripples" width="530" height="52" patternUnits="userSpaceOnUse">
        <path d="M3 4h104m26 0h10m128 10h159M65 28h24m16 0h88m162 4h44m92 4h23M202 47h77" stroke="#9ddfd8" stroke-linecap="round" stroke-width="2"/>
      </pattern>
    </defs>
    <ellipse cx="1530" cy="632" rx="819" ry="777" fill="url(#haze)"/>
    <circle cx="1263" cy="515" r="${day?107:68}" fill="${day?'#fff9dc':'#ffefc4'}"/>
    <path d="M825 753l172-57 99-21 92-56 48 8 91-50 74 35 86 36 74-30 63 8 130-100 78 21 98-37v301H825Z" fill="${water}" opacity=".45"/>
    <path d="M0 655l157 20 145 56 178-7 238 62 165-11 94-41 83 5 108-58 134 45 138 33 166-65 83-4 144-61 87-12v210H0Z" fill="${water}" opacity=".8"/>
    <path d="M0 790H1920V1080H0Z" fill="url(#sea)"/>
    <path id="tide" d="M-110 791H1920V1080H-110Z" fill="url(#ripples)" opacity=".21"/>
    <g id="reflection" stroke="#ffedb7" stroke-width="3" stroke-linecap="round">${glints}</g>
    <g transform="translate(1490 332)">
      <path d="M-38 52H38L76 388H-76Z" fill="${lit}"/>
      <path d="M-44 112H44L52 184H-52ZM-60 250H60L69 326H-69Z" fill="#e05f47"/>
      <path d="M10 52H38L76 388H0Z" fill="#052130" opacity=".27"/>
      <path d="M-38 52H-20L-52 388H-76Z" fill="#fff9d1" opacity=".36"/>
      <path d="M-38 -25H38V42H-38Z" fill="#ffe39b" stroke="${rock}" stroke-width="7"/>
      <path d="M-52 -27L0 -70 52 -27Z" fill="#de654e"/>
      <path d="M0 -66v-33M-48 -26h96M-14 -24v64M14 -24v64" stroke="${rock}" stroke-width="5"/>
      <path d="M-64 33H64L41 59H-41Z M-10 77h15v26h-15ZM-10 204h15v26h-15ZM-12 346q12-16 24 0v42h-24Z" fill="${rock}"/>
      <path d="M-62 34V8H62V34M-43 8V34M-20 8V34M0 8V34M20 8V34M43 8V34" fill="none" stroke="${rock}" stroke-width="4"/>
      <path id="beam" d="M0 -17L690 -150V130L0 13Z" fill="url(#ray)"/>
      <circle id="flare" r="145" fill="url(#lamp)"/>
    </g>
    <path d="M1001 810l50-20 56-9 51-37 43 3 67-37 84-11 31-22 110 8 52-8 83 34 83-2 55 34 88 18 66 42v14H990Z" fill="${rock}"/>
    <path d="M1060 789l110-41 38 3 119-43-81 58-52-3-40 26ZM1331 713l55-33 94 8-67 10-38 34Z" fill="${water}"/>
    <path d="M0 768l131 24 87-2 95 38 86-3 59 27 104 9 67 34 92 8 90 49H0Z" fill="${rock}"/>
    <path d="M0 892l125 11 134 47 236 7 172 59 130 16 104 48H0Z" fill="${day?'#152f39':'#030b13'}"/>
    <g transform="translate(1700 430)" fill="none" stroke="${rock}" stroke-width="5" stroke-linecap="round">
      <path d="M0 0q18-4 30 11 11-20 32-23M82 44q13 0 19 10 6-13 19-13M-41 73q12-3 22 6 4-13 19-16"/>
    </g>
  </svg>`;
}

export function bookend(bgUri, mark, day) {
  return {
    bgUri, day,
    extraCss: `
      .coast { position:absolute; inset:0; width:100%; height:100%; }
      .sc.cover { position:relative; justify-content:center; align-items:flex-start; padding:0 0 65px 72px; gap:34px; }
      .lockup { display:flex; align-items:center; gap:19px; font-size:41px; font-weight:650; letter-spacing:-.03em; }
      .headline { font-size:116px; line-height:1.01; letter-spacing:-.048em; font-weight:700; }
      .headline em { font:italic 1.04em/1.06 Georgia,serif; letter-spacing:-.055em; color:${day?'#196259':'#a1ebce'}; }
      .deck { font:500 36px/1.4 var(--body-sans); color:var(--soft); }
      .cmd { font:600 32px/1.2 var(--mono); background:#102c2a; color:white; padding:19px 27px; border-radius:15px; }
      .cmd span { color:#9ed8b0; }
    `,
    body: `${coast(day)}
      <div class="sc cover">
        <div class="lockup" id="mark">${mark} Everyindex</div>
        <div class="headline" id="title">${day?'Find it again.<br><em>Right here.</em>':'Where did I save<br><em>that lighthouse?</em>'}</div>
        <div class="deck" id="deck">${day?'Local search for macOS and Linux.':'Search your files by what you remember.'}</div>
        ${day?'<div class="cmd" id="cmd"><span>$</span> eidx setup<span id="cursor">_</span></div>':''}
      </div>`,
    script: `
      const day = ${day};
      const angle = (t * 1.08 - .18) * Math.PI;
      const power = Math.sin(angle) ** 8;
      const byId = id => document.getElementById(id);
      byId('beam').setAttribute('transform','scale('+Math.cos(angle)+' 1)');
      byId('beam').style.opacity = day ? 0 : .65;
      byId('flare').style.opacity = day ? .14 : .67 + .33 * power;
      byId('flare').setAttribute('transform','scale('+(.81+.7*power)+')');
      byId('tide').setAttribute('transform','translate('+(98*t)+' 0)');
      byId('reflection').setAttribute('transform','translate('+(8*Math.sin(t*11))+' 0)');
      byId('reflection').style.opacity = .42+.21*Math.sin(t*15)+power*.34;
      show('mark',.72+.28*easeOutCubic(subT(t,0,.28)),10);
      show('title',.5+.5*easeOutQuart(subT(t,.01,.29)),32);
      show('deck',easeOutCubic(subT(t,.15,.44)),15);
      if (day) {
        show('cmd',easeOutCubic(subT(t,.24,.51)),12);
        byId('cursor').style.opacity = .55+.45*Math.cos(t*34);
      }
    `,
  };
}
