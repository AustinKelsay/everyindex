import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, writeFileSync, readFileSync, rmSync, realpathSync } from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { setTimeout as pause } from "node:timers/promises";
import { buildSync } from "esbuild";
import { act, createElement } from "react";
import { create } from "react-test-renderer";

// Run the actual TSX and React effects, substituting only the Raycast host.
function command(prefs, actions) {
  const host = (name) => (props) =>
    createElement(name, props, props.children, props.actions, props.searchBarAccessory);
  const api = {
    getPreferenceValues: () => prefs,
    Icon: {},
    Toast: { Style: { Failure: "failure" } },
    showToast: (toast) => actions.push(toast.style),
    open: (path) => actions.push(["open", path]),
    showInFinder: (path) => actions.push(["reveal", path]),
    List: Object.assign(host("List"), {
      EmptyView: "Empty",
      Section: "Section",
      Item: host("Item"),
      Dropdown: Object.assign(host("Dropdown"), { Item: "Option" }),
    }),
    ActionPanel: "Actions",
    Action: Object.assign(host("Action"), { Push: "Push", CopyToClipboard: "Copy" }),
    Detail: host("Detail"),
  };
  const bundle = buildSync({
    entryPoints: ["src/search.tsx"],
    bundle: true,
    platform: "node",
    format: "cjs",
    packages: "external",
    write: false,
  });
  const module = {};
  const require = createRequire(import.meta.url);
  new Function("require", "module", bundle.outputFiles[0].text)(
    (id) => (id === "@raycast/api" ? api : require(id)),
    module,
  );
  return module.exports.default;
}

async function until(check) {
  for (let i = 0; i < 150; i++) {
    await act(() => pause(20));
    if (check()) return;
  }
  assert.fail("command failed to settle");
}

test("typeahead shows the peer and warning without a Peek until Inspect, and guards file actions", async (t) => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "command-")));
  const eidxPath = join(dir, "eidx");
  const locator = "peer://desk//demo/memo.m4a#0-2000";
  const file = join(dir, "memo.m4a");
  writeFileSync(file, "synthetic");
  const item = { locator, source_name: "Recordings", relative_path: "memo.m4a", media_kind: "audio", item_id: 1 };
  const match = {
    ...item,
    peer: "desk",
    segment_id: 7,
    start_ms: 0,
    end_ms: 2000,
    interpretation_kind: "transcript",
    score: 1,
    snippet: "Rehearsal",
  };
  const response = {
    matches: [match, { ...match, locator: file, peer: undefined, segment_id: null, item_id: 2 }],
    confident: false,
    peer_warnings: [{ peer: "studio", message: "timed out" }],
  };
  const detail = { ...item, status: "active", size_bytes: 10, modified_ms: 0, excerpts: [] };
  writeFileSync(
    eidxPath,
    `#!${process.execPath}
    require("node:fs").appendFileSync(__dirname + "/log", process.argv.slice(2).join(" ") + "\\n");
    console.log(JSON.stringify(process.argv.includes("search") ? ${JSON.stringify(response)} : ${JSON.stringify(detail)}));
  `,
    { mode: 0o755 },
  );
  const actions = [];
  const Search = command({ eidxPath, enablePeers: true }, actions);
  let tree;
  t.after(async () => {
    await act(() => tree.unmount());
    rmSync(dir, { recursive: true, force: true });
  });
  await act(() => {
    tree = create(createElement(Search));
  });
  const list = () => tree.root.findByType("List");
  const log = () => readFileSync(join(dir, "log"), "utf8").trim().split("\n");
  assert.deepEqual(
    tree.root.findAllByType("Option").map((o) => o.props.title),
    ["All", "Mail", "Messages", "Notes", "Voice Memos", "Photos", "Browser", "Calendar", "Reminders", "Contacts", "Local"],
  );
  await act(() => tree.root.findByType("Dropdown").props.onChange("apple-voice-memos"));
  await act(() => list().props.onSearchTextChange("reh"));
  await act(() => list().props.onSearchTextChange("rehearsal"));
  await until(() => tree.root.findAllByType("Item").length === 2 && !list().props.isLoading);
  const [remote, local] = tree.root.findAllByType("Item");
  assert.equal(remote.findByType("Copy").props.content, locator);
  assert.equal(remote.findAllByType("Action").length, 0);
  const section = tree.root.findByType("Section").props;
  assert.match(section.title, /closest/i);
  assert.match(section.subtitle, /studio.*timed out/);
  const summary = JSON.stringify(remote.props.accessories);
  for (const label of ["Recordings", "desk", "audio", "0:00–0:02"]) assert.ok(summary.includes(label), label);
  if (process.platform === "darwin") {
    await until(() => local.findAllByType("Action").length === 2);
    const [reveal, open] = local.findAllByType("Action");
    assert.deepEqual([reveal.props.title, open.props.title], ["Reveal in Finder", "Open"]);
    assert.deepEqual(actions, []);
    await act(() => reveal.props.onAction());
    rmSync(file);
    await act(() => open.props.onAction());
    assert.deepEqual(actions, [["reveal", file], "failure"]);
    assert.equal(local.findAllByType("Action").length, 0);
  }
  assert.deepEqual(log(), ["--json --no-visual search --source-kind apple-voice-memos -- rehearsal"]);
  const target = remote.findByType("Push").props.target;
  await act(() => tree.update(target));
  await until(() => !tree.root.findByType("Detail").props.isLoading);
  assert.deepEqual(log(), [
    "--json --no-visual search --source-kind apple-voice-memos -- rehearsal",
    "--json --no-visual peek --max-chars 1000 --transcript --segment 7 -- " + locator,
  ]);
  const copyActions = tree.root.findAllByType("Copy").map((c) => [c.props.title, c.props.content]);
  assert.deepEqual(copyActions, [
    ["Copy Locator", locator],
    ["Copy Timestamp (0:00)", "0:00"],
  ]);
});

