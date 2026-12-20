import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import test from "node:test";
import { deepLink } from "../src/links.ts";

function browserLocator(url) {
  return `browser://abc/${createHash("sha256").update(url).digest("hex")}`;
}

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

function makeDetail(locator, text, truncated = false, extra = {}) {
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
    ...extra,
  };
}

test("extracts digest-verified HTTP(S) URL from complete Browser Peek and rejects truncated, unsafe or spoofed excerpts", () => {
  const rawWithCreds = "https://user:pass@docs.rs/everyindex?q=1";
  const match = makeMatch(browserLocator(rawWithCreds));
  assert.equal(deepLink(match), undefined);

  const ok = makeDetail(
    match.locator,
    `Title: Docs\nURL: ${rawWithCreds}\nDomain: docs.rs\nKind: bookmark\n`,
  );
  assert.deepEqual(deepLink(match, ok), {
    title: "Open URL in Browser",
    url: "https://docs.rs/everyindex?q=1",
    copyUrl: "https://docs.rs/everyindex?q=1",
  });

  // Any truncated excerpt must be skipped even when URL appears before the last line.
  const truncatedEarly = makeDetail(
    match.locator,
    `Title: Docs\nURL: ${rawWithCreds}\nDomain: docs.rs\nFolder: wide`,
    true,
  );
  assert.equal(deepLink(match, truncatedEarly), undefined);

  // Unsafe schemes are rejected even if the locator digest matches.
  const jsUrl = "javascript:alert(1)";
  const jsMatch = makeMatch(browserLocator(jsUrl));
  const unsafe = makeDetail(jsMatch.locator, `Title: Bad\nURL: ${jsUrl}\nDomain: bad\n`);
  assert.equal(deepLink(jsMatch, unsafe), undefined);

  // Locators without a SHA-256 digest suffix are never trusted.
  const unhashed = makeMatch("browser://abc/123");
  assert.equal(deepLink(unhashed, makeDetail(unhashed.locator, "Title: Docs\nURL: https://docs.rs/\n")), undefined);

  // Title-injected URL lines fail digest verification while the real URL succeeds.
  const realUrl = "https://docs.rs/real-page";
  const hashedMatch = makeMatch(browserLocator(realUrl));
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

test("builds Mail deep links only from verified active outer-header message_id, never rendered text", () => {
  const match = makeMatch("mail://abc/msg/INBOX/invoice.eml");
  assert.equal(deepLink(match), undefined);

  // Rendered text without structured message_id (e.g. v6 Catalog or spoofed headers) never links.
  const normal = makeDetail(
    match.locator,
    "Mailbox: Inbox\nSubject: Workshop\nFrom: fern@example.org\nMessage-ID: <workshop-42@example.org>\n\nBody text",
  );
  assert.equal(deepLink(match, normal), undefined);

  const decodedSpoof = makeDetail(
    match.locator,
    "Mailbox: Inbox\nSubject: Synthetic\nMessage-ID: <wrong@example.invalid>\nMessage-ID: <actual@example.invalid>\n\nBody",
  );
  assert.equal(deepLink(match, decodedSpoof), undefined);

  // Verified message_id works on active Mail message Peeks, including truncated or empty excerpts.
  const verifiedTruncated = makeDetail(match.locator, "Mailbox: Inbox\nSubject: Long\n\nBody...", true, {
    message_id: "<workshop-42@example.org>",
  });
  assert.deepEqual(deepLink(match, verifiedTruncated), {
    title: "Open in Mail",
    url: "message://%3Cworkshop-42%40example.org%3E",
    copyUrl: "message://%3Cworkshop-42%40example.org%3E",
  });

  const emlxMatch = makeMatch("mail://abc/msg/12345.partial.emlx");
  const verifiedEmptyExcerpts = makeDetail(emlxMatch.locator, "", false, {
    excerpts: [],
    message_id: "<a!#$%&'*+-/=?^_`{|}~@[127.0.0.1]>",
  });
  assert.deepEqual(deepLink(emlxMatch, verifiedEmptyExcerpts), {
    title: "Open in Mail",
    url: "message://%3Ca%21%23%24%25%26%27%2A%2B-%2F%3D%3F%5E_%60%7B%7C%7D~%40%5B127.0.0.1%5D%3E",
    copyUrl: "message://%3Ca%21%23%24%25%26%27%2A%2B-%2F%3D%3F%5E_%60%7B%7C%7D~%40%5B127.0.0.1%5D%3E",
  });

  // RFC 5322 no-fold-literal edge cases (empty brackets and `>` inside brackets).
  for (const id of ["<x@[]>", "<x@[a>b]>"]) {
    const link = deepLink(match, makeDetail(match.locator, "", false, { message_id: id }));
    assert.equal(link?.title, "Open in Mail");
    assert.equal(decodeURIComponent(link.url.slice("message://".length)), id);
  }

  // Reject stale items, mismatched detail locators, remote peers, and non-message locators.
  assert.equal(
    deepLink(match, makeDetail(match.locator, "", false, { status: "stale", message_id: "<ok@example.org>" })),
    undefined,
  );
  assert.equal(
    deepLink(match, makeDetail("mail://abc/msg/other.eml", "", false, { message_id: "<ok@example.org>" })),
    undefined,
  );
  const remoteMail = makeMatch(`peer://desk/${match.locator}`, { peer: "desk" });
  assert.equal(
    deepLink(remoteMail, makeDetail(remoteMail.locator, "", false, { message_id: "<ok@example.org>" })),
    undefined,
  );
  for (const nonMsg of [
    "mail://abc/att/invoice.eml/0/file.pdf",
    "mail://abc/side/invoice.eml",
    "mail://abc/maildir/cur/1700.host:2,S",
    "mail://abc/maildir-att/1/cur/1700.host:2,S",
    "mail://abc/mbox/35:412/INBOX",
    "mail://abc/mbox-att/35:412/1/INBOX",
    "mail://abc/msg/.eml",
    "mail://abc/msg/../invoice.eml",
    "mail://abc/msg/a//b.eml",
    "mail://abc/msg/note.txt",
    "mail://abc/msg/invoice.eml#0-1000",
    "mail://../msg/invoice.eml",
  ]) {
    const m = makeMatch(nonMsg);
    assert.equal(deepLink(m, makeDetail(nonMsg, "", false, { message_id: "<ok@example.org>" })), undefined, nonMsg);
  }

  // Reject malformed, non-canonical, oversized, or control-containing message_id values.
  const tooLong = `<${"a".repeat(500)}@example.org>`;
  for (const badId of [
    "<foo@@>",
    " <ok@example.org>",
    "<ok@example.org> ",
    "<ok@example.org> (comment)",
    "ok@example.org",
    "<>",
    "<@example.org>",
    "<ok@>",
    "<a..b@example.org>",
    "<.a@example.org>",
    "<a@example.org.>",
    "<a@b><c@d>",
    "<a@[b\\c]>",
    "<a@[b[c]]>",
    "<a@b\nc>",
    "<café@example.org>",
    tooLong,
  ]) {
    assert.equal(
      deepLink(match, makeDetail(match.locator, "", false, { message_id: badId })),
      undefined,
      badId,
    );
  }
});

test("provides local macOS app links and suppresses links for remote peer matches", () => {
  assert.deepEqual(deepLink(makeMatch("calendar://a/b")), { title: "Open in Calendar", url: "ical://" });
  assert.deepEqual(deepLink(makeMatch("reminders://a/b")), {
    title: "Open in Reminders",
    url: "x-apple-reminderkit://",
  });
  assert.deepEqual(deepLink(makeMatch("notes://a/note/1")), { title: "Open in Notes", url: "notes://" });
  assert.deepEqual(deepLink(makeMatch("notes://a/attachment/abc")), { title: "Open in Notes", url: "notes://" });
  for (const reading of [
    "notes://a/reading/kindle/1234",
    "notes://a/reading/apple-books/abcd",
    "notes://a/notion/page/0123456789abcdef0123456789abcdef",
    "notes://a/notion/row/abcd1234",
    "notes://a/notion/html/1234567890abcdef1234567890abcdef",
    "notes://a/note/1/extra",
    "notes://a/note/1?x=1",
    "notes://a/./note/1",
  ]) {
    assert.equal(deepLink(makeMatch(reading)), undefined, reading);
  }
  assert.deepEqual(deepLink(makeMatch("messages://a/chat/1")), { title: "Open in Messages", url: "imessage://" });
  assert.deepEqual(deepLink(makeMatch("messages://a/attachment/1/2/3")), {
    title: "Open in Messages",
    url: "imessage://",
  });
  for (const nonLive of [
    "messages://a/export/whatsapp/1234/2025-01-01",
    "messages://a/export-attachment/telegram/1234/abcd",
    "messages://a/Export/whatsapp/1234/2025-01-01",
    "messages://a//export/whatsapp/1234",
    "messages://a/./chat/1",
    "messages://a/chat/1?x=1",
  ]) {
    assert.equal(deepLink(makeMatch(nonLive)), undefined, nonLive);
  }
  assert.deepEqual(deepLink(makeMatch("photos://a/1")), { title: "Open in Photos", url: "photos://" });
  assert.equal(deepLink(makeMatch("voicememos://a/1")), undefined);
  assert.equal(deepLink(makeMatch("/Users/test/doc.pdf")), undefined);

  const url = "https://docs.rs/everyindex";
  const remoteBrowser = makeMatch(`peer://desk/${browserLocator(url)}`, { peer: "desk" });
  assert.equal(deepLink(makeMatch("peer://desk/calendar://a/b", { peer: "desk" })), undefined);
  assert.equal(
    deepLink(remoteBrowser, makeDetail(remoteBrowser.locator, `Title: Docs\nURL: ${url}\n`)),
    undefined,
  );
});
