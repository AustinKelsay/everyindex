import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import {
  mkdtempSync,
  realpathSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  writeFileSync,
  rmSync,
  existsSync,
  statSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { DatabaseSync } from "node:sqlite";
import test from "node:test";
import { peek, search, sources } from "../src/client.ts";
import { localPath } from "../src/files.ts";
import { deepLink } from "../src/links.ts";

function build() {
  const output = execFileSync("cargo", ["build", "--locked", "--bin", "eidx", "--message-format=json"], {
    cwd: resolve(import.meta.dirname, "../../.."),
    encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"],
  });
  return output
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line))
    .find((row) => row.target?.name === "eidx" && row.executable).executable;
}

function makeSources(root) {
  for (const name of ["mail", "messages/Attachments", "memos", "desk", "browser"])
    mkdirSync(join(root, name), { recursive: true });
  writeFileSync(
    join(root, "mail/invoice.eml"),
    "From: fern@example.org\r\nMessage-ID: <workshop-42@example.org>\r\nSubject: Workshop\r\n\r\nAmethyst " +
      "receipt ".repeat(250),
  );
  writeFileSync(
    join(root, "mail/spoofed.eml"),
    "From: fern@example.org\r\nSubject: =?UTF-8?Q?Synthetic=0AMessage-ID:_<wrong@example.invalid>?=\r\n\r\nBeryl memo",
  );
  writeFileSync(
    join(root, "browser/Bookmarks"),
    JSON.stringify({
      roots: {
        bookmark_bar: {
          name: "Bookmarks",
          children: [
            {
              name: "Obsidian Handbook",
              url: "https://docs.example.org/obsidian-handbook",
              date_added: "13348540800000000",
            },
            {
              name: "wide ".repeat(250),
              children: [
                {
                  name: "Ulexite Reference",
                  url: "https://docs.example.org/ulexite-long",
                  date_added: "13348540800000000",
                },
              ],
            },
          ],
        },
      },
    }),
  );
  writeFileSync(join(root, "desk/archive.txt"), "Cinnabar workshop plans");
  writeFileSync(
    join(root, "appointments.ics"),
    "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:synthetic\nDTSTART:20250703T120000Z\nSUMMARY:Topaz outing\nLOCATION:Portland\nEND:VEVENT\nEND:VCALENDAR\n",
  );
  writeFileSync(
    join(root, "tasks.ics"),
    "BEGIN:VCALENDAR\nBEGIN:VTODO\nUID:synthetic\nDUE;VALUE=DATE:20250703\nSUMMARY:Quartz delivery\nPRIORITY:1\nEND:VTODO\nEND:VCALENDAR\n",
  );
  const db = new DatabaseSync(join(root, "messages/chat.db"));
  db.exec(`
    CREATE TABLE chat(display_name,chat_identifier);
    CREATE TABLE handle(id);
    CREATE TABLE chat_message_join(chat_id,message_id);
    CREATE TABLE message(date INTEGER, text, handle_id, is_from_me);
    CREATE TABLE attachment(filename);
    CREATE TABLE message_attachment_join(message_id,attachment_id);
    INSERT INTO chat VALUES('Field Team','group42');
    INSERT INTO handle VALUES('fern@example.org');
    INSERT INTO message VALUES(725760000,'Schedule',1,0);
    INSERT INTO chat_message_join VALUES(1,1);
    INSERT INTO attachment VALUES('Attachments/azurite.png');
    INSERT INTO message_attachment_join VALUES(1,1);
  `);
  db.close();
  execFileSync("ffmpeg", [
    "-v",
    "error",
    "-f",
    "lavfi",
    "-i",
    "color=blue:s=64x64",
    "-frames:v",
    "1",
    join(root, "messages/Attachments/azurite.png"),
  ]);
  execFileSync("ffmpeg", [
    "-v",
    "error",
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:duration=4",
    join(root, "memos/rehearsal.m4a"),
  ]);
}

