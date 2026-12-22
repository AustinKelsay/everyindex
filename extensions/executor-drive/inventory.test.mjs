import test from "node:test";
import assert from "node:assert/strict";
import { inventoryPage } from "./inventory.ts";

test("Drive inventory keeps the cursor across empty pages and requests all non-trashed files", async () => {
  const pages = [
    { files: [], nextPageToken: "opaque+/=", incompleteSearch: false },
    { files: [{ id: "f", name: "Fern", mimeType: "text/plain", version: "8" }] },
  ];
  const params = [];
  const list = async (input) => { params.push(input); return pages.shift(); };
  const first = await inventoryPage(list);
  assert.deepEqual(first, { files: [], nextPageToken: "opaque+/=" });
  const second = await inventoryPage(list, first.nextPageToken);
  assert.equal(params[1].pageToken, "opaque+/=");
  assert.equal(params[1].q, "trashed = false");
  assert.equal(params[1].includeItemsFromAllDrives, true);
  assert.equal(second.files[0].id, "f");
  assert.equal(second.nextPageToken, null);
});

test("a partial or malformed listing cannot look like the end of Drive", async () => {
  for (const page of [{ files: [], incompleteSearch: true }, {}, { files: [], nextPageToken: 42 }]) {
    await assert.rejects(inventoryPage(async () => page));
  }
});

test("document selection excludes restricted files and media and exports all sheets", async () => {
  const { documentFormat } = await import("./inventory.ts");
  const row = { capabilities: { canDownload: true } };
  const sheet = { ...row, mimeType: "application/vnd.google-apps.spreadsheet" };
  assert.equal(documentFormat(sheet)?.extension, "xlsx");
  assert.equal(documentFormat({ ...sheet, capabilities: { canDownload: false } }), null);
  assert.equal(documentFormat({ ...row, mimeType: "video/mp4" }), null);
  for (const mimeType of ["text/plain", "text/markdown", "text/csv", "application/json"]) {
    assert.equal(documentFormat({ ...row, mimeType })?.extension, "txt");
  }
  assert.equal(documentFormat({ ...row, mimeType: "application/pdf" })?.extension, "pdf");
});

test("document reads pin the revision, and binary ranges cannot silently truncate a file", async () => {
  const { readPart } = await import("./inventory.ts");
  const file = { id: "f", version: "8", size: "5", mimeType: "application/pdf", capabilities: { canDownload: true } };
  const input = { id: "f", version: "8", offset: 2 };
  const fetch = async (query, range) => {
    assert.equal(query, "?alt=media&supportsAllDrives=true");
    assert.match(range, /^bytes=2-/);
    return new Response("abc", { status: 206, headers: { "Content-Range": "bytes 2-4/5" } });
  };
  const part = await readPart(file, input, fetch);
  assert.deepEqual(part, { id: "f", version: "8", offset: 2, total: 5, data: "YWJj" });
  await assert.rejects(readPart(file, { ...input, version: "7" }, fetch));
  await assert.rejects(readPart(file, input, async () => new Response("ab")));
});

test("a native export is one snapshot even when larger than a binary range", async () => {
  const { readPart } = await import("./inventory.ts");
  const sheet = { id: "f", version: "8", mimeType: "application/vnd.google-apps.spreadsheet", capabilities: { canDownload: true } };
  const input = { id: "f", version: "8", offset: 0 };
  const data = Buffer.alloc(512 * 1024, 73);
  const fetch = async (query, range) => {
    assert.match(query, /^\/export\?mimeType=/);
    assert.equal(range, undefined);
    return new Response(data);
  };
  const part = await readPart(sheet, input, fetch);
  assert.equal(part.total, data.length);
  assert.equal(Buffer.from(part.data, "base64").length, data.length);
  await assert.rejects(readPart(sheet, { ...input, offset: 1 }, fetch));
});
