export interface GmailPart {
  readonly mimeType?: string;
  readonly filename?: string;
  readonly headers?: readonly { readonly name: string; readonly value: string }[];
  readonly body?: { readonly data?: string; readonly size?: number; readonly attachmentId?: string };
  readonly parts?: readonly GmailPart[];
}

export interface GmailMessage {
  readonly id: string;
  readonly threadId?: string;
  readonly snippet?: string;
  readonly internalDate?: string;
  readonly payload?: GmailPart;
}

export interface MessageListPage {
  readonly messages?: readonly { readonly id?: string; readonly threadId?: string }[];
  readonly nextPageToken?: unknown;
}

export interface InventoryOptions {
  readonly query?: string;
  readonly pageToken?: string;
  readonly pageSize?: number;
  readonly concurrency?: number;
  readonly sleep?: (ms: number) => Promise<void>;
}

const MAX_BODY_CHARS = 256 * 1024;
const RETRY_DELAYS_MS = [1000, 2000, 4000, 8000, 16000, 32000];
const PACE_MS = 120;

function isRetryableGmailError(err: unknown): boolean {
  const status = typeof err === "object" && err !== null && "status" in err ? Number((err as { status: unknown }).status) : NaN;
  if (status === 403 || status === 429 || (status >= 500 && status <= 504)) {
    return true;
  }
  const msg = err instanceof Error ? err.message : String(err);
  return /\b(403|429|500|502|503|504)\b|rateLimitExceeded|userRateLimitExceeded/i.test(msg);
}

async function withRetry<T>(fn: () => Promise<T>, sleep: (ms: number) => Promise<void>): Promise<T> {
  let attempt = 0;
  for (;;) {
    try {
      return await fn();
    } catch (err) {
      if (attempt >= RETRY_DELAYS_MS.length || !isRetryableGmailError(err)) {
        throw err;
      }
      await sleep(RETRY_DELAYS_MS[attempt++]);
    }
  }
}

function decodeBase64Url(data: string): string {
  const padded = data.replace(/-/g, "+").replace(/_/g, "/");
  const bytes = Uint8Array.from(atob(padded), (ch) => ch.charCodeAt(0));
  return new TextDecoder("utf-8", { fatal: false }).decode(bytes);
}

function htmlToPlainText(html: string): string {
  return html
    .replace(/<(script|style)\b[^>]*>[\s\S]*?<\/\1>/gi, " ")
    .replace(/<[^>]+>/g, " ")
    .replace(/&nbsp;/gi, " ")
    .replace(/&amp;/gi, "&")
    .replace(/&lt;/gi, "<")
    .replace(/&gt;/gi, ">")
    .replace(/&quot;/gi, '"')
    .replace(/&#39;|&apos;/gi, "'")
    .replace(/&mdash;/gi, "—")
    .replace(/&ndash;/gi, "–")
    .replace(/\s+/g, " ")
    .trim();
}

export function decodeMessageBody(payload: GmailPart | undefined): string {
  let plain: string | undefined;
  let html: string | undefined;
  const walk = (part: GmailPart) => {
    if (part.filename && part.body?.attachmentId) return;
    if (part.body?.data && part.mimeType === "text/plain" && plain === undefined) {
      plain = decodeBase64Url(part.body.data);
    }
    if (part.body?.data && part.mimeType === "text/html" && html === undefined) {
      html = decodeBase64Url(part.body.data);
    }
    for (const child of part.parts ?? []) walk(child);
  };
  if (payload) walk(payload);
  const text = (plain ?? (html === undefined ? "" : htmlToPlainText(html))).trim();
  return text.length > MAX_BODY_CHARS ? text.slice(0, MAX_BODY_CHARS) : text;
}

function headerValue(part: GmailPart | undefined, name: string): string {
  const lower = name.toLowerCase();
  return part?.headers?.find((h) => h.name.toLowerCase() === lower)?.value?.trim() ?? "";
}

async function mapLimit<T, R>(items: readonly T[], limit: number, fn: (item: T) => Promise<R>): Promise<R[]> {
  const results = new Array<R>(items.length);
  let next = 0;
  const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (next < items.length) {
      const idx = next++;
      results[idx] = await fn(items[idx]);
    }
  });
  await Promise.all(workers);
  return results;
}

