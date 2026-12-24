# 06. Tailnet Peers & Directory Integration

[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **Federation** · `eidx 0.9.0`

Keep every machine indexing its own Catalog locally, query peers in parallel over Tailscale without a cloud index, and feed Directory strictly observed read-only facts and card suggestions completely offline.

## 1. Discover, serve, and search trusted Tailnet peers

![eidx peer discover lists simulated Tailnet hosts, federated search returns local and desk matches together, remote peek fetches bounded text, and offline peers degrade cleanly.](../annotated/17-tailnet-peers.png)

Run `eidx peer service install --name desk --generate-token` on the host (macOS `launchd` or Linux `systemd --user`), transfer the token securely to an environment variable on the caller, and discover online Tailnet hosts locally with `eidx peer discover --online-only` (zero network probes unless `--check` is passed).

Caller queries embed once and fan out in parallel. Remote Matches carry `peer://<name>/<locator>`, `eidx peek` fetches bounded excerpts directly from that peer, and sleeping peers degrade cleanly to a warning while local Matches still return.

- **Scope control:** Use `--peer desk` for one machine or `--local-only` (`EIDX_LOCAL_ONLY=1`) to skip peers.
- **Privacy boundary:** Reference image bytes stay on the caller; peers receive queries, filters, and optional query embeddings. Serving shares the entire served Catalog (including Contacts).

```bash
# Host
eidx peer service install --name desk --generate-token
# Caller
eidx peer discover --online-only
eidx peer add desk http://100.64.0.2:7742 --token-env EIDX_PEER_DESK_TOKEN
eidx peer status
eidx --no-semantic --no-rerank search "ledger 7742" --max-snippet-chars 72 --limit 3
```

## 2. Directory live overlays, isolated financials.sqlite & card suggestions

![eidx directory overlay reads general and isolated financials.sqlite Catalogs completely offline, while eidx directory suggest emits compact inbox suggestions.](../annotated/18-directory-overlay-suggest.png)

`eidx directory overlay` opens SQLite in read-only mode (no network calls, no Executor spawns, no Catalog creation) and emits observed card facts (`Synced`, `Stale`, or `Offline`) keyed by card ID from `~/.config/everyindex/directory-cards.json`.

Any card entry can specify `"catalog": "~/.local/share/everyindex/financials.sqlite"` so sensitive financial Sources (Plaid, watch-only wallets) stay completely excluded from `eidx mcp serve` and Tailnet peers while still appearing in your local Directory overlay. `eidx directory suggest` scans for newly indexed skills, repos, accounts, or opt-in sources not yet in Directory (`--format inbox`, `directory-v1`, or `json`).

- **Hard boundary:** Everyindex emits observed facts and optional read-only `executorRef` only; it never mutates Directory inventory files.
- **Honest freshness:** Stale or removed Items clear cached facts so outdated balances are never served.

```bash
eidx --catalog ~/Demo/financials.sqlite source add --kind executor map/plaid-accounts --name plaid-accounts
eidx --catalog ~/Demo/financials.sqlite sync --source plaid-accounts --json
eidx directory overlay
eidx directory suggest --inventory ~/Demo/inventory.json --format inbox
eidx directory suggest --inventory ~/Demo/inventory.json --format directory-v1
```

## Federation & Directory commands

| Command | Behavior |
| --- | --- |
| `eidx peer discover [--online-only] [--check]` | Reads local `tailscale status --json`; only `--check` probes `/v1/health` |
| `eidx peer service print|install|status|uninstall` | Manages persistent read-only peer server via `launchd` or `systemd --user` |
| `eidx peer add|list|status|remove` | Manages trusted peer registrations in `peers.json` (mode 0600) |
| `eidx directory overlay [--map PATH] [--stale-after-secs N]` | Read-only observed facts JSON across default and per-card private Catalogs |
| `eidx directory suggest --inventory PATH --format inbox|directory-v1|json` | Read-only discovery of unbound skills, repos, accounts, and opt-in sources |
