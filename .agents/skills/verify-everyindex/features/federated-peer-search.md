# Federated Tailnet peer search and Peek

Federated peer search lets an Owner serve a local **Catalog** read-only over HTTP (`eidx peer serve`), register that machine on another Catalog (`eidx peer add`), check peer reachability (`eidx peer status`), search across local and remote Catalogs together (`eidx search`), and inspect remote Matches with `eidx peek 'peer://<name>/<locator>'`.

## Sub-features

- `peer-serve-health-and-auth` serves `/v1/health` and `/v1/status` read-only with Bearer token authentication and rejects missing/wrong tokens with HTTP `401 Unauthorized`.
- `peer-register-and-status` registers a peer via `--token-env` (never storing the raw secret in `peers.json`), lists it without credentials, and probes it via `eidx peer status --json`.
- `peer-federated-search` merges local and peer Matches in federated JSON shape (`matches`, `confident`, `peer_warnings`) and honors `--peer <name>` and `--local-only`.
- `peer-remote-peek` fetches a bounded excerpt over `peer://<name>/<locator>` from the named peer.
- `peer-remove` unregisters the peer cleanly without altering its Catalog.

## How to get to it (user POV)

- Run `eidx peer serve --bind <ip>:<port> --token-file <PATH> --name <NAME>` on the serving machine.
- Run `eidx peer add <NAME> <URL> --token-env <ENV_VAR>`, `eidx peer list`, and `eidx peer status` on the caller.
- Run `eidx search "<query>" [--peer <NAME> | --local-only] [--json]` and `eidx peek "peer://<NAME>/<locator>" [--json]` on the caller.
- Run `eidx peer remove <NAME>` to disconnect.

## Driving it with verify-eidx.sh

Preconditions:

- Baseline run is initialized and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor --run-dir "$RUN_DIR"` reports `ok: true`.
- Start a dedicated loopback peer serving `$RUN_DIR/catalog.sqlite` via `peer-start`, and use a second disposable caller run directory (`$CALLER_DIR`) so local vs remote Matches are unambiguous.

- **Start loopback peer and verify doctor.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh peer-start --run-dir "$RUN_DIR" --name verify_peer`, then `.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/federated-peer-search/peer-doctor.json"`. `doctor` exits `0` with `peer.health.ok == true` and `peer.health.read_only == true`.
- **Confirm unauthorized rejection.** Source `$RUN_DIR/peer.env` and probe `/v1/health` without a token: `curl -sS -o /dev/null -w "%{http_code}\n" "$PEER_URL/v1/health" | tee "$EVIDENCE_DIR/federated-peer-search/unauth-status.txt"`. Output is `401`.
- **Register peer on a caller Catalog.** Create a fresh empty caller catalog `$RUN_DIR/caller.sqlite`, export `VERIFY_PEER_TOKEN="$(cat "$PEER_TOKEN_FILE")"`, and run `EIDX_CATALOG="$RUN_DIR/caller.sqlite" "$EIDX_BIN" peer add verify_peer "$PEER_URL" --token-env VERIFY_PEER_TOKEN`, then `EIDX_CATALOG="$RUN_DIR/caller.sqlite" "$EIDX_BIN" peer list --json > "$EVIDENCE_DIR/federated-peer-search/peer-list.json"` and `EIDX_CATALOG="$RUN_DIR/caller.sqlite" "$EIDX_BIN" peer status --json > "$EVIDENCE_DIR/federated-peer-search/peer-status.json"`. `peer list` shows `token_stored: false` and `token_env: "VERIFY_PEER_TOKEN"`; `peer status` shows `status.active_items >= 25`.
- **Run federated search and `--local-only` comparison.** Run `EIDX_CATALOG="$RUN_DIR/caller.sqlite" EIDX_SEMANTIC=0 EIDX_RERANK=0 "$EIDX_BIN" search "canary postmortem" --peer verify_peer --json > "$EVIDENCE_DIR/federated-peer-search/search-peer.json"` and `EIDX_CATALOG="$RUN_DIR/caller.sqlite" EIDX_SEMANTIC=0 EIDX_RERANK=0 "$EIDX_BIN" search "canary postmortem" --local-only --json > "$EVIDENCE_DIR/federated-peer-search/search-local-only.json"`. Federated output is an object containing `matches` with a `peer://verify_peer//...q4_canary_postmortem.pdf` locator and empty `peer_warnings`; `--local-only` returns `[]`.
- **Remote Peek over `peer://` locator.** Extract the exact `locator` from `search-peer.json` (preserving both slashes after `peer://verify_peer/` before the absolute path) and run `EIDX_CATALOG="$RUN_DIR/caller.sqlite" "$EIDX_BIN" peek "<peer_locator>" --max-chars 160 --json > "$EVIDENCE_DIR/federated-peer-search/peer-peek.json"`. Exit code `0` and stdout JSON contain the bounded excerpt from `q4_canary_postmortem.pdf`.
- **Remove peer and stop server.** Run `EIDX_CATALOG="$RUN_DIR/caller.sqlite" "$EIDX_BIN" peer remove verify_peer`, then `.agents/skills/verify-everyindex/scripts/verify-eidx.sh peer-stop --run-dir "$RUN_DIR"` and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh check-readonly --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/federated-peer-search/readonly.json"`. Peer process exits cleanly and `readonly.json` reports `"ok": true`.

## Gotchas

- Loopback (`127.0.0.1`) is allowed by `eidx peer serve` and `eidx peer add` without `--allow-non-tailnet`, so local verification needs no live Tailscale node.
- Peer locators keep the absolute path's leading slash, producing **two slashes** after the peer name (`peer://verify_peer//tmp/...`). Stripping one slash makes remote `eidx peek` fail to find the Item.
- Federated `eidx search --json` returns an object (`{"matches": [...], "confident": ..., "peer_warnings": [...]}`), whereas `--local-only` (or a Catalog with zero enabled peers) returns a plain JSON array (`[...]`).
- Always run `peer-stop` or `cleanup` even if a mid-recipe assertion fails so no background `eidx peer serve` listener stays bound.
