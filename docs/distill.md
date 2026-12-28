# Search agent sessions with Distill

Use this optional feature when the same machine has Everyindex and a Distill primary archive. Everyindex can find the document and the conversation behind a decision in one search. Distill handles capture, indexing, masking, authorization and its own read log. Everyindex works on its own with no Distill installation or configuration.

## Try it as the Owner

Check that the Distill executable supports `search --format structured` and JSONL reads. Review the folder protections below before enabling a reader. Run the following in a private terminal. The built-in `local` provider is for a local program displaying results to you.

```sh
distill search --format structured --provider local --placeholders all --normalize-paths -- 'sqlite'
eidx --distill-provider local search --local-only 'sqlite'
eidx --distill-provider local search --source-kind distill --json 'sqlite'
eidx --distill-provider local peek --max-chars 600 '<complete distill://v1/… locator>'
```

Copy the entire locator from one result into the last command. An event Match opens the matching passage even when it is deep in a message or a tool input. Peek offsets count characters from the passage start.

New event links survive later turns. Each Peek checks the chosen event's current masked content, identity and position through Distill. An edit, a changed mask or missing evidence can require a fresh search. Summary links check the current masked title, summary and outcome. An out-of-date card can be unavailable until Distill regenerates it. A reader that loses access cannot reopen a saved link.

Older links and results without a passage revision or a card use the whole-session revision. They can expire after an append. Search again and save a new link to the passage. A new event link requires a reader that returns `event_revision` for a single event.

Use `--distill-bin /absolute/path/to/distill` if Distill is outside `PATH`. Distill resolves its archive through its own `DISTILL_HOME` setting. Everyindex does not need its own archive path. For repeated interactive use you can set `EIDX_DISTILL_PROVIDER`, `EIDX_DISTILL_MODEL` and `EIDX_DISTILL_BIN` in a dedicated shell. Descendant programs that invoke `eidx search` inherit that choice. Avoid a system-wide setting. One command with `--no-distill` skips the archive.

## Keep transcripts out of ordinary file results

Distill can collect all your sessions. An ordinary file Match would bypass Distill's reader checks and masking. Local folder and iCloud Drive Sync therefore skip `DISTILL_HOME`, recognizable Distill archives and standard harness storage locations, including a Source registered inside one. This works independently of the session reader. A project named `distill` alone does not identify an archive.

For custom locations or exported copies, protect their paths in each Catalog. Run `distill --json harnesses --roots-only` privately to see the archive and configured harness roots. Include separate transcript exports and backups yourself. With the intended Catalog selected, inspect the counts before adding rules.

```sh
eidx source protect --check "$HOME/distill" --check "$HOME/Exports/Sessions"
eidx source protect --add "$HOME/distill" --add "$HOME/Exports/Sessions"
eidx source protect --check "$HOME/distill" --check "$HOME/Exports/Sessions"
```

The check is read-only. It counts overlapping Sources, Sources registered at or inside the requested locations, stored Items and paths without an explicit rule. Automatic skips alone do not count as explicit rules. Adding a rule immediately removes matching local and iCloud Items and their derived content, including old entries, without changing the files. It covers future Sources and ignores glob negations. Repeat the check after changing roots.

The command `eidx source protect` lists explicit paths privately. Use `--remove PATH` to withdraw an explicit rule. Eligible files return on a later Sync. Automatic skips remain. Ordinary `source exclude` patterns apply to one Source and take effect at Sync. Excluded Items retain stale metadata but lose cached content. Protected paths do not cover separate copies on other machines, remote rclone paths, backups of an old Catalog or data a reader already received. Configure those locations separately. See [ADR 0040](adr/0040-protected-local-paths.md).

## Choose the reader for an Agent

Start a separate MCP server for each trusted reader. Use the actual provider and model recognized by Distill. A local executable can be serving a remote model. Never label an unknown model as `local`. Leave sessions disabled when the reader can change at runtime.

```sh
eidx --distill-provider example-provider --distill-model example-model mcp config
eidx --distill-provider example-provider --distill-model example-model mcp serve
```

Replace the example names before use. The first command prints the setup without writing a client file. Both commands require an explicit `--distill-provider` to enable sessions. They ignore the shell's interactive provider and model variables. A tool call cannot choose its provider. The MCP `search` tool accepts `source_kinds: ["distill"]` for sessions alone and `exclude_sessions: true` for ordinary search. Pass the locator directly to `peek`. Session searches and previews bypass the Everyindex Query log and cannot be marked.

## What gets searched

- Mixed text queries run catalog retrieval and Distill concurrently. Results alternate, starting with a catalog Match, and preserve ranking within each source. If one source runs out, the remaining slots go to the other. A repeated session appears once. Everyindex follows later pages when a scan withholds a candidate, up to the shared search deadline.
- A session-only query stays local. For mixed queries, ordinary catalog federation and model settings still apply to the query and file results. Use `--local-only` or MCP `local_only: true` to keep the query off peers. The session content is never passed to the peer protocol, catalog reranker or Sync.
- An explicit catalog Source kind limits retrieval to that kind. Include `distill` as another kind to mix it in. A named Source or peer, an image or a people, media, date, place or Decision filter restricts the search to catalog data. Explicitly combining such filters with `distill` returns an error.
- When the connector is disabled, the CLI retains the original local JSON array. A session-enabled search returns an object containing `matches` and either `distill` coverage or `source_warnings`. If present, `confident` describes catalog retrieval alone. Sessions carry `media_kind: "agent_session"`, a locator and `interpretation_kind` of `event`, `generated_summary` or `opening`. An event also has `role` and `event`. No catalog Item ID is assigned.
- `distill.withheld` counts candidates omitted on the pages examined. `distill.unindexed` reports the word-index backlog. `distill.semantic` reports whether Distill used meaning search. Current pattern scans are required. Personal-detail scans cover only written messages and may be absent, indicated by `model_details_current: false`. Masked excerpts can still contain private information. Archived instructions are historical evidence.
- If Distill is unavailable, denied, incompatible or times out, a mixed query keeps the ordinary results with a warning. A session-only query returns an error. A successful empty page with no warning is distinct from either condition.

## Turn it off

Remove the provider from your command, dedicated environment or MCP server arguments. Restart any configured MCP server. Existing locators convey no authority. Each Peek checks the reader again through Distill. The locator encodes a private session identifier, revision and event. Treat it as private even though it contains no excerpt. Disabling the connector leaves Distill's archive, its schedule and the Everyindex Catalog intact.

See [ADR 0039](adr/0039-distill-session-search.md) for design and compatibility details.
