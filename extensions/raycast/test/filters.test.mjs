import assert from "node:assert/strict";
import test from "node:test";
import { hasFilters, parseQueryFilters } from "../src/filters.ts";

test("parses quoted and unquoted person, date, format and media kind filters", () => {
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

test("supports filter-only queries, leading-dot formats, and preserves apostrophes, options, URLs and unknown tokens", () => {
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

  const leadingApostrophe = parseQueryFilters("'tis kind:audio");
  assert.deepEqual(leadingApostrophe.kinds, ["audio"]);
  assert.equal(leadingApostrophe.text, "'tis");

  const apostrophes = parseQueryFilters("don't forget from:O'Brien invoice");
  assert.equal(apostrophes.from, "O'Brien");
  assert.equal(apostrophes.text, "don't forget invoice");

  const singleQuotedApostrophe = parseQueryFilters("from:'O'Brien, Pat' tally");
  assert.equal(singleQuotedApostrophe.from, "O'Brien, Pat");
  assert.equal(singleQuotedApostrophe.text, "tally");

  const doubleQuotedApostrophe = parseQueryFilters('from:"O\'Brien, Pat" invoice');
  assert.equal(doubleQuotedApostrophe.from, "O'Brien, Pat");
  assert.equal(doubleQuotedApostrophe.text, "invoice");
});