function snapshot(dir) {
  return Object.fromEntries(
    readdirSync(dir, { withFileTypes: true }).map((entry) => {
      const path = join(dir, entry.name);
      return [
        entry.name,
        entry.isDirectory() ? snapshot(path) : { data: readFileSync(path), mtime: statSync(path).mtimeMs },
      ];
    }),
  );
}

async function measure(t, label, run) {
  const samples = [];
  let result;
  for (let i = 0; i < 11; i++) {
    const start = performance.now();
    result = await run();
    samples.push(performance.now() - start);
  }
  const first = samples.shift();
  samples.sort((a, b) => a - b);
  t.diagnostic(
    `${label} first ${first.toFixed(1)} ms, warm median of 10 ${((samples[4] + samples[5]) / 2).toFixed(1)} ms`,
  );
  return result;
}

test("real CLI retrieves Calendar, Reminders, Mail, Messages, Voice Memos and a loopback peer without logging or changing Sources", async (t) => {
  const eidxPath = build();
  const home = realpathSync(mkdtempSync(join(tmpdir(), "eidx-raycast-")));
  const root = join(home, "sources");
  const catalogPath = join(home, "local/catalog.sqlite");
  const remote = join(home, "remote/catalog.sqlite");
  const original = process.env;
  process.env = {
    HOME: home,
    PATH: original.PATH,
    EIDX_QUERY_LOG: "1",
    EIDX_PEER_TOKEN: randomBytes(32).toString("hex"),
  };
  t.after(() => {
    process.env = original;
    rmSync(home, { recursive: true, force: true });
  });
  makeSources(root);
  const before = snapshot(root);
  const cli = (catalog, ...args) =>
    execFileSync(eidxPath, ["--catalog", catalog, "--no-semantic", "--no-rerank", ...args], {
      encoding: "utf8",
      cwd: home,
    });
  for (const [name, kind] of [
    ["appointments.ics", "calendar"],
    ["tasks.ics", "vtodo"],
    ["mail", "apple-mail"],
    ["browser", "browser"],
    ["messages", "apple-messages"],
    ["memos", "apple-voice-memos"],
  ]) {
    cli(catalogPath, "source", "add", "--kind", kind, "--name", name, join(root, name));
  }
  // Use real audio probing and Segment alignment with deterministic speech spans.
  writeFileSync(
    join(home, "speech.cjs"),
    `console.log(JSON.stringify([
    { start_ms: 0, end_ms: 1000, text: "Opening remarks" },
    { start_ms: 2200, end_ms: 3800, text: "Malachite quartet" }
  ]))`,
  );
  const reports = JSON.parse(
    cli(catalogPath, "--json", "--speech-cmd", "node speech.cjs", "sync", "--segment-window-secs", "2"),
  );
  for (const report of reports) assert.deepEqual(report.errors, []);
  cli(remote, "source", "add", "--kind", "ics", join(root, "appointments.ics"));
  cli(remote, "source", "add", "--name", "mail", "--kind", "apple-mail", join(root, "mail"));
  cli(remote, "source", "add", "--name", "archive", join(root, "desk"));
  cli(remote, "source", "add", "--name", "recordings", "--kind", "apple-voice-memos", join(root, "memos"));
  cli(remote, "--speech-cmd", "node speech.cjs", "sync", "--segment-window-secs", "2");
  const peer = spawn(eidxPath, ["--catalog", remote, "peer", "serve", "--bind", "127.0.0.1:0"], {
    stdio: ["ignore", "ignore", "pipe"],
  });
  const closed = once(peer, "close");
  try {
    const lines = createInterface({ input: peer.stderr });
    const [line] = await once(lines, "line", { signal: AbortSignal.timeout(10000) });
    const address = line.match(/Serving read-only on (127\.0\.0\.1:\d+)/)?.[1];
    assert.ok(address, line);
    cli(catalogPath, "peer", "add", "desk", "http://" + address);
    const prefs = { eidxPath, catalogPath };
    assert.equal(sources.reminders, "Reminders");
    const tasks = await search(prefs, "Quartz", "reminders");
    assert.equal(tasks.matches.length, 1);
    const [task] = tasks.matches;
    assert.match(task.locator, /^reminders:\/\/[a-f0-9]+\/[a-f0-9]+$/);
    assert.equal(localPath(task), undefined);
    assert.ok((await peek(prefs, task)).excerpts.some((e) => e.text.includes("Priority: high")));
    assert.equal(sources.calendar, "Calendar");
    const events = await search(prefs, "Topaz", "calendar");
    assert.equal(events.matches.length, 1);
    const [event] = events.matches;
    assert.match(event.locator, /^calendar:\/\/[a-f0-9]+\/[a-f0-9]+$/);
    assert.equal(localPath(event), undefined);
    assert.ok((await peek(prefs, event)).excerpts.some((e) => e.text.includes("Portland")));
    const mail = await measure(t, "local search", () => search(prefs, "Amethyst", "apple-mail"));
    assert.equal(mail.matches.length, 1);
    const [letter] = mail.matches;
    assert.match(letter.locator, /^mail:\/\/[^/]+\/msg\/invoice\.eml$/);
    assert.equal(letter.source_name, "mail");
    const detail = await measure(t, "local Peek", () => peek(prefs, letter));
    assert.equal(detail.locator, letter.locator);
    assert.equal(detail.message_id, "<workshop-42@example.org>");
    assert.ok(detail.excerpts.some((e) => e.truncated && e.text.length === 1000 && e.text.includes("Amethyst")));
    // Verified outer-header Message-ID enables Open in Mail even when the Peek excerpt is truncated.
    assert.deepEqual(deepLink(letter, detail), {
      title: "Open in Mail",
      url: "message://%3Cworkshop-42%40example.org%3E",
      copyUrl: "message://%3Cworkshop-42%40example.org%3E",
    });
    const spoofedMail = await search(prefs, "Beryl", "apple-mail");
    assert.equal(spoofedMail.matches.length, 1);
    const [spoofLetter] = spoofedMail.matches;
    const spoofDetail = await peek(prefs, spoofLetter);
    assert.equal(spoofDetail.message_id, undefined);
    assert.equal(deepLink(spoofLetter, spoofDetail), undefined);
    const bySender = await search(prefs, "from:fern@example.org Amethyst");
    assert.equal(bySender.matches.length, 1);
    assert.equal(bySender.matches[0].locator, letter.locator);
    const web = await search(prefs, "Obsidian Handbook", "browser");
    assert.equal(web.matches.length, 1);
    const [bookmark] = web.matches;
    assert.deepEqual(deepLink(bookmark, await peek(prefs, bookmark)), {
      title: "Open URL in Browser",
      url: "https://docs.example.org/obsidian-handbook",
      copyUrl: "https://docs.example.org/obsidian-handbook",
    });
    // Truncated Browser Peek (long folder name exceeds 1,000 chars) must not emit a deep link.
    const longWeb = await search(prefs, "Ulexite Reference", "browser");
    assert.equal(longWeb.matches.length, 1);
    const longDetail = await peek(prefs, longWeb.matches[0]);
    assert.ok(longDetail.excerpts.some((e) => e.truncated));
    assert.equal(deepLink(longWeb.matches[0], longDetail), undefined);
    // Leading-dot inline format filter matches real local text files on the peer.
    const dotFormat = await search(prefs, "format:.txt Obsidian");
    assert.equal(dotFormat.matches.length, 1);
    assert.equal(dotFormat.matches[0].locator, bookmark.locator);
    const attachment = await search(prefs, "azurite", "apple-messages");
    assert.equal(attachment.matches.length, 1);
    const [image] = attachment.matches;
    assert.match(image.locator, /^messages:\/\/[^/]+\/attachment\/1\/1\/1$/);
    assert.equal(image.media_kind, "image");
    assert.ok((await peek(prefs, image)).excerpts.some((e) => e.text.includes("Field Team")));
    const memos = await search(prefs, "Malachite", "apple-voice-memos");
    assert.equal(memos.matches.length, 1);
    const [memo] = memos.matches;
    assert.match(memo.locator, /^voicememos:\/\/[^/]+\/[^/]+#2000-4000$/);
    assert.ok(memo.segment_id);
    const excerpt = await peek(prefs, memo);
    assert.equal(excerpt.segment.id, memo.segment_id);
    assert.equal(excerpt.segment.timestamp_locator, memo.locator);
    assert.equal(excerpt.transcript.text, "Malachite quartet");
    assert.deepEqual((await search(prefs, "Cinnabar")).matches, []);
    const federated = { ...prefs, enablePeers: true };
    const meetings = await search(federated, "meetings about Topaz");
    const remoteEvent = meetings.matches.find((match) => match.peer === "desk");
    assert.equal(remoteEvent.locator, "peer://desk/" + event.locator);
    assert.ok((await peek(federated, remoteEvent)).excerpts.some((e) => e.text.includes("Portland")));
    const results = await measure(t, "federated search", () => search(federated, "Cinnabar", "local"));
    assert.equal(results.confident, true);
    assert.deepEqual(results.peer_warnings, []);
    assert.equal(results.matches.length, 1);
    const [hit] = results.matches;
    assert.equal(hit.peer, "desk");
    assert.equal(hit.locator, "peer://desk/" + join(root, "desk/archive.txt"));
    assert.equal(localPath(hit), undefined);
    const preview = await measure(t, "remote Peek", () => peek(federated, hit));
    assert.equal(preview.locator, hit.locator);
    assert.ok(preview.excerpts.some((e) => e.text.includes("Cinnabar workshop plans")));
    const mixed = await search(federated, "Malachite", "apple-voice-memos");
    assert.equal(mixed.matches.length, 2);
    const moment = mixed.matches.find((match) => match.peer === "desk");
    assert.equal(moment.locator, "peer://desk/" + memo.locator);
    const remoteSegment = await peek(federated, moment);
    assert.equal(remoteSegment.segment.timestamp_locator, moment.locator);
    assert.equal(remoteSegment.transcript.text, "Malachite quartet");
    const federatedMail = await search(federated, "Amethyst", "apple-mail");
    const remoteMail = federatedMail.matches.find((match) => match.peer === "desk");
    assert.equal(remoteMail.locator, "peer://desk/" + letter.locator);
    const remoteMailDetail = await peek(federated, remoteMail);
    assert.equal(remoteMailDetail.message_id, "<workshop-42@example.org>");
    assert.equal(deepLink(remoteMail, remoteMailDetail), undefined);
    // Local config.toml (ADR 0035): Raycast inherits `catalog` when catalogPath is omitted, while
    // suppressing query_log and disabled visual/semantic/rerank model URLs cleanly.
    const cfgDir = join(home, ".config/everyindex");
    mkdirSync(cfgDir, { recursive: true });
    writeFileSync(
      join(cfgDir, "config.toml"),
      [
        `catalog = ${JSON.stringify(catalogPath)}`,
        "query_log = true",
        "visual = true",
        'visual_url = "http://127.0.0.1:1"',
        'semantic_url = "http://127.0.0.1:1"',
        'rerank_url = "http://127.0.0.1:1"',
      ].join("\n") + "\n",
      { mode: 0o600 },
    );
    const fromConfig = await search({ eidxPath }, "Amethyst", "apple-mail");
    assert.equal(fromConfig.matches.length, 1);
    assert.equal(fromConfig.matches[0].locator, letter.locator);
    const configPeek = await peek({ eidxPath }, letter);
    assert.equal(configPeek.locator, letter.locator);

    for (const catalog of [catalogPath, remote])
      assert.equal(existsSync(join(dirname(catalog), "query_log.jsonl")), false);
    assert.deepEqual(snapshot(root), before);
  } finally {
    peer.kill();
    await closed;
  }
});
