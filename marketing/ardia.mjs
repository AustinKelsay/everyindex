// Both renderers run in a new, disposable Ardia profile on macOS.
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

export const executable = process.env.CHROME_BIN || '/Applications/Ardia.app/Contents/MacOS/Ardia';

export function renderProfile() {
  const dir = mkdtempSync(join(tmpdir(), 'everyindex-ardia-'));
  writeFileSync(join(dir, 'onboarding.json'), JSON.stringify({
    version: 1, completedAt: Math.floor(Date.now() / 1000) * 1000,
  }) + '\n');
  return { dir, env: { ...process.env, ARDIA_DATA_DIR: dir, ARDIA_BACKGROUND: '1' } };
}
