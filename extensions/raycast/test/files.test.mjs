import assert from "node:assert/strict";
import test from "node:test";
import { mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { localPath, isResident, verifiedPath } from "../src/files.ts";

test("only local absolute paths qualify, stripping only an exact Segment range", () => {
  const locator = "/demo/a#1.mov#0-5000";
  const match = { locator, start_ms: 0, end_ms: 5000, segment_id: 3 };
  assert.equal(localPath(match), "/demo/a#1.mov");
  assert.equal(localPath({ ...match, peer: "desk" }), undefined);
  for (const path of [
    "peer://desk//demo/a",
    "mail://a",
    "messages://b",
    "apple-notes://c",
    "voicememos://d",
    "apple-messages://b",
    "apple-mail://a",
    "photos://e",
    "contacts://a",
    "browser://a",
    "rclone://f",
    "file:///demo/a",
    "item:7",
    "~/a",
    "a",
    "//host/share",
    "/a/../b",
    "/Users/example/Library/Mobile Documents/entry",
    "/Users/example/Library/CloudStorage/entry",
    "/demo/.a.icloud",
    "/Volumes/share/a",
    "/a\0b",
  ])
    assert.equal(localPath({ locator: path }), undefined, path);
});

test("macOS file flags must positively identify a regular file without SF_DATALESS", () => {
  assert.equal(isResident("Regular File:0\n"), true);
  assert.equal(isResident("Regular File:1073741824\n"), false);
  assert.equal(isResident("Regular File:1073741825\n"), false);
  for (const value of ["", "Directory:0", "Symbolic Link:0", "Regular File:"])
    assert.equal(isResident(value), false);
});

test("recheck local residency after removal or symlink substitution", async (t) => {
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "files-")));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const locator = join(dir, "a document.txt");
  writeFileSync(locator, "text");
  assert.equal(await verifiedPath({ locator }), process.platform === "darwin" ? locator : undefined);
  assert.equal(await verifiedPath({ locator, peer: "desk" }), undefined);
  assert.equal(await verifiedPath({ locator: dir }), undefined);
  rmSync(locator);
  assert.equal(await verifiedPath({ locator }), undefined);
  symlinkSync(import.meta.filename, locator);
  assert.equal(await verifiedPath({ locator }), undefined);
});
