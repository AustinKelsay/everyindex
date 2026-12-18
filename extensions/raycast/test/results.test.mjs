import assert from "node:assert/strict";
import test from "node:test";
import { parseSearch, parsePeek, detailMarkdown, segmentTime } from "../src/results.ts";

const mail = {
  item_id: 1,
  segment_id: null,
  locator: "apple-mail://inbox/a%23b.eml",
  relative_path: "Invoice",
  source_name: "Work",
  media_kind: "text",
  interpretation_kind: "plain_text",
  score: 0.9,
  snippet: "Invoice from the workshop",
};
const remote = {
  ...mail,
  peer: "desk",
  locator: "peer://desk//demo/demo.mov#15000-30000",
  media_kind: "video",
  segment_id: 12,
  segment_index: 1,
  start_ms: 15000,
  end_ms: 30000,
};

test("local arrays preserve opaque Matches and report low confidence only with the CLI note", () => {
  const result = parseSearch(JSON.stringify([mail]));
  assert.deepEqual(result.matches, [mail]);
  assert.equal(result.confident, undefined);
  assert.deepEqual(parseSearch("[]").matches, []);
  assert.equal(
    parseSearch(JSON.stringify([mail]), "note: no confident match; showing the closest results\n").confident,
    false,
  );
});

test("federated Matches retain Segment ranges, confidence and peer warnings even without results", () => {
  const result = { matches: [remote], confident: false, peer_warnings: [{ peer: "away", message: "timed out" }] };
  assert.deepEqual(parseSearch(JSON.stringify(result)), result);
  assert.deepEqual(parseSearch(JSON.stringify({ ...result, matches: [] })).peer_warnings, result.peer_warnings);
  assert.deepEqual(parseSearch('{"matches":[],"confident":true}').peer_warnings, []);
});

test("malformed output is a CLI error, never a false empty result", () => {
  for (const bad of ["oops", "{}", "[null]", '[{"locator":"somewhere"}]', '{"matches":[],"confident":"true"}']) {
    assert.throws(() => parseSearch(bad), /Invalid eidx search/);
  }
});

const passage = {
  interpreter_name: "speech",
  interpreter_version: "1",
  offset: 0,
  text: "Evening rehearsal",
  total_chars: 2500,
  truncated: true,
};
const peek = {
  item_id: 1,
  locator: "peer://desk//demo/demo.mov",
  relative_path: "demo.mov",
  source_name: "Workshop",
  media_kind: "video",
  status: "active",
  size_bytes: 2500,
  modified_ms: 1234,
  segment: { id: 12, segment_index: 1, start_ms: 15000, end_ms: 30000, timestamp_locator: remote.locator },
  excerpts: [{ ...passage, kind: "ocr", text: "![tracker](https://invalid)\n\n<img src=x>" }],
  transcript: { ...passage, start_ms: 15000, end_ms: 30000 },
  keyframe: {
    timestamp_ms: 22500,
    mime_type: "image/jpeg",
    width: 64,
    height: 64,
    byte_len: 3,
    data_base64: "YWJj",
  },
};

test("Peek displays bounded text, timestamps and truncation, never embedded images or live Markdown", () => {
  const result = parsePeek(JSON.stringify(peek));
  assert.equal(result.segment.timestamp_locator, remote.locator);
  assert.equal(segmentTime(remote), "0:15–0:30");
  assert.equal(segmentTime({ start_ms: 0, end_ms: 3661000 }), "0:00–1:01:01");
  assert.equal(segmentTime(mail), undefined);
  const detail = detailMarkdown(result);
  assert.match(detail, /Evening rehearsal/);
  assert.match(detail, /0:15–0:30/);
  assert.match(detail, /truncated/i);
  assert.match(detail, /tracker/);
  assert.doesNotMatch(detail, /!\[tracker\]|<img|YWJj/);
  assert.throws(() => parsePeek('{"excerpts":[]}'), /Invalid eidx peek/);
});

test("metadata-only Peek identifies the Item when there is no stored text", () => {
  const result = parsePeek(JSON.stringify({ ...peek, transcript: undefined, segment: undefined, excerpts: [] }));
  assert.match(detailMarkdown(result), /No stored text/);
  assert.match(detailMarkdown(result), /Workshop/);
});

test("Peek preserves optional string message_id and rejects non-string values", () => {
  const withId = parsePeek(
    JSON.stringify({
      ...peek,
      locator: "mail://abc/msg/invoice.eml",
      media_kind: "text",
      message_id: "<workshop-42@example.org>",
      segment: undefined,
      transcript: undefined,
      excerpts: [],
    }),
  );
  assert.equal(withId.message_id, "<workshop-42@example.org>");

  for (const bad of [null, 123, true, [], {}]) {
    assert.throws(() => parsePeek(JSON.stringify({ ...peek, message_id: bad })), /Invalid eidx peek/);
  }
});
