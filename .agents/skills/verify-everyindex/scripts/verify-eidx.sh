#!/usr/bin/env bash
set -euo pipefail

# Everyindex (eidx) verification harness helper.
# Manages isolated Catalog runs, read-only doctor checks, CLI/MCP/Peer driving,
# ADR 0011 source-immutability verification, and PID-scoped cleanup.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../../../.." && pwd)"

usage() {
  cat <<'EOF'
Usage: verify-eidx.sh <subcommand> [options]

Subcommands:
  init            --run-dir <DIR> [--evidence-dir <DIR>] [--bin <PATH>] [--with-semantic] [--with-rerank]
  doctor          --run-dir <DIR> [--record <PATH>]
  cli             --run-dir <DIR> [--record <PATH>] -- <eidx-args...>
  mcp             --run-dir <DIR> [--query-log] [--input <FILE>] [--record <PATH>]
  peer-start      --run-dir <DIR> [--name <NAME>]
  peer-stop       --run-dir <DIR>
  check-readonly  --run-dir <DIR> [--record <PATH>]
  cleanup         --run-dir <DIR>
EOF
}

die() {
  echo "verify-eidx: error: $*" >&2
  exit 1
}

ensure_safe_run_dir() {
  local dir="$1"
  [[ -n "$dir" ]] || die "--run-dir is required"
  python3 - "$dir" "$HOME" "$REPO_ROOT" <<'PY'
import os, sys
from pathlib import Path

run_dir = Path(sys.argv[1]).expanduser().resolve()
home = Path(sys.argv[2]).expanduser().resolve()
repo = Path(sys.argv[3]).expanduser().resolve()
owner_default = (home / ".local" / "share" / "everyindex").resolve()

if run_dir in (Path("/"), home, repo, owner_default):
    sys.exit(f"Refusing unsafe --run-dir: {run_dir}")
if owner_default in run_dir.parents or run_dir in owner_default.parents:
    if run_dir != Path("/"):
        sys.exit(f"Refusing --run-dir overlapping Owner default Catalog dir: {run_dir}")
if repo in run_dir.parents:
    sys.exit(f"Refusing --run-dir inside repository checkout: {run_dir}")
PY
}

