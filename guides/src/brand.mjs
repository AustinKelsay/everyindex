// Shared visual identity for EveryIndex guides (Obsidian / Sage / Slate — zero neon lime).
import fs from 'node:fs';

export const themeCss = fs.readFileSync(new URL('./theme.css', import.meta.url), 'utf8');

export const MARK_SVG_RAW = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <rect width="64" height="64" rx="14" fill="#172820" stroke="#7ec296" stroke-width="2.5"/>
  <g fill="#7ec296">
    <path d="M14 15h38l-5.5 9H8.5zm0 13h30l-5.5 9H8.5zm0 13h21l-5.5 9H8.5z"/>
    <circle cx="46" cy="45.5" r="5.5"/>
  </g>
</svg>`;

export const mark = 'data:image/svg+xml;base64,' + Buffer.from(MARK_SVG_RAW).toString('base64');
