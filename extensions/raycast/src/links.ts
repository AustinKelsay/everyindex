import { createHash } from "node:crypto";
import type { Match, PeekResult } from "./results.ts";

export interface DeepLink {
  title: string;
  url: string;
  copyUrl?: string;
}

const MAX_MESSAGE_ID_LEN = 512;
const SHA256_SUFFIX = /\/([0-9a-f]{64})$/;

function extractBrowserUrl(locator: string, detail: PeekResult): string | undefined {
  const expectedHash = SHA256_SUFFIX.exec(locator)?.[1];
  for (const excerpt of detail.excerpts) {
    if (excerpt.kind !== "text") continue;
    const lines = excerpt.text.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      // Never open a URL that sits on the final line of a truncated excerpt.
      if (excerpt.truncated && i === lines.length - 1) continue;
      const match = /^URL:\s+(\S+)\s*$/.exec(lines[i]);
      if (!match) continue;
      const raw = match[1];
      if (expectedHash && createHash("sha256").update(raw).digest("hex") !== expectedHash) {
        continue;
      }
      try {
        const parsed = new URL(raw);
        if ((parsed.protocol !== "https:" && parsed.protocol !== "http:") || !parsed.hostname) {
          continue;
        }
        parsed.username = "";
        parsed.password = "";
        return parsed.toString();
      } catch {
        continue;
      }
    }
  }
}

function extractMailMessageId(detail: PeekResult): string | undefined {
  for (const excerpt of detail.excerpts) {
    if (excerpt.kind !== "text") continue;
    const lines = excerpt.text.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      // Only trust Message-ID from the leading email header block before the body separator.
      if (lines[i].trim() === "") break;
      if (excerpt.truncated && i === lines.length - 1) continue;
      const match = /^Message-ID:\s*(.+?)\s*$/i.exec(lines[i]);
      if (!match) continue;
      const raw = match[1].trim();
      const bracketed = /<([^<>\s\x00-\x1f\x7f]+)>/.exec(raw)?.[1];
      const core = bracketed ?? (/^[^<>\s\x00-\x1f\x7f]+$/.test(raw) ? raw : undefined);
      if (!core || core.length > MAX_MESSAGE_ID_LEN || !core.includes("@")) continue;
      return `<${core}>`;
    }
  }
}

export function deepLink(match: Match, detail?: PeekResult): DeepLink | undefined {
  if (match.peer || match.locator.startsWith("peer://")) return undefined;

  if (match.locator.startsWith("browser://")) {
    if (!detail) return undefined;
    const url = extractBrowserUrl(match.locator, detail);
    return url ? { title: "Open URL in Browser", url, copyUrl: url } : undefined;
  }

  if (match.locator.startsWith("mail://")) {
    if (!detail) return undefined;
    const id = extractMailMessageId(detail);
    return id ? { title: "Open in Mail", url: `message://${encodeURIComponent(id)}` } : undefined;
  }

  if (match.locator.startsWith("calendar://")) {
    return { title: "Open in Calendar", url: "ical://" };
  }
  if (match.locator.startsWith("reminders://")) {
    return { title: "Open in Reminders", url: "x-apple-reminderkit://" };
  }
  if (match.locator.startsWith("notes://")) {
    return { title: "Open in Notes", url: "notes://" };
  }
  if (match.locator.startsWith("messages://")) {
    return { title: "Open in Messages", url: "imessage://" };
  }
  if (match.locator.startsWith("photos://")) {
    return { title: "Open in Photos", url: "photos://" };
  }
  return undefined;
}
