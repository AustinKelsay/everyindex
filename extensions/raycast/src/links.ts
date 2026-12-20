import { createHash } from "node:crypto";
import type { Match, PeekResult } from "./results.ts";

export interface DeepLink {
  title: string;
  url: string;
  copyUrl?: string;
}

const SHA256_SUFFIX = /\/([0-9a-f]{64})$/;
const MAX_MESSAGE_ID_BYTES = 512;
const CONTROL_CHAR = /[\u0000-\u001F\u007F-\u009F]/;
const DOT_ATOM_TEXT = /^[A-Za-z0-9!#$%&'*+\-/=?^_`{|}~]+(?:\.[A-Za-z0-9!#$%&'*+\-/=?^_`{|}~]+)*$/;
const NO_FOLD_LITERAL = /^\[[\x21-\x5A\x5E-\x7E]*\]$/;

function isMailMessageLocator(locator: string): boolean {
  if (!locator.startsWith("mail://")) return false;
  const rest = locator.slice("mail://".length);
  const slash = rest.indexOf("/");
  if (slash <= 0) return false;
  const root = rest.slice(0, slash);
  if (root === "." || root === ".." || root.includes("\\") || CONTROL_CHAR.test(root)) {
    return false;
  }
  const suffix = rest.slice(slash + 1);
  if (!suffix.startsWith("msg/")) return false;
  const rel = suffix.slice("msg/".length);
  if (!rel || rel.includes("\\") || CONTROL_CHAR.test(rel)) return false;
  const segments = rel.split("/");
  if (segments.some((seg) => !seg || seg === "." || seg === "..")) return false;
  const last = segments[segments.length - 1];
  const dot = last.lastIndexOf(".");
  if (dot <= 0) return false;
  const ext = last.slice(dot + 1).toLowerCase();
  return ext === "eml" || ext === "emlx";
}

function isLiveAppleNotesLocator(locator: string): boolean {
  if (!locator.startsWith("notes://")) return false;
  if (locator.includes("?") || locator.includes("#") || locator.includes("\\") || CONTROL_CHAR.test(locator)) {
    return false;
  }
  const rest = locator.slice("notes://".length);
  const segments = rest.split("/");
  if (segments.length !== 3) return false;
  if (segments.some((seg) => !seg || seg === "." || seg === "..")) return false;
  return segments[1] === "note" || segments[1] === "attachment";
}

function isLiveAppleMessagesLocator(locator: string): boolean {
  if (!locator.startsWith("messages://")) return false;
  if (locator.includes("?") || locator.includes("#") || locator.includes("\\") || CONTROL_CHAR.test(locator)) {
    return false;
  }
  const rest = locator.slice("messages://".length);
  const segments = rest.split("/");
  if (segments.length < 3) return false;
  if (segments.some((seg) => !seg || seg === "." || seg === "..")) return false;
  return segments[1] === "chat" || segments[1] === "attachment";
}

function isCanonicalMessageId(raw: string): boolean {
  if (raw.length < 5 || raw.length > MAX_MESSAGE_ID_BYTES) return false;
  if (!raw.startsWith("<") || !raw.endsWith(">")) return false;
  const inner = raw.slice(1, -1);
  const at = inner.indexOf("@");
  if (at <= 0) return false;
  const idLeft = inner.slice(0, at);
  const idRight = inner.slice(at + 1);
  if (!DOT_ATOM_TEXT.test(idLeft)) return false;
  return idRight.startsWith("[") ? NO_FOLD_LITERAL.test(idRight) : DOT_ATOM_TEXT.test(idRight);
}

function encodeRfc3986Component(value: string): string {
  return encodeURIComponent(value).replace(
    /[!'()*]/g,
    (ch) => `%${ch.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

function mailDeepLinkUrl(messageId: unknown): string | undefined {
  if (typeof messageId !== "string" || !isCanonicalMessageId(messageId)) return undefined;
  return `message://${encodeRfc3986Component(messageId)}`;
}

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

  // Only trust structured RFC 5322 outer-header Message-ID provenance from active Mail Peeks,
  // never rendered text excerpts.
  if (isMailMessageLocator(match.locator)) {
    if (!detail || detail.status !== "active" || detail.locator !== match.locator) return undefined;
    const url = mailDeepLinkUrl(detail.message_id);
    return url ? { title: "Open in Mail", url, copyUrl: url } : undefined;
  }

  if (match.locator.startsWith("calendar://")) {
    return { title: "Open in Calendar", url: "ical://" };
  }
  if (match.locator.startsWith("reminders://")) {
    return { title: "Open in Reminders", url: "x-apple-reminderkit://" };
  }
  if (isLiveAppleNotesLocator(match.locator)) {
    return { title: "Open in Notes", url: "notes://" };
  }
  if (isLiveAppleMessagesLocator(match.locator)) {
    return { title: "Open in Messages", url: "imessage://" };
  }
  if (match.locator.startsWith("photos://")) {
    return { title: "Open in Photos", url: "photos://" };
  }
  return undefined;
}
