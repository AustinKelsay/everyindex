# Opt-in, local-only query log

Everyindex can record the **Owner**'s real searches so future evals use real usage instead of synthetic queries (ADR 0013). It is **off by default**. The Owner turns it on with `--query-log` or `EIDX_QUERY_LOG=1`; `eidx mcp setup` forwards `--query-log` into the MCP client config when it was set, and prints a note when the opt-in came from `EIDX_QUERY_LOG` rather than the flag. `run_eval.py` sets `EIDX_QUERY_LOG=0` for the servers it starts, so eval searches are never logged.

When on, each `search` and `peek`, from the CLI and from `eidx mcp serve`, appends one JSON line to `query_log.jsonl` in the same directory as the **Catalog** file. The file is created with mode `0600`, and an existing one with looser permissions is tightened. A symlink at the log path is refused, never followed.

- A `search` line holds a timestamp, the surface (`cli` or `mcp`), the query text, the filters (Source name, media filter, Decision filters, limit), the `semantic` and `rerank` flags in effect, the `confident` flag, and the returned results as `[item_id, segment_id, rank]` triples. A reference-image search records only that it was an image search, never the path.
- A `peek` line holds a timestamp, the surface, the `item_id`, and the `segment_id` when the peek was of a **Segment**. A peek after a search is the implicit "this was the one" signal.
- Never written: snippets, OCR text, transcripts, file contents, locators, relative paths, or filenames. Results are ids only, so the log is only meaningful beside its own Catalog.
- The log is local and nothing reads it but the Owner's own tools. It is never sent anywhere, and no Interface exposes it to an **Agent**.
- A write failure never fails a search or peek: the line is dropped, with at most one stderr note per process, and the note never echoes a query.
- `eidx doctor` reports whether the log is on and its size, and notes an old log left on disk while off. `eidx query-log clear` deletes it, whether or not logging is on. Deleting the file by hand works too.
- `evals/hillclimb/from_query_log.py` turns a search followed within ten minutes by a peek of one of its results into known-item queries in the `queries.json` schema (`queries_real.json`), for the private hill climb.

## Considered Options

- **Log by default:** real-usage evals would accrue without effort, but an Owner who never asked would be accumulating a record of everything they searched for. Rejected; consent has to be explicit and revocable.
- **Log snippets or paths too:** a log would then be self-contained, and enough to rebuild an Answer key without the Catalog. It would also be a second, unprotected copy of the Owner's file contents. Rejected; ids resolve through the Catalog, which already holds that data under the same protection (ADR 0002, ADR 0006).
- **Store the log inside the Catalog (SQLite):** one file to protect and back up, but every search would then write to the Catalog, which sync, `watch`, and a read-only `mcp serve` all open, and a failed write could not be ignored cheaply. Rejected for a separate append-only file.
- **Hash the query text:** safer at rest, but it makes the log useless for the one thing it exists for, an eval whose queries are the Owner's real words. Rejected; the file's privacy rests on opt-in, local-only, mode `0600`, and `clear`.

## Consequences

- This is a deliberate narrow exception to "the Catalog is the only thing Everyindex writes" (ADR 0011, `AGENTS.md`). It is still strictly read-only toward every **Source**: the log lives beside the Catalog, never beside an **Item**.
- The log holds the Owner's real query text, which is private data (ADR 0006, ADR 0010). It never enters git. `from_query_log.py` refuses an output path inside the repo and prints counts only; its output belongs under the private `$H` directory like `queries.json`.
- Searching with the log on adds one small file append per request. Concurrent processes (`mcp serve` beside the CLI) append whole lines, each in one write.
- Item ids go stale if a Catalog is rebuilt from scratch. The eval script skips ids it cannot resolve to an active Item and reports their count.
- Same-text queries cannot say which result was "the one" when several were peeked; the script merges them into one query with several expected locators, and ranks by the first match of any.

## Amendments / Current State

- **2026-12-09, `eidx mark`.** A peek is only an implicit signal, and a search with no right answer leaves no trace. `eidx mark <n>` says Match _n_ of the most recent logged search was the right one; `eidx mark none` says nothing in it was. It needs the log on, and it targets the latest `search` line whichever surface wrote it (`cli` or `mcp`).
  - A `mark` line is `{"v":1,"event":"mark","ts_ms":…,"surface":"cli","search_ts_ms":…,"rank":n|null,"item_id":…|null,"segment_id":…|null}`. `search_ts_ms` names the search, and `item_id` and `segment_id` are copied from that search's result at rank _n_ (all three null for `none`). Ids only: no query text, path, or snippet, in the line or in any error. It goes through the same append path as the other events (mode `0600`, symlink refused).
  - Errors exit non-zero: log off (the message says to use `--query-log` or `EIDX_QUERY_LOG=1`), no logged search yet, _n_ below 1, and _n_ beyond the search's Match count (the message gives the count). Unlike a search or peek, a mark the **Owner** asked for is not dropped silently: if the line cannot be written, the command fails.
  - With the log on, plain `eidx search` output numbers each Match (`1.`, `2.`, …) and prints one stderr hint, `right one? eidx mark <n>  |  nothing right? eidx mark none`. With the log off, and for `--json` either way, output is unchanged.
  - **MCP `mark` tool.** An Agent can record the same mark. `eidx mcp serve` lists a `mark` tool (input `{"rank": n}` or `{"none": true}`, exactly one) only when it has a query log, and then adds one sentence about it to `search`'s description; a server without a log lists neither, and calling `mark` anyway is a tool error that says how to turn the log on. The `mark` line is the same, with `surface` `mcp`, and the result is the same record `eidx --json mark` prints. Its errors (log off, no logged search, rank out of range, write failure) are tool errors with no query text or path. It returns ids the Agent already holds and no tool reads the log back.
  - `from_query_log.py` treats a rank mark as that search's target, beating any peek and ignoring the time window, and the last mark on a search wins. A `none` mark is counted in `misses`, makes no query, and also disables peek pairing for that search.
