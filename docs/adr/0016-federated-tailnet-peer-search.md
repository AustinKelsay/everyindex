# Federated search and Peek over a Tailnet

**Status:** Accepted. Extends the opt-in Privacy boundary of ADR 0006 and the two-stage retrieval contract of ADR 0004.

An **Owner** can serve an existing **Catalog** and explicitly register it on another machine. Each machine indexes its own **Sources**. The caller sends text and filters to enabled peers in parallel with local retrieval, merges **Matches** by descending score, and routes a later **Peek** to one machine. No source file, reference image, embedding table, or Catalog is replicated. **Connectors** can still materialize temporary media on the serving machine for an ordinary bounded Peek (ADR 0002).

## Considered Options

- Replicating Catalogs would expose every indexed Interpretation and require coordinating Sync, schema upgrades, and machine-local identifiers.
- Discovering every machine on a Tailnet would disclose queries to machines the Owner had never selected. Explicit registration makes the recipient list inspectable.
- Forwarding MCP would also expose triage and optional logging. A dedicated one-hop HTTP interface keeps those operations local.

## Consequences

- The Owner trusts each registered machine with queries and filters, and each authorized caller with searchable data from the entire served Catalog. Repeated Peeks can page through stored text. Access is machine-wide. Restrict Tailscale access and use separate high-entropy bearer tokens. HTTP relies on Tailnet transport protection. Address validation alone cannot establish network identity.
- The listener accepts loopback and Tailscale addresses by default. The client accepts those addresses and valid MagicDNS names, checks DNS results at connection time, disables proxies and follows no redirects. Non-loopback serving requires a token by default. The separate overrides are `--allow-non-tailnet` for addressing and `--no-auth` for authentication.
- A mode-0600 `peers.json` beside the Catalog holds peer names, origins, enabled flags, optional credentials or environment variable names, and any explicit address override. A lock serializes atomic replacements. Trust and protect this directory like the Catalog itself. No SQLite migration is needed.
- The four routes are `GET /v1/health`, `GET /v1/status`, `POST /v1/search` and `POST /v1/peek`. Each data request opens the local Catalog read-only. Search uses its built-in retrieval and filters without starting model helpers. The server never forwards requests, logs queries, or runs triage. The wire limits follow MCP, including 50 Matches, 400 snippet characters, 4,000 characters per excerpt or transcript, and a 1,024-pixel keyframe.
- `peer://name/` prefixes an opaque locator. Preserve the slash on an absolute path and the full Segment suffix. Item and Segment IDs are scoped to a Catalog. The local Query log and marks cover local searches only, avoiding collisions between machines.
- Scores from different Catalogs can have different distributions. The merge uses raw scores, then local before remote, then peer name, retaining each machine's order on ties. Confidence is true if any responding Catalog is confident. A failed peer yields a warning and leaves the other results available.

## Amendments / Current State

The checksum-verified installer supports Apple Silicon macOS and glibc Linux on x86_64 and aarch64. After Sync, `eidx peer service install --generate-token` runs the same one-hop listener as a per-user LaunchAgent (`com.everyindex.peer`) or systemd unit (`everyindex-peer.service`). It resolves the Tailnet IPv4 at startup unless given an explicit bind. Login starts the service. Linux lingering can start the user manager at boot.

Only the token file path enters service configuration. The default `peer.token` beside the Catalog is generated atomically with mode 0600 and requires `--force` for rotation. A persistent service accepts `--no-auth` only on explicit loopback. `peer service print` previews the configuration, `status` checks the local manager, and `uninstall` retains credentials and the Catalog. Doctor checks local readiness without contacting peers.