load_run_env() {
  local run_dir="$1"
  [[ -f "$run_dir/run.env" ]] || die "run.env not found in $run_dir (run 'init' first)"
  # shellcheck disable=SC1091
  source "$run_dir/run.env"
  [[ -x "$EIDX_BIN" ]] || die "eidx binary not executable: $EIDX_BIN"
  case "$EIDX_CATALOG" in
    "$RUN_DIR"/*) ;;
    *) die "refusing to drive Catalog outside RUN_DIR: $EIDX_CATALOG" ;;
  esac
}

export_isolated_env() {
  export EIDX_CATALOG
  export EIDX_HELPER_DIR
  export EIDX_WARM_HELPER
  export EIDX_SEMANTIC
  export EIDX_RERANK
  export EIDX_QUERY_LOG
}

cmd_init() {
  local run_dir=""
  local evidence_dir=""
  local eidx_bin=""
  local with_semantic="0"
  local with_rerank="0"

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --evidence-dir) evidence_dir="$2"; shift 2 ;;
      --bin) eidx_bin="$2"; shift 2 ;;
      --with-semantic) with_semantic="1"; shift ;;
      --with-rerank) with_rerank="1"; shift ;;
      *) die "unknown init flag: $1" ;;
    esac
  done

  ensure_safe_run_dir "$run_dir"
  run_dir="$(python3 -c 'import sys; from pathlib import Path; print(Path(sys.argv[1]).expanduser().resolve())' "$run_dir")"

  if [[ -z "$evidence_dir" ]]; then
    evidence_dir="/tmp/eidx-verify-evidence-$(basename "$run_dir")"
  fi
  evidence_dir="$(python3 -c 'import sys; from pathlib import Path; print(Path(sys.argv[1]).expanduser().resolve())' "$evidence_dir")"

  case "$evidence_dir" in
    "$run_dir"|"$run_dir"/*)
      die "--evidence-dir must live outside --run-dir so cleanup preserves proof artifacts"
      ;;
  esac

  if [[ -z "$eidx_bin" ]]; then
    eidx_bin="$REPO_ROOT/target/debug/eidx"
    if [[ ! -x "$eidx_bin" ]]; then
      echo "verify-eidx: building target/debug/eidx ..." >&2
      (cd "$REPO_ROOT" && cargo build --bin eidx --quiet)
    fi
  fi
  [[ -x "$eidx_bin" ]] || die "eidx binary not found or not executable: $eidx_bin"
  [[ -d "$REPO_ROOT/evals/corpus" ]] || die "synthetic eval corpus missing at $REPO_ROOT/evals/corpus"

  mkdir -p "$run_dir" "$run_dir/exports" "$evidence_dir"
  mkdir -p "$run_dir/helpers"
  chmod 0700 "$run_dir/helpers"

  rm -rf "$run_dir/corpus"
  cp -R "$REPO_ROOT/evals/corpus" "$run_dir/corpus"

  cat > "$run_dir/exports/contacts.vcf" <<'EOF'
BEGIN:VCARD
VERSION:3.0
FN:Sarah Lin
NICKNAME:Saz
ORG:Pine Ridge Cabin Co
EMAIL;TYPE=INTERNET:sarah@example.test
TEL;TYPE=CELL:+15550100199
END:VCARD
EOF

  cat > "$run_dir/exports/schedule.ics" <<'EOF'
BEGIN:VCALENDAR
VERSION:2.0
PRODID:-//Everyindex Verify//EN
BEGIN:VEVENT
UID:verify-cabin-sync-2026@example.test
DTSTART:20261110T170000Z
DTEND:20261110T180000Z
SUMMARY:Cabin budget review with Sarah
LOCATION:Portland
ORGANIZER;CN=Alex Rivera:mailto:alex@example.test
ATTENDEE;CN=Sarah Lin:mailto:sarah@example.test
DESCRIPTION:Review Q4 cabin roof estimate and permit timeline.
END:VEVENT
END:VCALENDAR
EOF

  cat > "$run_dir/exports/tasks.ics" <<'EOF'
BEGIN:VCALENDAR
VERSION:2.0
PRODID:-//Everyindex Verify//EN
BEGIN:VTODO
UID:verify-tax-reminder-2026@example.test
SUMMARY:File quarterly tax estimate
DUE:20261220T180000Z
STATUS:NEEDS-ACTION
PRIORITY:1
CATEGORIES:Finance,Taxes
DESCRIPTION:Confirm 2025 reference summary before submitting.
END:VTODO
END:VCALENDAR
EOF

  python3 - "$run_dir" <<'PY'
import hashlib, json, sys
from pathlib import Path

run_dir = Path(sys.argv[1])
manifest = {}
for sub in ("corpus", "exports"):
    base = run_dir / sub
    for p in sorted(base.rglob("*")):
        if p.is_file():
            rel = str(p.relative_to(run_dir))
            h = hashlib.sha256(p.read_bytes()).hexdigest()
            manifest[rel] = h
(run_dir / "source-sha256.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
PY

  local catalog_path="$run_dir/catalog.sqlite"
  cat > "$run_dir/run.env" <<EOF
REPO_ROOT=$(printf '%q' "$REPO_ROOT")
RUN_DIR=$(printf '%q' "$run_dir")
EVIDENCE_DIR=$(printf '%q' "$evidence_dir")
EIDX_BIN=$(printf '%q' "$eidx_bin")
EIDX_CATALOG=$(printf '%q' "$catalog_path")
EIDX_HELPER_DIR=$(printf '%q' "$run_dir/helpers")
EIDX_WARM_HELPER=0
EIDX_SEMANTIC=$with_semantic
EIDX_RERANK=$with_rerank
EIDX_QUERY_LOG=0
EOF

  load_run_env "$run_dir"
  export_isolated_env

  "$EIDX_BIN" source add "$run_dir/corpus" --name corpus >/dev/null
  "$EIDX_BIN" sync --source corpus --json > "$run_dir/init-sync.json"

  cat <<EOF
RUN_DIR=$RUN_DIR
EVIDENCE_DIR=$EVIDENCE_DIR
EIDX_CATALOG=$EIDX_CATALOG
EIDX_BIN=$EIDX_BIN
EOF
}

cmd_doctor() {
  local run_dir=""
  local record=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --record) record="$2"; shift 2 ;;
      *) die "unknown doctor flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "--run-dir is required"
  load_run_env "$run_dir"
  export_isolated_env

  local version_out doctor_json status_json
  version_out="$("$EIDX_BIN" --version)"
  doctor_json="$("$EIDX_BIN" doctor --json)"
  status_json="$("$EIDX_BIN" status --json)"

  python3 - "$run_dir" "$EIDX_BIN" "$EIDX_CATALOG" "$version_out" "$doctor_json" "$status_json" "$record" <<'PY'
import json, os, sys, urllib.request
from pathlib import Path

run_dir = Path(sys.argv[1])
eidx_bin = sys.argv[2]
catalog = sys.argv[3]
version_out = sys.argv[4].strip()
doctor = json.loads(sys.argv[5])
status = json.loads(sys.argv[6])
record = sys.argv[7]

errors = []
if not doctor.get("ok"):
    errors.append("eidx doctor reported ok=false")
if not doctor.get("catalog_exists"):
    errors.append("eidx doctor reported catalog_exists=false")
if not status.get("catalog_exists"):
    errors.append("eidx status reported catalog_exists=false")
stats = status.get("stats") or {}
if stats.get("sources", 0) < 1:
    errors.append(f"expected >= 1 registered Source, got {stats.get('sources', 0)}")
if stats.get("active_items", 0) < 25:
    errors.append(f"expected >= 25 active Items from seeded corpus, got {stats.get('active_items', 0)}")

peer_info = None
peer_env = run_dir / "peer.env"
if peer_env.is_file():
    env = {}
    for line in peer_env.read_text().splitlines():
        if "=" in line:
            k, v = line.split("=", 1)
            env[k.strip()] = v.strip().strip("'\"")
    pid = int(env.get("PEER_PID", "0"))
    url = env.get("PEER_URL", "")
    token_file = Path(env.get("PEER_TOKEN_FILE", ""))
    try:
        os.kill(pid, 0)
    except OSError as exc:
        errors.append(f"peer PID {pid} not alive: {exc}")
    else:
        token = token_file.read_text().strip() if token_file.is_file() else ""
        req = urllib.request.Request(f"{url}/v1/health", headers={"Authorization": f"Bearer {token}"})
        try:
            with urllib.request.urlopen(req, timeout=5) as resp:
                health = json.loads(resp.read().decode("utf-8"))
                peer_info = {"pid": pid, "url": url, "health": health}
                if not health.get("ok") or not health.get("read_only"):
                    errors.append(f"peer /v1/health unhealthy: {health}")
        except Exception as exc:
            errors.append(f"peer /v1/health failed: {exc}")

summary = {
    "ok": len(errors) == 0,
    "binary": eidx_bin,
    "version": version_out,
    "catalog_path": catalog,
    "isolated_catalog": str(Path(catalog).resolve()).startswith(str(run_dir.resolve()) + os.sep),
    "sources": stats.get("sources", 0),
    "active_items": stats.get("active_items", 0),
    "interpretations": stats.get("interpretations", 0),
    "doctor_ok": doctor.get("ok"),
    "peer": peer_info,
    "errors": errors,
}

rendered = json.dumps(summary, indent=2) + "\n"
if record:
    out = Path(record)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(rendered)
sys.stdout.write(rendered)
if errors:
    sys.exit(1)
PY
}

cmd_cli() {
  local run_dir=""
  local record=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --record) record="$2"; shift 2 ;;
      --) shift; break ;;
      *) die "unknown cli option (use -- before eidx args): $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "--run-dir is required"
  [[ $# -gt 0 ]] || die "missing eidx arguments after --"
  load_run_env "$run_dir"
  export_isolated_env

  local tmp_out tmp_err rc
  tmp_out="$(mktemp)"
  tmp_err="$(mktemp)"
  set +e
  "$EIDX_BIN" "$@" >"$tmp_out" 2>"$tmp_err"
  rc=$?
  set -e

  if [[ -n "$record" ]]; then
    python3 - "$record" "$rc" "$EIDX_BIN" "$EIDX_CATALOG" "$tmp_out" "$tmp_err" "$@" <<'PY'
import json, sys
from pathlib import Path

record_path = Path(sys.argv[1])
rc = int(sys.argv[2])
eidx_bin = sys.argv[3]
catalog = sys.argv[4]
stdout_text = Path(sys.argv[5]).read_text(errors="replace")
stderr_text = Path(sys.argv[6]).read_text(errors="replace")
argv = sys.argv[7:]

record_path.parent.mkdir(parents=True, exist_ok=True)
payload = {
    "binary": eidx_bin,
    "catalog": catalog,
    "argv": argv,
    "exit_code": rc,
    "stdout": stdout_text,
    "stderr": stderr_text,
}
record_path.write_text(json.dumps(payload, indent=2) + "\n")
PY
  fi

  cat "$tmp_out"
  cat "$tmp_err" >&2
  rm -f "$tmp_out" "$tmp_err"
  return "$rc"
}

cmd_mcp() {
  local run_dir=""
  local record=""
  local input_file=""
  local query_log="0"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --record) record="$2"; shift 2 ;;
      --input) input_file="$2"; shift 2 ;;
      --query-log) query_log="1"; shift ;;
      *) die "unknown mcp flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "--run-dir is required"
  load_run_env "$run_dir"
  export_isolated_env
  if [[ "$query_log" == "1" ]]; then
    export EIDX_QUERY_LOG=1
  fi

  local tmp_in tmp_out tmp_err rc
  tmp_in="$(mktemp)"
  tmp_out="$(mktemp)"
  tmp_err="$(mktemp)"
  if [[ -n "$input_file" ]]; then
    cp "$input_file" "$tmp_in"
  else
    cat > "$tmp_in"
  fi

  set +e
  "$EIDX_BIN" mcp serve <"$tmp_in" >"$tmp_out" 2>"$tmp_err"
  rc=$?
  set -e

  python3 - "$rc" "$tmp_in" "$tmp_out" "$tmp_err" "$record" "$query_log" <<'PY'
import json, sys
from pathlib import Path

rc = int(sys.argv[1])
req_lines = [l for l in Path(sys.argv[2]).read_text().splitlines() if l.strip()]
raw_out = Path(sys.argv[3]).read_text(errors="replace")
raw_err = Path(sys.argv[4]).read_text(errors="replace")
record = sys.argv[5]
query_log = sys.argv[6] == "1"

responses = []
framing_errors = []
for idx, line in enumerate(raw_out.splitlines(), start=1):
    if not line.strip():
        continue
    try:
        obj = json.loads(line)
        if obj.get("jsonrpc") != "2.0":
            framing_errors.append(f"line {idx}: missing jsonrpc=2.0")
        responses.append(obj)
    except json.JSONDecodeError as exc:
        framing_errors.append(f"line {idx}: invalid JSON on stdout: {exc}")

privacy_ok = (
    "Everyindex read-only MCP server ready on stdio." in raw_err
    and "Privacy boundary:" in raw_err
)

payload = {
    "exit_code": rc,
    "query_log": query_log,
    "clean_stdout_framing": len(framing_errors) == 0,
    "framing_errors": framing_errors,
    "privacy_notice_on_stderr": privacy_ok,
    "requests": [json.loads(l) for l in req_lines],
    "responses": responses,
    "stderr": raw_err,
}

rendered = json.dumps(payload, indent=2) + "\n"
if record:
    out = Path(record)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(rendered)
sys.stdout.write(rendered)

if rc != 0 or framing_errors or not privacy_ok:
    sys.exit(1)
PY
  rm -f "$tmp_in" "$tmp_out" "$tmp_err"
}

cmd_peer_start() {
  local run_dir=""
  local peer_name="verify_peer"
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --name) peer_name="$2"; shift 2 ;;
      *) die "unknown peer-start flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "--run-dir is required"
  load_run_env "$run_dir"
  export_isolated_env

  if [[ -f "$run_dir/peer.env" ]]; then
    # shellcheck disable=SC1091
    source "$run_dir/peer.env"
    if [[ -n "${PEER_PID:-}" ]] && kill -0 "$PEER_PID" 2>/dev/null; then
      die "peer already running for $run_dir (PID $PEER_PID)"
    fi
    rm -f "$run_dir/peer.env"
  fi

  local token_file="$run_dir/peer.token"
  python3 - "$token_file" <<'PY'
import os, secrets, sys
from pathlib import Path
p = Path(sys.argv[1])
p.write_text(secrets.token_hex(24) + "\n")
os.chmod(p, 0o600)
PY

  local port
  port="$(python3 - <<'PY'
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
)"

  local peer_log="$run_dir/peer.log"
  "$EIDX_BIN" peer serve \
    --bind "127.0.0.1:$port" \
    --token-file "$token_file" \
    --name "$peer_name" \
    >"$peer_log" 2>&1 &
  local pid=$!

  local peer_url="http://127.0.0.1:$port"
  cat > "$run_dir/peer.env" <<EOF
PEER_PID=$pid
PEER_PORT=$port
PEER_URL=$peer_url
PEER_NAME=$peer_name
PEER_TOKEN_FILE=$token_file
EOF

  if ! python3 - "$peer_url" "$token_file" "$pid" <<'PY'
import json, os, sys, time, urllib.request
from pathlib import Path

url = sys.argv[1]
token = Path(sys.argv[2]).read_text().strip()
pid = int(sys.argv[3])

deadline = time.time() + 10.0
while time.time() < deadline:
    try:
        os.kill(pid, 0)
    except OSError:
        sys.exit(1)
    try:
        req = urllib.request.Request(f"{url}/v1/health", headers={"Authorization": f"Bearer {token}"})
        with urllib.request.urlopen(req, timeout=1.0) as resp:
            if resp.status == 200:
                body = json.loads(resp.read().decode("utf-8"))
                if body.get("ok") is True and body.get("read_only") is True:
                    print(json.dumps(body))
                    sys.exit(0)
    except Exception:
        pass
    time.sleep(0.1)
sys.exit(1)
PY
  then
    kill -TERM "$pid" 2>/dev/null || true
    rm -f "$run_dir/peer.env"
    echo "verify-eidx: peer failed to become healthy. Log:" >&2
    cat "$peer_log" >&2 || true
    exit 1
  fi
}

cmd_peer_stop() {
  local run_dir=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      *) die "unknown peer-stop flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "--run-dir is required"
  [[ -f "$run_dir/peer.env" ]] || return 0

  # shellcheck disable=SC1091
  source "$run_dir/peer.env"
  if [[ -n "${PEER_PID:-}" ]] && kill -0 "$PEER_PID" 2>/dev/null; then
    local comm
    comm="$(ps -p "$PEER_PID" -o comm= 2>/dev/null || true)"
    if [[ "$comm" == *eidx* ]]; then
      kill -INT "$PEER_PID" 2>/dev/null || true
      for _ in $(seq 1 30); do
        kill -0 "$PEER_PID" 2>/dev/null || break
        sleep 0.1
      done
      if kill -0 "$PEER_PID" 2>/dev/null; then
        kill -TERM "$PEER_PID" 2>/dev/null || true
      fi
    fi
  fi
  rm -f "$run_dir/peer.env"
}

cmd_check_readonly() {
  local run_dir=""
  local record=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      --record) record="$2"; shift 2 ;;
      *) die "unknown check-readonly flag: $1" ;;
    esac
  done
  [[ -n "$run_dir" ]] || die "--run-dir is required"
  [[ -f "$run_dir/source-sha256.json" ]] || die "source-sha256.json missing in $run_dir"

  python3 - "$run_dir" "$record" <<'PY'
import hashlib, json, sys
from pathlib import Path

run_dir = Path(sys.argv[1])
record = sys.argv[2]
expected = json.loads((run_dir / "source-sha256.json").read_text())

actual = {}
for sub in ("corpus", "exports"):
    base = run_dir / sub
    if base.is_dir():
        for p in sorted(base.rglob("*")):
            if p.is_file():
                rel = str(p.relative_to(run_dir))
                actual[rel] = hashlib.sha256(p.read_bytes()).hexdigest()

changed = [k for k in expected if k in actual and expected[k] != actual[k]]
removed = [k for k in expected if k not in actual]
added = [k for k in actual if k not in expected]

report = {
    "ok": not (changed or removed or added),
    "checked_files": len(expected),
    "changed": changed,
    "removed": removed,
    "added": added,
}
rendered = json.dumps(report, indent=2) + "\n"
if record:
    out = Path(record)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(rendered)
sys.stdout.write(rendered)
if not report["ok"]:
    sys.exit(1)
PY
}

cmd_cleanup() {
  local run_dir=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --run-dir) run_dir="$2"; shift 2 ;;
      *) die "unknown cleanup flag: $1" ;;
    esac
  done
  ensure_safe_run_dir "$run_dir"
  run_dir="$(python3 -c 'import sys; from pathlib import Path; print(Path(sys.argv[1]).expanduser().resolve())' "$run_dir")"

  local evidence_dir=""
  if [[ -f "$run_dir/run.env" ]]; then
    # shellcheck disable=SC1091
    source "$run_dir/run.env"
    evidence_dir="${EVIDENCE_DIR:-}"
    cmd_peer_stop --run-dir "$run_dir" || true
    if [[ -d "${EIDX_HELPER_DIR:-}" ]] && ls "${EIDX_HELPER_DIR}"/*.sock >/dev/null 2>&1; then
      EIDX_HELPER_DIR="$EIDX_HELPER_DIR" "$EIDX_BIN" helper stop >/dev/null 2>&1 || true
    fi
  fi

  rm -rf "$run_dir"
  echo "Cleaned up scratch run dir: $run_dir"
  if [[ -n "$evidence_dir" ]]; then
    echo "Preserved evidence dir: $evidence_dir"
  fi
}

[[ $# -gt 0 ]] || { usage; exit 1; }
subcmd="$1"
shift

case "$subcmd" in
  init) cmd_init "$@" ;;
  doctor) cmd_doctor "$@" ;;
  cli) cmd_cli "$@" ;;
  mcp) cmd_mcp "$@" ;;
  peer-start) cmd_peer_start "$@" ;;
  peer-stop) cmd_peer_stop "$@" ;;
  check-readonly) cmd_check_readonly "$@" ;;
  cleanup) cmd_cleanup "$@" ;;
  -h|--help|help) usage ;;
  *) die "unknown subcommand: $subcmd" ;;
esac
