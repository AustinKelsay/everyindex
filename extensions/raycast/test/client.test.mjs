import assert from "node:assert/strict";
import { setTimeout as pause } from "node:timers/promises";
import { readFileSync, existsSync, mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { search, peek, resolveBinary, searchArgs, peekArgs } from "../src/client.ts";

function temp(t) {
  const dir = mkdtempSync(join(tmpdir(), "eidx test "));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test("explicit executable wins over ~/.local/bin, with guidance on invalid paths", (t) => {
  const home = temp(t);
  const dir = join(home, ".local/bin");
  mkdirSync(dir, { recursive: true });
  const bin = join(dir, "eidx");
  const other = join(home, "custom eidx");
  for (const path of [bin, other]) writeFileSync(path, "", { mode: 0o755 });
  assert.equal(resolveBinary("~/custom eidx", home), other);
  assert.equal(resolveBinary(undefined, home), bin);
  assert.throws(() => resolveBinary("~/missing", home), /Install eidx.*eidx Binary/);
  assert.throws(() => resolveBinary(dir, home), /eidx Binary/);
  assert.throws(() => resolveBinary("eidx", home), /absolute path/);
});

test("search protects option-like text, applies preferences, inline filters and local flag", () => {
  assert.deepEqual(searchArgs({}, "--query-log"), ["--json", "--no-visual", "search", "--local-only", "--", "--query-log"]);
  const prefs = { enablePeers: true, enableVisual: true, catalogPath: "/tmp/a b" };
  assert.deepEqual(searchArgs(prefs, "hello", "apple-mail"), [
    "--json",
    "--catalog",
    "/tmp/a b",
    "--visual",
    "search",
    "--source-kind",
    "apple-mail",
    "--",
    "hello",
  ]);
  assert.deepEqual(searchArgs({}, 'from:"Sarah Chen" after:"last month" format:docx cabin'), [
    "--json",
    "--no-visual",
    "search",
    "--local-only",
    "--from=Sarah Chen",
    "--after=last month",
    "--format=docx",
    "--",
    "cabin",
  ]);
  // Filter-only searches omit `--` and pass `--no-visual` so config.toml visual settings stay off.
  assert.deepEqual(searchArgs({ enableVisual: true }, "from:-dash after:yesterday"), [
    "--json",
    "--no-visual",
    "search",
    "--local-only",
    "--from=-dash",
    "--after=yesterday",
  ]);
});

test("semantic and warm MLX rerank preferences apply only to search, never Peek or query log", async (t) => {
  const { eidxPath, dir } = fake(
    t,
    `
    const env = process.env;
    const mode = process.argv.includes("search") ? "search" : "peek";
    require("node:fs").appendFileSync(__dirname + "/env", JSON.stringify([
      mode, process.argv.includes("--no-visual"),
      env.EIDX_QUERY_LOG, env.EIDX_SEMANTIC, env.EIDX_RERANK,
      env.EIDX_SEMANTIC_URL, env.EIDX_SEMANTIC_MODEL, env.EIDX_RERANK_URL, env.EIDX_RERANK_MODEL,
      env.EIDX_SPEECH_URL, env.EIDX_SPEECH_MODEL, env.EIDX_TRIAGE_URL, env.EIDX_TRIAGE_MODEL,
      env.EIDX_CLEF_MODEL
    ]) + "\\n");
    console.log(process.argv.includes("search") ? "[]" : JSON.stringify({
      item_id: 1, locator: "contacts://abc", relative_path: "abc", source_name: "people",
      media_kind: "text", status: "active", size_bytes: 5, modified_ms: 0, excerpts: []
    }));
  `,
  );
  const original = process.env;
  process.env = {
    ...original,
    EIDX_SEMANTIC_URL: "http://localhost:8001",
    EIDX_SEMANTIC_MODEL: "embed",
    EIDX_RERANK_URL: "http://localhost:8002",
    EIDX_RERANK_MODEL: "rank",
    EIDX_SPEECH_URL: "http://localhost:8003",
    EIDX_SPEECH_MODEL: "whisper-1",
    EIDX_TRIAGE_URL: "http://localhost:8004",
    EIDX_TRIAGE_MODEL: "local-triage",
    EIDX_CLEF_MODEL: "clef",
  };
  t.after(() => {
    process.env = original;
  });
  const prefs = { eidxPath, enableSemantic: true, enableRerank: true };
  await search(prefs, "workshop");
  await peek(prefs, { locator: "contacts://abc", segment_id: null });
  const calls = readFileSync(join(dir, "env"), "utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
  assert.deepEqual(calls, [
    ["search", true, "0", "1", "1", "http://localhost:8001", "embed", "http://localhost:8002", "rank", null, null, null, null, null],
    ["peek", true, "0", "0", "0", null, null, null, null, null, null, null, null, null],
  ]);
});

test("Peek keeps opaque locators and Segment ids intact, never requests materialization", () => {
  for (const locator of [
    "apple-mail://a",
    "apple-messages://b",
    "contacts://c%23",
    "messages://x/attachment/1/1/1",
    "mail://x",
  ]) {
    assert.deepEqual(peekArgs({}, { locator, segment_id: null }), [
      "--json",
      "--no-visual",
      "peek",
      "--max-chars",
      "1000",
      "--transcript",
      "--",
      locator,
    ]);
  }
  const segment = { locator: "peer://desk//demo/a #b.mov#0-1000", segment_id: 17, peer: "desk" };
  assert.throws(() => peekArgs({}, segment), /peers/i);
  assert.deepEqual(peekArgs({ enablePeers: true }, segment), [
    "--json",
    "--no-visual",
    "peek",
    "--max-chars",
    "1000",
    "--transcript",
    "--segment",
    "17",
    "--",
    segment.locator,
  ]);
});

function fake(t, body) {
  const dir = temp(t);
  const eidxPath = join(dir, "fake eidx");
  writeFileSync(eidxPath, "#!" + process.execPath + "\n" + body, { mode: 0o755 });
  return { eidxPath, dir };
}

test("both child processes disable inherited logging, previews and visual helpers, without shell expansion", async (t) => {
  const { eidxPath, dir } = fake(
    t,
    `
    const env = process.env;
    const clipstralKeys = Object.keys(env).filter((k) => k === "EIDX_CLIPSTRAL" || k.startsWith("EIDX_CLIPSTRAL_")).sort();
    require("node:fs").appendFileSync(__dirname + "/calls", JSON.stringify([
      process.argv.includes("--no-visual"),
      env.EIDX_QUERY_LOG, env.EIDX_RERANK, env.EIDX_SEMANTIC, env.EIDX_VISUAL,
      env.EIDX_VISUAL_URL ?? null, env.EIDX_VISUAL_MODEL ?? null,
      clipstralKeys, env.EIDX_RERANK_CMD, process.argv.at(-1)]) + "\\n");
    console.log(process.argv.includes("search") ? "[]" : JSON.stringify({
      item_id: 1, locator: "contacts://abc", relative_path: "abc", source_name: "people",
      media_kind: "text", status: "active", size_bytes: 5, modified_ms: 0, excerpts: []
    }));
  `,
  );
  const original = process.env;
  process.env = {
    ...original,
    EIDX_QUERY_LOG: "1",
    EIDX_VISUAL: "true",
    EIDX_VISUAL_URL: "http://127.0.0.1:8082",
    EIDX_VISUAL_MODEL: "local-vision",
    EIDX_CLIPSTRAL_CMD: "cmd",
    EIDX_CLIPSTRAL_HELPER: "helper",
    EIDX_CLIPSTRAL_MODEL: "model",
    EIDX_CLIPSTRAL_PRESET: "preset",
    EIDX_CLIPSTRAL_REVISION: "rev",
    EIDX_CLIPSTRAL_CACHE_ONLY: "1",
    EIDX_RERANK_CMD: "rerank-cmd",
  };
  t.after(() => {
    process.env = original;
  });
  const query = "--query-log; $(echo hi) '$HOME'";
  await search({ eidxPath }, query);
  // Text search with enableVisual: true preserves inherited EIDX_VISUAL_URL / EIDX_VISUAL_MODEL.
  await search({ eidxPath, enableVisual: true }, "red barn");
  // Filter-only searches and Peeks also strip visual helper env vars even when enableVisual is checked.
  await search({ eidxPath, enableVisual: true }, "kind:audio");
  await peek({ eidxPath, enableVisual: true }, { locator: "contacts://abc", segment_id: null });
  const calls = readFileSync(join(dir, "calls"), "utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line));
  assert.deepEqual(calls, [
    [true, "0", "0", "0", null, null, null, [], null, query],
    [
      false,
      "0",
      "0",
      "0",
      "true",
      "http://127.0.0.1:8082",
      "local-vision",
      [
        "EIDX_CLIPSTRAL_CACHE_ONLY",
        "EIDX_CLIPSTRAL_CMD",
        "EIDX_CLIPSTRAL_HELPER",
        "EIDX_CLIPSTRAL_MODEL",
        "EIDX_CLIPSTRAL_PRESET",
        "EIDX_CLIPSTRAL_REVISION",
      ],
      null,
      "red barn",
    ],
    [true, "0", "0", "0", null, null, null, [], null, "--kind=audio"],
    [true, "0", "0", "0", null, null, null, [], null, "contacts://abc"],
  ]);
});

test("nonzero eidx exit reports stderr without echoing the command line", async (t) => {
  const prefs = fake(t, 'console.error("Catalog unavailable"); process.exit(2)');
  await assert.rejects(search(prefs, "sensitive"), { message: "Catalog unavailable" });
});

test("aborting a search terminates the running child", async (t) => {
  const prefs = fake(
    t,
    'const fs = require("node:fs"); fs.writeFileSync(__dirname + "/pid.tmp", String(process.pid)); fs.renameSync(__dirname + "/pid.tmp", __dirname + "/pid"); setInterval(() => {}, 1000)',
  );
  const abort = new AbortController();
  const result = search(prefs, "slow", "", abort.signal);
  t.after(() => abort.abort());
  const file = join(prefs.dir, "pid");
  for (let i = 0; i < 200 && !existsSync(file); i++) await pause(10);
  const pid = Number(readFileSync(file, "utf8"));
  assert.ok(Number.isInteger(pid) && pid > 0, `expected valid child pid, got ${pid}`);
  abort.abort();
  await assert.rejects(result, { name: "AbortError" });
  for (let i = 0; i < 100; i++) {
    try {
      process.kill(pid, 0);
    } catch (error) {
      assert.equal(error.code, "ESRCH");
      return;
    }
    await pause(10);
  }
  assert.fail("child kept running");
});
