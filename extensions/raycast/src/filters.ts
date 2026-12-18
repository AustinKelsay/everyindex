const MEDIA_KINDS = new Set(["image", "video", "audio", "pdf", "text"]);
const FORMAT_PATTERN = /^[a-z0-9]+$/i;

export interface ParsedQuery {
  text: string;
  from?: string;
  with?: string;
  after?: string;
  before?: string;
  formats: string[];
  kinds: string[];
  summary: string[];
}

function tokenize(input: string): string[] {
  const tokens: string[] = [];
  let i = 0;
  while (i < input.length) {
    while (i < input.length && /\s/.test(input[i])) i++;
    if (i >= input.length) break;
    const start = i;
    let firstColon = -1;
    let quote: string | null = null;
    while (i < input.length) {
      const ch = input[i];
      if (quote) {
        if (ch === quote) quote = null;
        i++;
      } else if (/\s/.test(ch)) {
        break;
      } else if (
        (ch === '"' || ch === "'") &&
        (i === start || (firstColon > start && i === firstColon + 1))
      ) {
        quote = ch;
        i++;
      } else {
        if (ch === ":" && firstColon === -1) firstColon = i;
        i++;
      }
    }
    tokens.push(input.slice(start, i));
  }
  return tokens;
}

function unquote(raw: string): string | undefined {
  if (raw.length >= 2 && ((raw.startsWith('"') && raw.endsWith('"')) || (raw.startsWith("'") && raw.endsWith("'")))) {
    const inner = raw.slice(1, -1).trim();
    return inner.length > 0 ? inner : undefined;
  }
  if (raw.startsWith('"') || raw.startsWith("'")) return undefined;
  const trimmed = raw.trim();
  return trimmed.length > 0 ? trimmed : undefined;
}

export function parseQueryFilters(raw: string): ParsedQuery {
  const result: ParsedQuery = { text: "", formats: [], kinds: [], summary: [] };
  const remaining: string[] = [];

  for (const token of tokenize(raw)) {
    const colon = token.indexOf(":");
    if (colon <= 0) {
      remaining.push(token);
      continue;
    }
    const key = token.slice(0, colon).toLowerCase();
    const rawValue = token.slice(colon + 1);
    const value = unquote(rawValue);
    if (!value) {
      remaining.push(token);
      continue;
    }

    switch (key) {
      case "from":
        result.from = value;
        break;
      case "with":
        result.with = value;
        break;
      case "after":
        result.after = value;
        break;
      case "before":
        result.before = value;
        break;
      case "format":
        if (FORMAT_PATTERN.test(value)) {
          const normalized = value.toLowerCase();
          if (!result.formats.includes(normalized)) result.formats.push(normalized);
        } else {
          remaining.push(token);
        }
        break;
      case "kind":
        if (MEDIA_KINDS.has(value.toLowerCase())) {
          const normalized = value.toLowerCase();
          if (!result.kinds.includes(normalized)) result.kinds.push(normalized);
        } else {
          remaining.push(token);
        }
        break;
      default:
        remaining.push(token);
        break;
    }
  }

  result.text = remaining.join(" ").trim();
  if (result.from) result.summary.push(`from: ${result.from}`);
  if (result.with) result.summary.push(`with: ${result.with}`);
  if (result.after) result.summary.push(`after: ${result.after}`);
  if (result.before) result.summary.push(`before: ${result.before}`);
  for (const fmt of result.formats) result.summary.push(`format: ${fmt}`);
  for (const kind of result.kinds) result.summary.push(`kind: ${kind}`);
  return result;
}

export function hasFilters(parsed: ParsedQuery): boolean {
  return Boolean(
    parsed.from ||
      parsed.with ||
      parsed.after ||
      parsed.before ||
      parsed.formats.length > 0 ||
      parsed.kinds.length > 0,
  );
}
