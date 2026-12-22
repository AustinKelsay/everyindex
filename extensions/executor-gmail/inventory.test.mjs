import test from "node:test";
import assert from "node:assert/strict";
import { decodeMessageBody, inventoryPage, listMessageIds, readDecodedMessage } from "./inventory.ts";

const b64url = (text) => Buffer.from(text, "utf8").toString("base64url");

test("Gmail inventory keeps nextPageToken across empty pages and forwards query filters", async () => {
  const listCalls = [];
  const list = async (params) => {
    listCalls.push(params);
    if (!params.pageToken) {
      return { messages: [], nextPageToken: "tok_2" };
    }
    return {
      messages: [{ id: "m1", threadId: "t1" }],
    };
  };
  const get = async (id) => ({
    id,
    threadId: "t1",
    internalDate: "1767355200000",
    snippet: "Bringing the cedar sketches",
    payload: {
      headers: [
        { name: "Subject", value: "Harbor Plan" },
        { name: "From", value: "Maren <maren@example.invalid>" },
        { name: "To", value: "Owner <owner@example.invalid>" },
      ],
      mimeType: "text/plain",
      body: { data: b64url("Meet by the north pier at 9am.") },
    },
  });

  const first = await inventoryPage(list, get, "owner@example.invalid", {
    query: "newer_than:30d",
    pageSize: 25,
  });
  assert.deepEqual(first, { messages: [], nextPageToken: "tok_2" });
  assert.equal(listCalls[0].q, "newer_than:30d");
  assert.equal(listCalls[0].maxResults, 25);

  const second = await inventoryPage(list, get, "owner@example.invalid", {
    query: "newer_than:30d",
    pageToken: first.nextPageToken,
    pageSize: 25,
  });
  assert.equal(listCalls[1].pageToken, "tok_2");
  assert.equal(second.nextPageToken, null);
  assert.equal(second.messages.length, 1);
  assert.deepEqual(second.messages[0], {
    id: "m1",
    threadId: "t1",
    account: "owner@example.invalid",
    subject: "Harbor Plan",
    from: "Maren <maren@example.invalid>",
    to: "Owner <owner@example.invalid>",
    cc: "",
    date: "2026-01-02T12:00:00.000Z",
    snippet: "Bringing the cedar sketches",
    body: "Meet by the north pier at 9am.",
  });
});

test("Gmail body decoding prefers nested text/plain and strips HTML cleanly when only HTML exists", () => {
  const multipart = {
    mimeType: "multipart/mixed",
    parts: [
      {
        mimeType: "multipart/alternative",
        parts: [
          { mimeType: "text/plain", body: { data: b64url("Plain version wins.") } },
          { mimeType: "text/html", body: { data: b64url("<p>HTML fallback</p>") } },
        ],
      },
      { filename: "spec.pdf", mimeType: "application/pdf", body: { attachmentId: "att1" } },
    ],
  };
  assert.equal(decodeMessageBody(multipart), "Plain version wins.");

  const htmlOnly = {
    mimeType: "text/html",
    body: {
      data: b64url(
        "<html><head><style>.x{color:red}</style><script>alert(1)</script></head><body><h1>Update</h1><p>Tea &amp; biscuits &mdash; 2pm</p></body></html>",
      ),
    },
  };
  assert.equal(decodeMessageBody(htmlOnly), "Update Tea & biscuits — 2pm");
});

test("malformed pages, invalid cursors, and mismatched message IDs are rejected", async () => {
  const okGet = async (id) => ({ id, threadId: "t1", payload: { headers: [] } });
  for (const badPage of [
    { messages: "not-an-array" },
    { messages: [], nextPageToken: "" },
    { messages: [], nextPageToken: 123 },
    { messages: [{ threadId: "missing-id" }] },
  ]) {
    await assert.rejects(inventoryPage(async () => badPage, okGet, "owner@example.invalid"));
  }
  await assert.rejects(
    inventoryPage(
      async () => ({ messages: [{ id: "m1", threadId: "t1" }] }),
      async () => ({ id: "m_other", threadId: "t1", payload: { headers: [] } }),
      "owner@example.invalid",
    ),
  );
});

test("messages without headers or text still produce a non-empty subject placeholder", async () => {
  const page = await inventoryPage(
    async () => ({ messages: [{ id: "m2", threadId: "t2" }] }),
    async (id) => ({ id, threadId: "t2", payload: { headers: [] } }),
    "owner@example.invalid",
  );
  assert.equal(page.messages[0].subject, "(no subject)");
  assert.equal(page.messages[0].body, "");
});

test("transient 403/429 rate-limit errors are retried with backoff while 404 fails immediately", async () => {
  let attempts = 0;
  const delays = [];
  const page = await inventoryPage(
    async () => ({ messages: [{ id: "m9", threadId: "t9" }] }),
    async (id) => {
      attempts += 1;
      if (attempts === 1) throw Object.assign(new Error("Forbidden"), { status: 403 });
      if (attempts === 2) throw new Error("Request failed with status 429");
      return { id, threadId: "t9", payload: { headers: [{ name: "Subject", value: "Recovered" }] } };
    },
    "owner@example.invalid",
    { sleep: async (ms) => delays.push(ms) },
  );
  assert.equal(attempts, 3);
  assert.deepEqual(delays, [1000, 2000]);
  assert.equal(page.messages[0].subject, "Recovered");

  let notFoundAttempts = 0;
  await assert.rejects(
    inventoryPage(
      async () => ({ messages: [{ id: "m10", threadId: "t10" }] }),
      async () => {
        notFoundAttempts += 1;
        throw new Error("Request failed with status 404");
      },
      "owner@example.invalid",
      { sleep: async () => {} },
    ),
  );
  assert.equal(notFoundAttempts, 1);
});

test("listMessageIds pages up to 500 IDs per request and readDecodedMessage decodes one message with retry", async () => {
  const listCalls = [];
  const listed = await listMessageIds(
    async (params) => {
      listCalls.push(params);
      return { messages: [{ id: "m1", threadId: "t1" }], nextPageToken: "next_500" };
    },
    { query: "newer_than:30d", pageSize: 500, sleep: async () => {} },
  );
  assert.equal(listCalls[0].maxResults, 500);
  assert.equal(listCalls[0].q, "newer_than:30d");
  assert.deepEqual(listed, { messages: [{ id: "m1", threadId: "t1" }], nextPageToken: "next_500" });

  let calls = 0;
  const decoded = await readDecodedMessage(
    async (id) => {
      calls += 1;
      if (calls === 1) throw Object.assign(new Error("Rate limit"), { status: 403 });
      return {
        id,
        threadId: "t1",
        internalDate: "1767355200000",
        snippet: "Cedar",
        payload: {
          headers: [{ name: "Subject", value: "Harbor Plan" }],
          mimeType: "text/plain",
          body: { data: b64url("Meet at the pier.") },
        },
      };
    },
    "owner@example.invalid",
    "m1",
    { sleep: async () => {} },
  );
  assert.equal(calls, 2);
  assert.equal(decoded.id, "m1");
  assert.equal(decoded.subject, "Harbor Plan");
  assert.equal(decoded.body, "Meet at the pier.");
});
