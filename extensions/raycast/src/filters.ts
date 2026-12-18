const MEDIA_KINDS = new Set(["image", "video", "audio", "pdf", "text"]);
const FILTER_KEYS = new Set(["from", "with", "after", "before", "format", "kind"]);
const FORMAT_PATTERN = /^\.?([a-z0-9]+)$/i;
const PREV_WORD_CHAR = /[\p{L}\p{N}\p{M}]$/u;
const NEXT_WORD_CHAR = /^[\p{L}\p{N}\p{M}]/u;
const NEXT_FILTER_BOUNDARY = /\s(?:from|with|after|before|format|kind):/i;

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

interface Token {
  raw: string;
  key?: string;
  value?: string;
}

type FilterQuoteScan =
  | { kind: "valid"; close: number }
  | { kind: "malformed"; tokenEnd: number }
  | { kind: "unclosed" };

function isInternalWordApostrophe(input: string, index: number): boolean {
  // Match full Unicode code points (including combining marks and surrogate pairs).
  return PREV_WORD_CHAR.test(input.slice(0, index)) && NEXT_WORD_CHAR.test(input.slice(index + 1));
}

function scanFilterQuotedValue(input: string, valueStart: number, quote: string): FilterQuoteScan {
  if (quote === '"') {
    const close = input.indexOf('"', valueStart + 1);
    if (close === -1) return { kind: "unclosed" };
    if (close + 1 === input.length || /\s/.test(input[close + 1])) {
      return { kind: "valid", close };
    }
    let tokenEnd = close + 1;
    while (tokenEnd < input.length && !/\s/.test(input[tokenEnd])) tokenEnd++;
    return { kind: "malformed", tokenEnd };
  }

  let firstInternalQuote = -1;
  for (let j = valueStart + 1; j < input.length; j++) {
    if (input[j] !== "'") continue;
    const prev = input[j - 1];
    const next = input[j + 1];

    // An apostrophe between two Unicode word characters (e.g. O'Brien, D'Ávila, José's, D'𠮷田)
    // may be internal to the value, or trailing letters after a closing quote (month'junk).
    if (isInternalWordApostrophe(input, j)) {
      if (firstInternalQuote === -1) firstInternalQuote = j;
      continue;
    }

    if (next === undefined || /\s/.test(next)) {
      // Never swallow a later recognized filter into a malformed or unclosed single-quoted value.
      if (NEXT_FILTER_BOUNDARY.test(input.slice(valueStart + 1, j))) {
        break;
      }
      return { kind: "valid", close: j };
    }

    // A quote preceded by whitespace or `:` and followed by non-whitespace opens a later token
    // (e.g. `before:'2025-04-01'` or `'voice memo'`), so stop scanning this token.
    if (prev === ":" || /\s/.test(prev)) {
      break;
    }

    let tokenEnd = j + 1;
    while (tokenEnd < input.length && !/\s/.test(input[tokenEnd])) tokenEnd++;
    return { kind: "malformed", tokenEnd };
  }

  if (firstInternalQuote !== -1) {
    let tokenEnd = firstInternalQuote + 1;
    while (tokenEnd < input.length && !/\s/.test(input[tokenEnd])) tokenEnd++;
    return { kind: "malformed", tokenEnd };
  }
  return { kind: "unclosed" };
}

function findLiteralPhraseClose(input: string, start: number, quote: string): number {
  if (quote === '"') {
    return input.indexOf('"', start + 1);
  }
  // Preserve leading-apostrophe words like `'tis` by aborting if a new opening `'` starts
  // before a valid phrase-ending `'`, while allowing Unicode apostrophes and decade forms (`'90s`).
  for (let j = start + 1; j < input.length; j++) {
    if (input[j] !== "'") continue;
    const prev = input[j - 1];
    const next = input[j + 1];
    if (isInternalWordApostrophe(input, j)) continue;
    if (next === undefined || /[\s,.;:!?)]/.test(next)) {
      return j;
    }
    if ((prev === ":" || /\s/.test(prev)) && !/\d/.test(next)) {
      return -1;
    }
  }
  return -1;
}

function scanTokens(input: string): Token[] {
  const tokens: Token[] = [];
  let i = 0;

  while (i < input.length) {
    while (i < input.length && /\s/.test(input[i])) i++;
    if (i >= input.length) break;

    const start = i;
    const lead = input[start];

    // Preserve balanced quoted search phrases as a single literal token so text inside
    // quotes (like `"tutorial kind:audio examples"`) is never parsed as an inline filter.
    if (lead === '"' || lead === "'") {
      const close = findLiteralPhraseClose(input, start, lead);
      if (close > start) {
        let tokenEnd = close + 1;
        while (tokenEnd < input.length && !/\s/.test(input[tokenEnd])) tokenEnd++;
        tokens.push({ raw: input.slice(start, tokenEnd) });
        i = tokenEnd;
        continue;
      }
    }

    let end = start;
    while (end < input.length && !/\s/.test(input[end])) end++;
    const word = input.slice(start, end);
    const colon = word.indexOf(":");

    if (colon > 0) {
      const key = word.slice(0, colon).toLowerCase();
      if (FILTER_KEYS.has(key)) {
        const valueStart = start + colon + 1;
        const first = input[valueStart];
        if (first === '"' || first === "'") {
          const scan = scanFilterQuotedValue(input, valueStart, first);
          if (scan.kind === "valid") {
            const inner = input.slice(valueStart + 1, scan.close).trim();
            const raw = input.slice(start, scan.close + 1);
            i = scan.close + 1;
            tokens.push(inner.length > 0 ? { raw, key, value: inner } : { raw });
            continue;
          }
          if (scan.kind === "malformed") {
            tokens.push({ raw: input.slice(start, scan.tokenEnd) });
            i = scan.tokenEnd;
            continue;
          }
          tokens.push({ raw: word });
          i = end;
          continue;
        }
        const value = word.slice(colon + 1).trim();
        tokens.push(value.length > 0 ? { raw: word, key, value } : { raw: word });
        i = end;
        continue;
      }
    }

    tokens.push({ raw: word });
    i = end;
  }

  return tokens;
}

export function parseQueryFilters(raw: string): ParsedQuery {
  const result: ParsedQuery = { text: "", formats: [], kinds: [], summary: [] };
  const remaining: string[] = [];

  for (const token of scanTokens(raw)) {
    if (!token.key || !token.value) {
      remaining.push(token.raw);
      continue;
    }

    switch (token.key) {
      case "from":
        result.from = token.value;
        break;
      case "with":
        result.with = token.value;
        break;
      case "after":
        result.after = token.value;
        break;
      case "before":
        result.before = token.value;
        break;
      case "format": {
        const match = FORMAT_PATTERN.exec(token.value);
        if (match) {
          const normalized = match[1].toLowerCase();
          if (!result.formats.includes(normalized)) result.formats.push(normalized);
        } else {
          remaining.push(token.raw);
        }
        break;
      }
      case "kind":
        if (MEDIA_KINDS.has(token.value.toLowerCase())) {
          const normalized = token.value.toLowerCase();
          if (!result.kinds.includes(normalized)) result.kinds.push(normalized);
        } else {
          remaining.push(token.raw);
        }
        break;
      default:
        remaining.push(token.raw);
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
