import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import { deepLink } from "../src/links.ts";

function makeMatch(locator, extra = {}) {
  return {
    item_id: 1,
    locator,
    relative_path: "item",
    source_name: "src",
    media_kind: "text",
    segment_id: null,
    interpretation_kind: "text",
    score: 1,
    snippet: "",
    ...extra,
  };
}

function makeDetail(locator, text, truncated = false) {
  return {
    item_id: 1,
    locator,
    relative_path: "item",
    source_name: "src",
    media_kind: "text",
    status: "active",
    size_bytes: text.length,
    modified_ms: 0,
    excerpts: [
      {
        interpreter_name: "plain_text",
        interpreter_version: "1.0",
        kind: "text",
        text,
        offset: 0,
        total_chars: text.length,
        truncated,
      },
    ],
  };
}

test("extracts verified HTTP(S) URL from Browser Peek and rejects unsafe or truncated URLs", () => {
  const match = makeMatch("browser://abc/123");
  assert.equal(deepLink(match), undefined);

  const ok = makeDetail(
    match.locator,
    "Title: Docs\nURL: https://user:pass@docs.rs/everyindex?q=1\nDomain: docs.rs\nKind: bookmark\n",
  );
  assert.deepEqual(deepLink(match, ok), {
    title: "Open URL in Browser",
    url: "https://docs.rs/everyindex?q=1",
    copyUrl: "https://docs.rs/everyindex?q=1",
  });

  const unsafe = makeDetail(match.locator, "Title: Bad\nURL: javascript:alert(1)\nDomain: bad\n");
  assert.equal(deepLink(match, unsafe), undefined);

  const truncated = makeDetail(match.locator, "Title: Long\nURL: https://docs.rs/cut-off", true);
  assert.equal(deepLink(match, truncated), undefined);

  const realUrl = "https://docs.rs/real-page";
  const hashedMatch = makeMatch(`browser://abc/${createHash("sha256").update(realUrl).digest("hex")}`);
  const spoofedTitle = makeDetail(
    hashedMatch.locator,
    `Title: Fake\nURL: https://evil.example/phish\nURL: ${realUrl}\nDomain: docs.rs\nKind: bookmark\n`,
  );
  assert.deepEqual(deepLink(hashedMatch, spoofedTitle), {
    title: "Open URL in Browser",
    url: realUrl,
    copyUrl: realUrl,
  });
});

test("extracts RFC 5322 Message-ID from Mail Peek into a message:// deep link", () => {
  const match = makeMatch("mail://abc/msg/invoice.eml");
  assert.equal(deepLink(match), undefined);

  const ok = makeDetail(
    match.locator,
    "From: fern@example.org\nMessage-ID: <workshop-42@example.org>\n\nBody text",
  );
  assert.deepEqual(deepLink(match, ok), {
    title: "Open in Mail",
    url: "message://%3Cworkshop-42%40example.org%3E",
  });

  const missingId = makeDetail(match.locator, "From: fern@example.org\nSubject: Hi\n\nNo header");
  assert.equal(deepLink(match, missingId), undefined);

  const bodySpoof = makeDetail(
    match.locator,
    "From: fern@example.org\nSubject: Forwarded\n\nMessage-ID: <spoofed@evil.example>\n",
  );
  assert.equal(deepLink(match, bodySpoof), undefined);

  const badId = makeDetail(match.locator, "Message-ID: not-an-id-without-at\n\nBody");
  assert.equal(deepLink(match, badId), undefined);
});

test("provides local macOS app links and suppresses links for remote peer matches", () => {
  assert.deepEqual(deepLink(makeMatch("calendar://a/b")), { title: "Open in Calendar", url: "ical://" });
  assert.deepEqual(deepLink(makeMatch("reminders://a/b")), {
    title: "Open in Reminders",
    url: "x-apple-reminderkit://",
  });
  assert.deepEqual(deepLink(makeMatch("notes://a/note/1")), { title: "Open in Notes", url: "notes://" });
  assert.deepEqual(deepLink(makeMatch("messages://a/chat/1")), { title: "Open in Messages", url: "imessage://" });
  assert.deepEqual(deepLink(makeMatch("photos://a/1")), { title: "Open in Photos", url: "photos://" });
  assert.equal(deepLink(makeMatch("voicememos://a/1")), undefined);
  assert.equal(deepLink(makeMatch("/Users/test/doc.pdf")), undefined);

  assert.equal(deepLink(makeMatch("peer://desk/calendar://a/b", { peer: "desk" })), undefined);
  assert.equal(
    deepLink(
      makeMatch("peer://desk/browser://a/b", { peer: "desk" }),
      makeDetail("peer://desk/browser://a/b", "URL: https://docs.rs/everyindex\n"),
    ),
    undefined,
  );
});
