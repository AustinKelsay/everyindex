import { execFile } from "node:child_process";
import { realpath } from "node:fs/promises";
import { normalize } from "node:path";
import { promisify } from "node:util";
import type { Match } from "./results.ts";

const stat = promisify(execFile);

export function localPath({ locator, peer, segment_id, start_ms, end_ms }: Match) {
  if (peer || !locator.startsWith("/") || locator.includes("\0")) return;
  let path = locator;
  if (segment_id != null && start_ms !== undefined && end_ms !== undefined) {
    const suffix = `#${start_ms}-${end_ms}`;
    if (path.endsWith(suffix)) path = path.slice(0, -suffix.length);
  }
  if (normalize(path) !== path || /^\/(Volumes|Network|net)\//i.test(path)) return;
  if (/\/Library\/(Mobile Documents|CloudStorage)\//i.test(path) || /\.icloud$/i.test(path)) return;
  return path;
}

// Node's Stats omits macOS st_flags. Like the iCloud Connector, check
// SF_DATALESS via lstat metadata without reading even one byte of the Item.
export function isResident(output: string) {
  const flags = /^Regular File:(\d+)$/.exec(output.trim())?.[1];
  return flags !== undefined && (Number(flags) & 0x40000000) === 0;
}

export async function verifiedPath(match: Match, signal?: AbortSignal) {
  const path = localPath(match);
  if (!path || process.platform !== "darwin") return;
  try {
    if ((await realpath(path)) !== path) return;
    const { stdout } = await stat("/usr/bin/stat", ["-f", "%HT:%Uf", path], { shell: false, signal });
    if (isResident(stdout)) return path;
  } catch {
    // Missing, inaccessible or unverifiable Items keep Peek and Copy Locator.
  }
}
