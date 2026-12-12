// Embed the film's assets so the guide and its print pages work offline.
import fs from 'node:fs';

const asset = (name) => fs.readFileSync(new URL('../../marketing/assets/' + name, import.meta.url), 'utf8');
export const nativeCss = asset('native.css');
export const mark = 'data:image/svg+xml;base64,' + Buffer.from(asset('everyindex.svg')).toString('base64');
export const lights = '<span class="lights" aria-hidden="true"><i></i><i></i><i></i></span>';