function formatMessage(msg: GmailMessage, accountEmail: string, fallbackThreadId = "") {
  const subject = headerValue(msg.payload, "Subject");
  const from = headerValue(msg.payload, "From");
  const to = headerValue(msg.payload, "To");
  const cc = headerValue(msg.payload, "Cc");
  const snippet = (msg.snippet ?? "").trim();
  const body = decodeMessageBody(msg.payload);
  const ms = msg.internalDate ? Number(msg.internalDate) : Number.NaN;
  const date = Number.isFinite(ms) ? new Date(ms).toISOString() : "";
  return {
    id: msg.id,
    threadId: msg.threadId ?? fallbackThreadId,
    account: accountEmail,
    subject: subject || "(no subject)",
    from,
    to,
    cc,
    date,
    snippet,
    body,
  };
}

export async function listMessageIds(
  list: (params: Record<string, string | number | boolean | undefined>) => Promise<MessageListPage>,
  options: InventoryOptions = {},
) {
  const maxResults = Math.min(Math.max(Math.trunc(options.pageSize ?? 500), 1), 500);
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const params: Record<string, string | number | boolean | undefined> = {
    maxResults,
    ...(options.query ? { q: options.query } : {}),
    ...(options.pageToken ? { pageToken: options.pageToken } : {}),
  };
  const page = await withRetry(() => list(params), sleep);
  if (page.messages !== undefined && !Array.isArray(page.messages)) {
    throw new Error("Malformed Gmail message list");
  }
  const next = page.nextPageToken;
  if (next !== undefined && next !== null && (typeof next !== "string" || !next)) {
    throw new Error("Invalid Gmail pageToken");
  }
  const messages = (page.messages ?? []).map((ref) => {
    if (!ref?.id || typeof ref.id !== "string") {
      throw new Error("Missing Gmail message ID");
    }
    return { id: ref.id, threadId: typeof ref.threadId === "string" ? ref.threadId : "" };
  });
  return {
    messages,
    nextPageToken: typeof next === "string" ? next : null,
  };
}

export async function readDecodedMessage(
  get: (id: string) => Promise<GmailMessage>,
  accountEmail: string,
  id: string,
  options: Pick<InventoryOptions, "sleep"> = {},
) {
  if (!id || typeof id !== "string") {
    throw new Error("Missing Gmail message ID");
  }
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const msg = await withRetry(() => get(id), sleep);
  if (!msg || msg.id !== id) {
    throw new Error("Gmail message ID mismatch");
  }
  if (!options.sleep) await sleep(PACE_MS);
  return formatMessage(msg, accountEmail);
}

export async function inventoryPage(
  list: (params: Record<string, string | number | boolean | undefined>) => Promise<MessageListPage>,
  get: (id: string) => Promise<GmailMessage>,
  accountEmail: string,
  options: InventoryOptions = {},
) {
  const listed = await listMessageIds(list, {
    ...options,
    pageSize: Math.min(Math.max(Math.trunc(options.pageSize ?? 25), 1), 100),
  });
  const sleep = options.sleep ?? ((ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms)));
  const concurrency = Math.min(Math.max(Math.trunc(options.concurrency ?? 3), 1), 10);
  const pace = options.sleep ? undefined : PACE_MS;
  const messages = await mapLimit(listed.messages, concurrency, async (ref) => {
    const msg = await withRetry(() => get(ref.id), sleep);
    if (!msg || msg.id !== ref.id) {
      throw new Error("Gmail message ID mismatch");
    }
    if (pace) await sleep(pace);
    return formatMessage(msg, accountEmail, ref.threadId);
  });
  return {
    messages,
    nextPageToken: listed.nextPageToken,
  };
}
