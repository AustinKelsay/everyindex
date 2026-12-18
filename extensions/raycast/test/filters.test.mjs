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

  const leadingApostropheBeforeQuoted = parseQueryFilters("'tis kind:audio 'voice memo'");
  assert.deepEqual(leadingApostropheBeforeQuoted.kinds, ["audio"]);
  assert.equal(leadingApostropheBeforeQuoted.text, "'tis 'voice memo'");

  const apostrophes = parseQueryFilters("don't forget from:O'Brien invoice");
  assert.equal(apostrophes.from, "O'Brien");
  assert.equal(apostrophes.text, "don't forget invoice");

  const singleQuotedApostrophe = parseQueryFilters("from:'O'Brien, Pat' tally");
  assert.equal(singleQuotedApostrophe.from, "O'Brien, Pat");
  assert.equal(singleQuotedApostrophe.text, "tally");

  const accentedApostrophe = parseQueryFilters("from:'D'Ávila, Ana' invoice");
  assert.equal(accentedApostrophe.from, "D'Ávila, Ana");
  assert.equal(accentedApostrophe.text, "invoice");

  const combiningMarkApostrophe = parseQueryFilters("from:'Jose\u0301's Studio' invoice");
  assert.equal(combiningMarkApostrophe.from, "Jose\u0301's Studio");
  assert.equal(combiningMarkApostrophe.text, "invoice");

  const surrogatePairApostrophe = parseQueryFilters("from:'D'𠮷田, Ana' invoice");
  assert.equal(surrogatePairApostrophe.from, "D'𠮷田, Ana");
  assert.equal(surrogatePairApostrophe.text, "invoice");

  const doubleQuotedApostrophe = parseQueryFilters('from:"O\'Brien, Pat" invoice');
  assert.equal(doubleQuotedApostrophe.from, "O'Brien, Pat");
  assert.equal(doubleQuotedApostrophe.text, "invoice");

  // Balanced quoted search phrases stay literal text instead of activating filters inside them.
  const quotedDoublePhrase = parseQueryFilters('"tutorial kind:audio examples"');
  assert.equal(hasFilters(quotedDoublePhrase), false);
  assert.equal(quotedDoublePhrase.text, '"tutorial kind:audio examples"');

  const quotedSinglePhrase = parseQueryFilters("'tutorial kind:audio ' from:Sarah");
  assert.equal(quotedSinglePhrase.from, "Sarah");
  assert.deepEqual(quotedSinglePhrase.kinds, []);
  assert.equal(quotedSinglePhrase.text, "'tutorial kind:audio '");

  const quotedDecadePhrase = parseQueryFilters("'tutorial kind:audio from the '90s' from:Sarah");
  assert.equal(quotedDecadePhrase.from, "Sarah");
  assert.deepEqual(quotedDecadePhrase.kinds, []);
  assert.equal(quotedDecadePhrase.text, "'tutorial kind:audio from the '90s'");

  // Trailing punctuation or letters after a quoted filter value keep that token literal and preserve later filters.
  const trailingCommaDouble = parseQueryFilters('after:"last month", before:"2025-04-01" workshop');
  assert.equal(trailingCommaDouble.after, undefined);
  assert.equal(trailingCommaDouble.before, "2025-04-01");
  assert.equal(trailingCommaDouble.text, 'after:"last month", workshop');

  const trailingCommaSingle = parseQueryFilters("after:'last month', before:'2025-04-01' workshop");
  assert.equal(trailingCommaSingle.after, undefined);
  assert.equal(trailingCommaSingle.before, "2025-04-01");
  assert.equal(trailingCommaSingle.text, "after:'last month', workshop");

  const trailingJunkSingle = parseQueryFilters("after:'last month'junk before:'2025-04-01' workshop");
  assert.equal(trailingJunkSingle.after, undefined);
  assert.equal(trailingJunkSingle.before, "2025-04-01");
  assert.equal(trailingJunkSingle.text, "after:'last month'junk workshop");

  const trailingJunkBeforeUnquoted = parseQueryFilters("after:'last month'junk before:2025-04-01 customers' records");
  assert.equal(trailingJunkBeforeUnquoted.after, undefined);
  assert.equal(trailingJunkBeforeUnquoted.before, "2025-04-01");
  assert.equal(trailingJunkBeforeUnquoted.text, "after:'last month'junk customers' records");
});
