import assert from "node:assert/strict";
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
  assert.deepEqual(log(), ["--json search --source-kind apple-voice-memos -- rehearsal"]);
  const target = remote.findByType("Push").props.target;
  await act(() => tree.update(target));
  await until(() => !tree.root.findByType("Detail").props.isLoading);
  assert.deepEqual(log(), [
    "--json search --source-kind apple-voice-memos -- rehearsal",
    "--json peek --max-chars 1000 --transcript --segment 7 -- " + locator,
  ]);
});