test("inline filters appear in section subtitle, Browser Peek exposes verified URL, and whole-item audio omits Copy Timestamp", async (t) => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const dir = realpathSync(mkdtempSync(join(tmpdir(), "command-links-")));
  const eidxPath = join(dir, "eidx");
  const docsUrl = "https://docs.rs/everyindex";
  const browserItem = {
    item_id: 10,
    locator: `browser://abc/${createHash("sha256").update(docsUrl).digest("hex")}`,
    source_name: "firefox",
    relative_path: "Engineering/Docs.txt",
    media_kind: "text",
  };
  const wholeAudioItem = {
    item_id: 11,
    locator: "voicememos://abc/memo-1",
    source_name: "memos",
    relative_path: "memo.m4a",
    media_kind: "audio",
  };
  const mailItem = {
    item_id: 12,
    locator: "mail://abc/msg/invoice.eml",
    source_name: "mail",
    relative_path: "INBOX/invoice.eml",
    media_kind: "text",
  };
  const mailUrl = "message://%3Cworkshop-42%40example.org%3E";
  const searchResp = [
    { ...browserItem, segment_id: null, interpretation_kind: "text", score: 3, snippet: "Docs" },
    { ...mailItem, segment_id: null, interpretation_kind: "text", score: 2, snippet: "Invoice" },
    { ...wholeAudioItem, segment_id: null, interpretation_kind: "metadata", score: 1, snippet: "Memo" },
  ];
  const browserDetail = {
    ...browserItem,
    status: "active",
    size_bytes: 64,
    modified_ms: 0,
    excerpts: [
      {
        interpreter_name: "plain_text",
        interpreter_version: "1.0",
        kind: "text",
        text: `Title: Docs\nURL: ${docsUrl}\nDomain: docs.rs\n`,
        offset: 0,
        total_chars: 64,
        truncated: false,
      },
    ],
  };
  const mailDetail = {
    ...mailItem,
    status: "active",
    size_bytes: 2048,
    modified_ms: 0,
    message_id: "<workshop-42@example.org>",
    excerpts: [
      {
        interpreter_name: "plain_text",
        interpreter_version: "1.0",
        kind: "text",
        text: "Mailbox: INBOX\nSubject: Workshop\n\nTruncated body...",
        offset: 0,
        total_chars: 2048,
        truncated: true,
      },
    ],
  };
  const wholeAudioDetail = {
    ...wholeAudioItem,
    status: "active",
    size_bytes: 128,
    modified_ms: 0,
    excerpts: [],
    transcript: {
      interpreter_name: "speech",
      interpreter_version: "1.0",
      text: "Whole recording transcript",
      start_ms: 2200,
      end_ms: 3800,
      offset: 0,
      total_chars: 26,
      truncated: false,
    },
  };
  writeFileSync(
    eidxPath,
    `#!${process.execPath}
    const args = process.argv.slice(2);
    if (args.includes("search")) {
      console.log(JSON.stringify(${JSON.stringify(searchResp)}));
    } else if (args.at(-1).startsWith("browser://")) {
      console.log(JSON.stringify(${JSON.stringify(browserDetail)}));
    } else if (args.at(-1).startsWith("mail://")) {
      console.log(JSON.stringify(${JSON.stringify(mailDetail)}));
    } else {
      console.log(JSON.stringify(${JSON.stringify(wholeAudioDetail)}));
    }
  `,
    { mode: 0o755 },
  );
  const actions = [];
  const Search = command({ eidxPath }, actions);
  let tree;
  t.after(async () => {
    await act(() => tree.unmount());
    rmSync(dir, { recursive: true, force: true });
  });
  await act(() => {
    tree = create(createElement(Search));
  });
  await act(() => tree.root.findByType("List").props.onSearchTextChange("from:fern format:.txt docs"));
  await until(() => tree.root.findAllByType("Item").length === 3 && !tree.root.findByType("List").props.isLoading);
  assert.equal(tree.root.findByType("Section").props.subtitle, "from: fern · format: txt");

  const [browserRow, mailRow, audioRow] = tree.root.findAllByType("Item");
  // Mail deep link waits for explicit Peek provenance and does not appear on the List row.
  assert.equal(mailRow.findAllByType("Action").length, 0);
  const browserTarget = browserRow.findByType("Push").props.target;
  const mailTarget = mailRow.findByType("Push").props.target;
  const audioTarget = audioRow.findByType("Push").props.target;
  await act(() => tree.update(browserTarget));
  await until(() => !tree.root.findByType("Detail").props.isLoading);
  const browserOpen = tree.root.findByType("Action");
  assert.equal(browserOpen.props.title, "Open URL in Browser");
  await act(() => browserOpen.props.onAction());
  assert.ok(
    tree.root.findAllByType("Copy").some((c) => c.props.title === "Copy URL" && c.props.content === docsUrl),
  );

  await act(() => tree.update(mailTarget));
  await until(() => !tree.root.findByType("Detail").props.isLoading);
  const mailOpen = tree.root.findByType("Action");
  assert.equal(mailOpen.props.title, "Open in Mail");
  await act(() => mailOpen.props.onAction());
  assert.ok(
    tree.root.findAllByType("Copy").some((c) => c.props.title === "Copy URL" && c.props.content === mailUrl),
  );

  // Whole-item audio Peek (segment_id: null) must not show Copy Timestamp from aggregate transcript.start_ms.
  await act(() => tree.update(audioTarget));
  await until(() => !tree.root.findByType("Detail").props.isLoading);
  assert.deepEqual(
    tree.root.findAllByType("Copy").map((c) => c.props.title),
    ["Copy Locator"],
  );
  assert.deepEqual(actions, [
    ["open", docsUrl],
    ["open", mailUrl],
  ]);
});
