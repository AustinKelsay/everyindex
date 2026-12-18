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

test("never derives Mail deep links from rendered Peek excerpts", () => {
  const match = makeMatch("mail://abc/msg/invoice.eml");
  assert.equal(deepLink(match), undefined);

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

  const malformed = makeDetail(match.locator, "Mailbox: Inbox\nMessage-ID: <foo@@>\n\nBody");
  assert.equal(deepLink(match, malformed), undefined);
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

  const url = "https://docs.rs/everyindex";
  const remoteBrowser = makeMatch(`peer://desk/${browserLocator(url)}`, { peer: "desk" });
  assert.equal(deepLink(makeMatch("peer://desk/calendar://a/b", { peer: "desk" })), undefined);
  assert.equal(
    deepLink(remoteBrowser, makeDetail(remoteBrowser.locator, `Title: Docs\nURL: ${url}\n`)),
    undefined,
  );
});
