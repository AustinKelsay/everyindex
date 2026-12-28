# Search agent sessions with Distill

Use this optional feature when the same machine has Everyindex and a Distill primary archive. Everyindex can find the document and the conversation behind a decision in one search. Distill handles capture, indexing, masking, authorization and its own read log. Everyindex works on its own with no Distill installation or configuration.

## Try it as the Owner

Check that the Distill executable supports `search --format structured` and reads with a `revision`. Run the following in a private terminal. The built-in `local` provider is for a local program displaying results to you.

```sh
distill search --format structured --provider local --placeholders all --normalize-paths -- 'sqlite'
eidx --distill-provider local search --local-only 'sqlite'
eidx --distill-provider local search --source-kind distill --json 'sqlite'
eidx --distill-provider local peek --max-chars 600 '<complete distill://v1/… locator>'
```

Copy the entire locator from one result into the last command. An event Match opens the matching passage in that event, even when it is deep in a message or a tool input. Peek offsets count characters from the passage start. A Match based on a generated card opens the summary. If the session changed, search again. The old locator will not silently open a different exchange.

Use `--distill-bin /absolute/path/to/distill` if Distill is outside `PATH`. Distill resolves its archive through its own `DISTILL_HOME` setting. Everyindex does not need its own archive path. For repeated interactive use you can set `EIDX_DISTILL_PROVIDER`, `EIDX_DISTILL_MODEL` and `EIDX_DISTILL_BIN` in a dedicated shell. Descendant programs that invoke `eidx search` inherit that choice. Avoid a system-wide setting. One command with `--no-distill` skips the archive.

Do not run `eidx source add` on the Distill archive. That command registers an ordinary folder for Sync. Review overlapping folder Sources, including harness logs, exports and backup copies. For an existing Source called `home` whose root is your home directory, the following are example exclusions for the default layout. Adapt them to the actual roots, then Sync.

```sh
eidx source exclude home --add 'distill/' --add '.claude/' --add '.codex/'
eidx sync --source home
```

Also check other Sources that point directly inside those folders. A folder exclusion affects that Source alone. It cannot erase earlier copies in backups or repair other catalogs.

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
