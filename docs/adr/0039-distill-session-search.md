# ADR 0039 — Optional Distill session search

- **Status** Accepted
- **Date** 2026-12-28

## Decision

Present agent sessions as an optional query-time Source on the CLI and MCP surfaces. Distill remains responsible for the archive, interpretation, indexing, access checks, masking and read audit. An Owner chooses the actual reader for each process. An MCP server requires an explicit provider flag. No tool argument selects an identity. The peer server, Sync, the Catalog and the training-data pipeline remain independent.

Everyindex starts the configured executable directly. It asks for `search --format structured` schema 1 and opens one event with `read --format jsonl` schema 1, requesting all placeholders and project/home normalization in both cases. A generated summary is distinct from the content of an event. Each Peek verifies the session and revision against its locator after a new authorized read. Refusal or nonzero exit takes precedence over any bytes on stdout.

Save the narrowest available revision. Direct evidence uses Distill's masked event revision and the original position. Card-only evidence uses the current masked title, summary and outcome. Appending a turn leaves unchanged event evidence valid. A missing or different scoped revision requires a new search. Legacy locators and results without an event revision or card still require an unchanged session revision. A legacy link cannot establish the original event contents after the session changes.

[Protected local paths](0040-protected-local-paths.md) address the separate risk that a folder Source includes the same archive or a transcript export.

## Considered Options

- **Register a folder or materialize transcripts in the Catalog.** A second copy could outlive Distill's permissions or masking changes. Generic Sync, peers, Query logs and reranking would each need a separate archive policy.
- **Embed the Distill parser and index.** A shared release and dependency graph would burden single-product installations and duplicate the archive's read path.
- **Join only in a front end.** Each CLI and MCP consumer would have to implement the same handling for identity, stale evidence, warnings, filtering and ranking.
- **Query the installed executable.** This adds startup cost and a versioned wire contract. It lets one implementation serve both Everyindex entry points while each project ships and tests independently.

## Consequences

A session Match has a `distill://v1/` locator with a machine-qualified key, revision and optional event. No synthetic integer Item IDs enter the Catalog. This is a private reference, never a permission grant. Only the local CLI or an explicitly enabled MCP process can use it. Catalog candidates finish model ranking before the connector interleaves the two ordered lists. A named peer or an incompatible filter cannot trigger a session read. Mixed searches keep ordinary results on a session failure. The connector bypasses the Everyindex Query log for those searches and session Peeks.

This design keeps [read-only Sources](0011-everyindex-read-only-multimodal-index.md) and two-stage retrieval. The provider must reflect the actual recipient. A caller with direct access to the Owner's account can still run the underlying CLI. See the [setup and privacy guide](../distill.md).
