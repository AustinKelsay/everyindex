import { createHash } from "node:crypto";
import type { Match, PeekResult } from "./results.ts";

export interface DeepLink {
  title: string;
  url: string;
  copyUrl?: string;
}

const SHA256_SUFFIX = /\/([0-9a-f]{64})$/;

function extractBrowserUrl(locator: string, detail: PeekResult): string | undefined {
  // Require the Browser connector's SHA-256 locator suffix so title/folder newlines cannot spoof a URL.
  const expectedHash = SHA256_SUFFIX.exec(locator)?.[1];
  if (!expectedHash) return undefined;

  for (const excerpt of detail.excerpts) {
    if (excerpt.kind !== "text" || excerpt.truncated) continue;
    const lines = excerpt.text.split(/\r?\n/);
    for (const line of lines) {
      const match = /^URL:\s+(\S+)\s*$/.exec(line);
      if (!match) continue;
      const raw = match[1];
      if (createHash("sha256").update(raw).digest("hex") !== expectedHash) {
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

export function deepLink(match: Match, detail?: PeekResult): DeepLink | undefined {
  if (match.peer || match.locator.startsWith("peer://")) return undefined;

  if (match.locator.startsWith("browser://")) {
    if (!detail) return undefined;
    const url = extractBrowserUrl(match.locator, detail);
    return url ? { title: "Open URL in Browser", url, copyUrl: url } : undefined;
  }

  // Mail rendered excerpts cannot prove outer Message-ID header provenance (decoded RFC 2047
  // Subject/Date fields may contain newlines), so keep mail:// on Inspect + Copy Locator.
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
