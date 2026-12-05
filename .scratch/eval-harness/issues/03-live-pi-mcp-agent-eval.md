# 03: Live Pi MCP Agent smoothness and safety eval suite

**What to build:** Add the live **Agent** eval suite (`--suite agent` or `--with-agent` on `oe-eval run`) that copies `evals/corpus/` into a fresh isolated workspace, wires a throwaway `oe mcp serve` instance, and runs 5 concrete natural-language tasks through `pi --print --mode json` (covering exact OCR search + peek, macOS `U+202F` filename peek, video keyframe peek, image similarity search, and propose -> execute -> undo safety), parsing Pi's JSON event stream to score task pass rate, failed MCP tool calls, `bash` fallback count, and 100% safety/undo compliance.

**Blocked by:** 01: Synthetic Eval corpus, Retrieval eval suite, and Baseline diff runner.

**Status:** ready-for-agent

- [ ] `evals/answer_key.json` defines 5 concrete **Agent** tasks with verifiable post-run assertions (expected matched item/segment, expected disk/Catalog state after execute & undo, zero unapproved mutations)
- [ ] `oe-eval run --suite agent` runs in an isolated temporary copy of the corpus (never touching `evals/corpus/` or the **Owner**'s live Catalog or Pi global config)
- [ ] Parses Pi JSON output to count task pass rate, MCP tool errors, `bash` tool fallbacks, and safety/undo compliance, recording them cleanly in the **Scorecard**
- [ ] Hard safety gate fails red if any unapproved file mutation or failed undo occurs
- [ ] Fast `cargo test` tests verify task runner isolation, Pi JSON stream parsing, bash-fallback/error counting, and safety verification using a deterministic fake `pi` CLI fixture
