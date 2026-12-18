import assert from "node:assert/strict";
import test from "node:test";
import { hasFilters, parseQueryFilters } from "../src/filters.ts";

test("parses double-quoted and unquoted person, date, format and media kind filters", () => {
  const parsed = parseQueryFilters(
    'from:"Sarah Chen" with:Alex after:"last month" before:2025-04-01 format:.DOCX format:pdf format:.pdf kind:Text cabin budget',
  );
  assert.equal(parsed.from, "Sarah Chen");
  assert.equal(parsed.with, "Alex");
  assert.equal(parsed.after, "last month");
  assert.equal(parsed.before, "2025-04-01");
  assert.deepEqual(parsed.formats, ["docx", "pdf"]);
  assert.deepEqual(parsed.kinds, ["text"]);
  assert.equal(parsed.text, "cabin budget");
  assert.equal(hasFilters(parsed), true);
  assert.deepEqual(parsed.summary, [
    "from: Sarah Chen",
    "with: Alex",
    "after: last month",
    "before: 2025-04-01",
    "format: docx",
    "format: pdf",
    "kind: text",
  ]);
});

test("supports filter-only queries, leading-dot formats, double-quoted phrases, and ordinary apostrophes", () => {
  const filterOnly = parseQueryFilters("from:Sarah after:yesterday format:.txt");
  assert.equal(filterOnly.text, "");
  assert.deepEqual(filterOnly.formats, ["txt"]);
  assert.equal(hasFilters(filterOnly), true);

  const plain = parseQueryFilters("--query-log; $(echo hi) '$HOME'");
  assert.equal(hasFilters(plain), false);
  assert.equal(plain.text, "--query-log; $(echo hi) '$HOME'");

  const urlAndUnknown = parseQueryFilters(
    'https://example.org/doc kind:spreadsheet format:tar.gz format:. format:..txt from:"unclosed',
  );
  assert.equal(hasFilters(urlAndUnknown), false);
  assert.equal(
    urlAndUnknown.text,
    'https://example.org/doc kind:spreadsheet format:tar.gz format:. format:..txt from:"unclosed',
  );

  // Single quotes are ordinary characters, so apostrophes and contractions never hijack filters.
  const leadingApostrophe = parseQueryFilters("'tis kind:audio '2001 recordings' from:Sarah");
  assert.deepEqual(leadingApostrophe.kinds, ["audio"]);
  assert.equal(leadingApostrophe.from, "Sarah");
  assert.equal(leadingApostrophe.text, "'tis '2001 recordings'");

  const unquotedApostrophe = parseQueryFilters("don't forget from:O'Brien invoice");
  assert.equal(unquotedApostrophe.from, "O'Brien");
  assert.equal(unquotedApostrophe.text, "don't forget invoice");

  // Double-quoted values handle spaces, apostrophes, Unicode names, and embedded filter-like text.
  for (const name of ["O'Brien, Pat", "D'Ávila, Ana", "Jose\u0301's Studio", "D'𠮷田, Ana", "Studio kind:audio team"]) {
    const parsed = parseQueryFilters(`from:"${name}" invoice`);
    assert.equal(parsed.from, name);
    assert.deepEqual(parsed.kinds, []);
    assert.equal(parsed.text, "invoice");
  }

  // Balanced double-quoted search phrases (including wrapped in parens) stay literal text.
  const quotedPhrase = parseQueryFilters('"tutorial kind:audio from the \'90s" from:Sarah');
  assert.equal(quotedPhrase.from, "Sarah");
  assert.deepEqual(quotedPhrase.kinds, []);
  assert.equal(quotedPhrase.text, '"tutorial kind:audio from the \'90s"');

  const parenthesizedPhrase = parseQueryFilters('("tutorial kind:audio examples") from:Sarah');
  assert.equal(parenthesizedPhrase.from, "Sarah");
  assert.deepEqual(parenthesizedPhrase.kinds, []);
  assert.equal(parenthesizedPhrase.text, '("tutorial kind:audio examples")');

  const keyBeforeCloseFilter = parseQueryFilters('from:"Studio with:" invoice');
  assert.equal(keyBeforeCloseFilter.from, "Studio with:");
  assert.equal(keyBeforeCloseFilter.text, "invoice");

  const keyBeforeClosePhrase = parseQueryFilters('"tutorial kind:audio before:" from:Sarah');
  assert.equal(keyBeforeClosePhrase.from, "Sarah");
  assert.deepEqual(keyBeforeClosePhrase.kinds, []);
  assert.equal(keyBeforeClosePhrase.text, '"tutorial kind:audio before:"');

  const inchMarkBeforeFilter = parseQueryFilters('27" from:Sarah "desk setup"');
  assert.equal(inchMarkBeforeFilter.from, "Sarah");
  assert.equal(inchMarkBeforeFilter.text, '27" "desk setup"');

  // Unclosed quoted filter does not swallow a later quoted filter.
  const unclosedBeforeFilter = parseQueryFilters('after:"last month before:"2025-04-01" workshop');
  assert.equal(unclosedBeforeFilter.after, undefined);
  assert.equal(unclosedBeforeFilter.before, "2025-04-01");
  assert.equal(unclosedBeforeFilter.text, 'after:"last month workshop');

  // Trailing punctuation or letters after a double-quoted filter value keep that token literal.
  const trailingComma = parseQueryFilters('after:"last month", before:"2025-04-01" workshop');
  assert.equal(trailingComma.after, undefined);
  assert.equal(trailingComma.before, "2025-04-01");
  assert.equal(trailingComma.text, 'after:"last month", workshop');

  const trailingJunk = parseQueryFilters('after:"last month"junk before:2025-04-01 customers\', records');
  assert.equal(trailingJunk.after, undefined);
  assert.equal(trailingJunk.before, "2025-04-01");
  assert.equal(trailingJunk.text, 'after:"last month"junk customers\', records');
});
