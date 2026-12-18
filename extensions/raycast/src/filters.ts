const MEDIA_KINDS = new Set(["image", "video", "audio", "pdf", "text"]);
const FILTER_KEYS = new Set(["from", "with", "after", "before", "format", "kind"]);
const FORMAT_PATTERN = /^\.?([a-z0-9]+)$/i;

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

function isWordChar(ch: string | undefined): boolean {
  return ch !== undefined && /[a-z0-9]/i.test(ch);
}

function findFilterClosingQuote(input: string, valueStart: number, quote: string): number {
  if (quote === '"') {
    return input.indexOf('"', valueStart + 1);
  }
  // For single-quoted filter values, skip internal word apostrophes like O'Brien
  // while stopping at the first real closing quote (e.g. before whitespace or punctuation).
  for (let j = valueStart + 1; j < input.length; j++) {
    if (input[j] === "'" && !(isWordChar(input[j - 1]) && isWordChar(input[j + 1]))) {
      return j;
    }
  }
  return -1;
}

function findLiteralPhraseClose(input: string, start: number, quote: string): number {
  if (quote === '"') {
    return input.indexOf('"', start + 1);
  }
  // Preserve leading-apostrophe words like `'tis` by requiring a closing `'` at a phrase boundary.
  for (let j = start + 1; j < input.length; j++) {
    if (
      input[j] === "'" &&
      !isWordChar(input[j + 1]) &&
      (j + 1 === input.length || /[\s,.;:!?)]/.test(input[j + 1])) &&
      !/\s/.test(input[j - 1])
    ) {
      return j;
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
          const close = findFilterClosingQuote(input, valueStart, first);
          if (close === -1) {
            tokens.push({ raw: word });
            i = end;
            continue;
          }
          if (close + 1 === input.length || /\s/.test(input[close + 1])) {
            const inner = input.slice(valueStart + 1, close).trim();
            const raw = input.slice(start, close + 1);
            i = close + 1;
            tokens.push(inner.length > 0 ? { raw, key, value: inner } : { raw });
            continue;
          }
          // Trailing punctuation or text after the closing quote (e.g. `after:"last month",`):
          // keep the malformed token verbatim as text and resume at the next token.
          let tokenEnd = close + 1;
          while (tokenEnd < input.length && !/\s/.test(input[tokenEnd])) tokenEnd++;
          tokens.push({ raw: input.slice(start, tokenEnd) });
          i = tokenEnd;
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
