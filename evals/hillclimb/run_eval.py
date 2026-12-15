#!/usr/bin/env python3
"""Known-item search-quality harness for `eidx mcp serve` (python3 stdlib only).

Runs each query in a private queries file against a private Catalog snapshot via the
MCP `search` tool, maps returned/expected locators to item ids, and reports hit@1,
recall@5, recall@10, MRR@20 per split x bucket. Private data lives outside the repo;
this script never prints query text, locators, or paths.

  run_eval.py --eidx target/release/eidx --split all --out "$H/results/x.json"
  run_eval.py --semantic --catalog <copy with text chunks> --split dev --out "$H/results/y.json"
  run_eval.py --compare A.json B.json
  run_eval.py --semantic --catalog <copy> --check evals/hillclimb/baseline.json --config semantic
  run_eval.py --check-result results/y.json --check evals/hillclimb/baseline.json --config semantic
  run_eval.py --write-baseline evals/hillclimb/baseline.json --from lexical=A.json semantic=B.json

Result files keep per-query ranks with opaque ids and stay private. The committed
baseline holds aggregates only (see evals/hillclimb/README.md).

Near-duplicates: when $H/equivalents.json exists (written by label_equivalents.py), a query's
rank is the first result that is its target, an exact byte-identical copy (`content_hash`), or a
labelled near-duplicate of it (a burst shot, retake or edited copy). `rank_target` keeps the
target-only rank. --no-equivalents turns it off.
"""
import argparse
import datetime
import hashlib
import json
import os
import subprocess
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from replay import eval_env, private_main, private_output, readonly_catalog, replay_filters, write_private

HOME = os.path.expanduser("~")
# Private-eval convention (see evals/hillclimb/README.md); override with EIDX_HILLCLIMB_DATA or the flags.
DATA = os.environ.get("EIDX_HILLCLIMB_DATA") or os.path.join(HOME, ".local/share/everyindex/hillclimb")
FORBIDDEN = os.path.realpath(os.path.join(HOME, ".local/share/everyindex/catalog.sqlite"))
LIMIT = 20
MODALITIES = ["doc", "screenshot", "photo", "av"]
STYLES = ["question", "partial_memory", "short_keywords", "visual_description", "vague_paraphrase"]
# Only fixed labels may reach a report, even from a previously saved Scorecard.
SOURCE_KINDS = ("local_folder", "icloud_drive", "apple_photos", "apple_messages", "apple_mail",
                "apple_notes", "apple_voice_memos", "contacts", "calendar", "reminders", "browser", "rclone", "mixed", "unknown")
SIGNALS = ("mark", "peek")


def replay_metadata(q):
    if not any(k in q for k in ("filters", "source_kind", "signal")):
        return {}
    fields = {"filtered": bool(replay_filters(q.get("filters")))}
    if "source_kind" in q:
        kind = q["source_kind"]
        if kind in ("apple-calendar", "apple_calendar", "ics"):
            kind = "calendar"
        elif kind in ("apple-reminders", "apple_reminders", "vtodo"):
            kind = "reminders"
        fields["source_kind"] = kind if kind in SOURCE_KINDS else "unknown"
    if q.get("signal") in SIGNALS:
        fields["signal"] = q["signal"]
    return fields


def mcp_filters(recorded):
    """Pass Source and people filters through, flatten media fields and convert Unix ns to UTC."""
    args = replay_filters(recorded)
    media = args.pop("media", {})
    for name in ("after", "before"):
        ns = media.pop("created_" + name + "_ns", None)
        if ns is not None:
            # parse_date_bound produces whole seconds, including for relative dates.
            dt = datetime.datetime.fromtimestamp(ns // 1_000_000_000, datetime.timezone.utc)
            args[name] = dt.date().isoformat() if dt.time() == datetime.time() else dt.strftime("%Y-%m-%dT%H:%M:%SZ")
    return {**args, **media}


class Mcp:
    def __init__(self, cmd):
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, bufsize=1, env=eval_env())
        self.n = 0
        self.call("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                                 "clientInfo": {"name": "hillclimb", "version": "1"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _send(self, msg):
        self.p.stdin.write(json.dumps(msg) + "\n")
        self.p.stdin.flush()

    def call(self, method, params):
        self.n += 1
        self._send({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params})
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("server closed")
            msg = json.loads(line)
            if msg.get("id") == self.n:
                return msg

    def search(self, query, filters=None):
        args = {"limit": LIMIT, **mcp_filters(filters)}
        if query:
            args["query"] = query
        r = self.call("tools/call", {"name": "search", "arguments": args})
        if "error" in r or r["result"].get("isError"):
            raise RuntimeError("search error")
        for c in r["result"]["content"]:
            if c.get("type") == "text":
                return json.loads(c["text"])
        raise RuntimeError("no text content")

    def close(self):
        try:
            self.p.stdin.close()
            self.p.wait(timeout=10)
        except Exception:
            self.p.kill()
            self.p.wait()
        finally:
            self.p.stdout.close()


def run(args):
    cat = os.path.realpath(os.path.expanduser(args.catalog))
    if cat == FORBIDDEN:
        sys.exit("refusing to run against the live catalog")
    output = private_output(args.out) if args.out else None
    with open(args.queries) as file:
        qs = json.load(file)["queries"]
    if args.split != "all":
        qs = [q for q in qs if q["split"] == args.split]
    loc2id = {}
    id2hash = {}
    hash2ids = {}
    with readonly_catalog(cat) as db:
        for iid, loc, chash, status in db.execute("select id, locator, content_hash, status from items"):
            loc2id[loc] = iid
            if status == "active" and chash:
                id2hash[iid] = chash
                hash2ids.setdefault(chash, set()).add(iid)
    equivalents, equivalents_sha = {}, None
    if args.equivalents and os.path.exists(args.equivalents):
        with open(args.equivalents) as file:
            eq = json.load(file)
        if eq.get("queries_sha256") != file_sha256(args.queries):
            sys.exit("equivalents were labelled for a different queries file; re-run label_equivalents.py")
        equivalents = eq["equivalent_locators"]
        equivalents_sha = file_sha256(args.equivalents)
    helper = os.path.abspath(args.helper)
    cmd = [os.path.abspath(args.eidx), "--catalog", cat, "--visual", "--clipstral-helper", helper]
    # Semantic search is on by default (ADR 0012); the lexical config turns it off explicitly.
    cmd.append("--semantic" if args.semantic else "--no-semantic")
    # Reranking is on by default (ADR 0014); every config states it so a baseline keeps measuring
    # exactly what it measured.
    cmd.append("--rerank" if args.rerank else "--no-rerank")
    if args.rerank:
        # `--rerank` makes doctor report the model even when EIDX_RERANK=0 is in the environment.
        doctor = subprocess.run([cmd[0], "--catalog", cat, "--rerank", "doctor", "--json"],
                                capture_output=True, text=True, env=eval_env())
        try:
            model = next(c for c in json.loads(doctor.stdout)["checks"] if c["name"] == "rerank_model")
        except (ValueError, KeyError, StopIteration):
            model = {}
        if model.get("detail") != "cached":
            sys.exit("the reranker model is not cached, so --rerank would silently measure plain search; run `eidx fetch-rerank-model`")
    cmd += ["mcp", "serve"]
    try:
        version = subprocess.run([cmd[0], "--version"], capture_output=True, text=True, env=eval_env()).stdout.strip()
    except OSError:
        version = ""
    try:
        sha = subprocess.run(["git", "rev-parse", "--short", "HEAD"], capture_output=True, text=True,
                             cwd=os.path.dirname(os.path.abspath(__file__))).stdout.strip()
    except OSError:
        sha = ""
    t0 = time.time()
    srv = Mcp(cmd)
    tw = time.time()
    srv.search("warmup")  # loads the Clipstral worker
    if args.rerank:
        warm_query = next((q for q in qs if q["split"] == "dev" and q["modality"] == "doc"), None)
        if warm_query:
            srv.search(warm_query["query"], warm_query.get("filters"))
    warm = time.time() - tw
    out, errors = [], 0
    for q in qs:
        target = {loc2id[l] for l in q["expected_locators"] if l in loc2id}
        exact_copies = set()
        if args.equivalents:
            for tid in target:
                chash = id2hash.get(tid)
                if chash:
                    exact_copies.update(hash2ids.get(chash, ()))
        exp = target | exact_copies | {loc2id[l] for l in equivalents.get(q["id"], []) if l in loc2id}
        t1 = time.time()
        try:
            res = srv.search(q["query"], q.get("filters"))
            err = False
        except Exception:
            res, err = {"matches": []}, True
            errors += 1
        lat = (time.time() - t1) * 1000
        ms = res.get("matches", [])
        ids = []
        for m in ms:
            if m["item_id"] not in ids:
                ids.append(m["item_id"])
        rank = next((i + 1 for i, x in enumerate(ids[:LIMIT]) if x in exp), None)
        rank_target = next((i + 1 for i, x in enumerate(ids[:LIMIT]) if x in target), None)
        out.append({"id": q["id"], "modality": q["modality"], "style": q["style"], **replay_metadata(q),
                    "split": q["split"], "latency_ms": round(lat, 1), "n_results": len(ms),
                    "ranked_item_ids": ids, "top_score": ms[0]["score"] if ms else 0.0,
                    "top_is_visual": bool(ms) and ms[0].get("interpretation_kind") in ("visual", "hybrid"),
                    "rank": rank, "rank_target": rank_target, "error": err,
                    # `confident: false` (eidx >= the broad-query climb) marks closest candidates
                    # returned when nothing cleared a floor; older servers omit it.
                    "confident": bool(res.get("confident", True))})
    srv.close()
    res = {"meta": {"eidx": args.eidx, "eidx_version": version, "git_sha": sha,
                    "semantic": bool(args.semantic), "rerank": bool(args.rerank), "split": args.split, "n_queries": len(out),
                    "wall_s": round(time.time() - t0, 1), "warmup_s": round(warm, 1),
                    "queries_file": os.path.basename(args.queries),
                    "queries_sha256": file_sha256(args.queries),
                    "equivalents_sha256": equivalents_sha}, "queries": out}
    if output:
        write_private(output, res)
    report(res)
    if args.check:
        sys.exit(check(res, args.check, args.config))


def file_sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p * (len(xs) - 1))))] if xs else 0.0


def metrics(qs):
    pos = [q for q in qs if q["modality"] != "negative"]
    neg = [q for q in qs if q["modality"] == "negative"]
    m = {"n": len(qs)}
    if pos:
        n = len(pos)
        m["hit@1"] = sum(q["rank"] == 1 for q in pos) / n
        # Earlier scorecards predate the flag and behave like strict results.
        m["strict_hit@1"] = sum(q["rank"] == 1 and q.get("confident", True) for q in pos) / n
        m["pos_abstentions"] = sum(not q.get("confident", True) for q in pos)
        m["R@5"] = sum(q["rank"] is not None and q["rank"] <= 5 for q in pos) / n
        m["R@10"] = sum(q["rank"] is not None and q["rank"] <= 10 for q in pos) / n
        m["MRR@20"] = sum(1 / q["rank"] for q in pos if q["rank"]) / n
    if neg:
        # A no-match query is a false positive only when it returns confident Matches.
        m["neg_fp"] = sum(q["n_results"] > 0 and q.get("confident", True) for q in neg) / len(neg)
        m["neg_top_visual"] = sum(q["top_is_visual"] for q in neg) / len(neg)
    lat = [q["latency_ms"] for q in qs]
    if lat:
        m["p50_ms"] = pct(lat, 0.5)
        m["p95_ms"] = pct(lat, 0.95)
    m["errors"] = sum(bool(q.get("error")) for q in qs)
    return m


def buckets(qs):
    b = {"all_positive": [q for q in qs if q["modality"] != "negative"]}
    for mo in MODALITIES + ["negative"]:
        b["mod:" + mo] = [q for q in qs if q["modality"] == mo]
    for st in STYLES:
        b["style:" + st] = [q for q in qs if q["style"] == st]
    for q in b["all_positive"]:
        for key, labels in (("source_kind", SOURCE_KINDS), ("signal", SIGNALS)):
            if q.get(key) in labels:
                b.setdefault(key + ":" + q[key], []).append(q)
        if isinstance(q.get("filtered"), bool):
            b.setdefault("filter:filtered" if q["filtered"] else "filter:unfiltered", []).append(q)
    return {k: v for k, v in b.items() if v}


def report(res):
    mt = res["meta"]
    print("split=%s n=%d wall_s=%s warmup_s=%s near-duplicates=%s" % (
        mt["split"], mt["n_queries"], mt["wall_s"], mt["warmup_s"],
        "counted" if mt.get("equivalents_sha256") else "not counted"))
    for sp in ("dev", "test", "all"):
        qs = [q for q in res["queries"] if sp == "all" or q["split"] == sp]
        if not qs:
            continue
        print("== %s" % sp)
        for name, bq in buckets(qs).items():
            m = metrics(bq)
            if name == "mod:negative":
                print("  %-26s n=%-3d fp=%.3f top_visual=%.3f p50=%.0f p95=%.0f err=%d" % (
                    name, m["n"], m["neg_fp"], m["neg_top_visual"], m["p50_ms"], m["p95_ms"], m["errors"]))
            else:
                print("  %-26s n=%-3d hit@1=%.3f strict_hit@1=%.3f pos_abstentions=%d R@5=%.3f R@10=%.3f MRR@20=%.3f p50=%.0f p95=%.0f err=%d" % (
                    name, m["n"], m["hit@1"], m["strict_hit@1"], m["pos_abstentions"],
                    m["R@5"], m["R@10"], m["MRR@20"], m["p50_ms"], m["p95_ms"], m["errors"]))


def compare(a_path, b_path):
    with open(a_path) as before, open(b_path) as after:
        a, b = json.load(before), json.load(after)
    A = {q["id"]: q for q in a["queries"]}
    B = {q["id"]: q for q in b["queries"]}
    common = [i for i in A if i in B]
    for sp in ("dev", "test", "all"):
        ids = [i for i in common if sp == "all" or A[i]["split"] == sp]
        if not ids:
            continue
        print("== %s" % sp)
        ba = buckets([A[i] for i in ids])
        bb = buckets([B[i] for i in ids])
        for name in ba:
            # Earlier Scorecards may lack replay metadata. Compare only matching cohorts.
            if name not in bb or [q["id"] for q in ba[name]] != [q["id"] for q in bb[name]]:
                continue
            ma, mb = metrics(ba[name]), metrics(bb[name])
            keys = ["neg_fp"] if name == "mod:negative" else ["hit@1", "strict_hit@1", "pos_abstentions", "R@5", "R@10", "MRR@20"]
            keys += ["p50_ms", "p95_ms"]
            print("  %-26s " % name + " ".join("%s %.3f->%.3f(%+.3f)" % (k, ma[k], mb[k], mb[k] - ma[k]) for k in keys))
        win = loss = tie = 0
        for i in ids:
            if A[i]["modality"] == "negative":
                continue
            ra = A[i]["rank"] or 10**6
            rb = B[i]["rank"] or 10**6
            if rb < ra:
                win += 1
            elif rb > ra:
                loss += 1
            else:
                tie += 1
        print("  per-query (positives, by rank): win=%d loss=%d tie=%d" % (win, loss, tie))


GATED = ["all_positive"] + ["mod:" + m for m in MODALITIES]
GATED_KEYS = ["hit@1", "R@10", "MRR@20"]


def aggregates(res):
    """Aggregate-only view of a result file: split -> bucket -> metrics. Safe to commit."""
    out = {}
    for sp in ("dev", "test"):
        qs = [q for q in res["queries"] if q["split"] == sp]
        if qs:
            out[sp] = {name: {k: (round(v, 4) if isinstance(v, float) else v) for k, v in metrics(bq).items()}
                       for name, bq in buckets(qs).items()}
    return out


def write_baseline(path, sources, merge=False):
    configs, fingerprints, eq_fingerprints = {}, set(), set()
    for spec in sources:
        name, _, result_path = spec.partition("=")
        if not name or not result_path:
            sys.exit("--from expects NAME=RESULT.json")
        with open(result_path) as file:
            res = json.load(file)
        if res["meta"].get("split") != "all":
            sys.exit("baseline results must cover --split all")
        fingerprints.add(res["meta"].get("queries_sha256"))
        eq_fingerprints.add(res["meta"].get("equivalents_sha256"))
        configs[name] = {"eidx_version": res["meta"].get("eidx_version"),
                         "git_sha": res["meta"].get("git_sha"),
                         "semantic": res["meta"].get("semantic"),
                         "metrics": aggregates(res)}
        if res["meta"].get("rerank"):
            configs[name]["rerank"] = True
    if len(fingerprints) != 1 or None in fingerprints:
        sys.exit("all baseline results must come from the same queries file (queries_sha256)")
    if len(eq_fingerprints) != 1:
        sys.exit("all baseline results must use the same equivalents file (or none)")
    counts = {}
    for spec in sources[:1]:
        with open(spec.partition("=")[2]) as file:
            res = json.load(file)
        for q in res["queries"]:
            key = "%s/%s" % (q["split"], q["modality"])
            counts[key] = counts.get(key, 0) + 1
    baseline = {"schema": 1,
                "description": "Aggregate-only hill-climb baseline. No query text, paths or ids. "
                               "Regenerate with run_eval.py --write-baseline; see evals/hillclimb/README.md.",
                "queries_sha256": fingerprints.pop(), "equivalents_sha256": eq_fingerprints.pop(),
                "query_counts": dict(sorted(counts.items())),
                "gate": {"buckets": GATED, "metrics": GATED_KEYS + ["neg_fp"],
                         "rule": "regression when a metric moves the wrong way by more than one query (1/n)"},
                "configs": configs}
    if merge and os.path.exists(path):
        previous = json.load(open(path))
        if (previous.get("queries_sha256") != baseline["queries_sha256"]
                or previous.get("equivalents_sha256") != baseline["equivalents_sha256"]):
            sys.exit("--merge requires matching query and equivalent fingerprints")
        kept = [name for name in previous["configs"] if name not in configs]
        baseline["configs"] = {**previous["configs"], **configs}
        print("kept configs: " + (", ".join(kept) or "none"))
    with open(path, "w") as f:
        json.dump(baseline, f, indent=2, sort_keys=False)
        f.write("\n")
    print("wrote baseline configs=%d" % len(configs))


def check(res, baseline_path, config):
    """Gate a run against the committed baseline. Returns a process exit code."""
    with open(baseline_path) as file:
        base = json.load(file)
    if config not in base["configs"]:
        print("CHECK ERROR: config %r not in baseline (have: %s)" % (config, ", ".join(base["configs"])))
        return 2
    if res["meta"].get("queries_sha256") != base["queries_sha256"]:
        print("CHECK ERROR: queries file differs from the baseline's query set; regenerate the baseline")
        return 2
    if "equivalents_sha256" in base and res["meta"].get("equivalents_sha256") != base["equivalents_sha256"]:
        print("CHECK ERROR: near-duplicate labels differ from the baseline's; regenerate the baseline")
        return 2
    want = base["configs"][config]["metrics"]
    got = aggregates(res)
    regressions = []
    print("== check vs baseline config=%s" % config)
    for sp in ("dev", "test"):
        if sp not in got:
            continue
        for name in GATED + ["mod:negative"]:
            b, g = want.get(sp, {}).get(name), got[sp].get(name)
            if not b or not g:
                continue
            noise = 1.0 / max(1, g["n"])
            keys = ["neg_fp"] if name == "mod:negative" else GATED_KEYS
            for k in keys:
                delta = g[k] - b[k]
                worse = delta > noise + 1e-9 if k == "neg_fp" else -delta > noise + 1e-9
                flag = "REGRESSION" if worse else "ok"
                print("  %-5s %-16s %-7s %.3f -> %.3f (%+.3f) %s" % (sp, name, k, b[k], g[k], delta, flag))
                if worse:
                    regressions.append((sp, name, k))
    if regressions:
        print("CHECK FAIL: %d regression(s)" % len(regressions))
        return 1
    print("CHECK PASS")
    return 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--eidx", default="target/release/eidx")
    ap.add_argument("--catalog", default=os.path.join(DATA, "catalog.sqlite"))
    ap.add_argument("--queries", default=os.path.join(DATA, "queries.json"))
    ap.add_argument("--helper", default="helpers/clipstral/clipstral_embed.py")
    ap.add_argument("--split", choices=["dev", "test", "all"], default="all")
    ap.add_argument("--rerank", action="store_true", help="pass --rerank (local text reranking, on by default in eidx) to eidx; without it every run passes --no-rerank")
    ap.add_argument("--semantic", action="store_true", help="pass --semantic (dense text search) to eidx")
    ap.add_argument("--equivalents", default=os.path.join(DATA, "equivalents.json"),
                    help="near-duplicate labels from label_equivalents.py (used when the file exists)")
    ap.add_argument("--no-equivalents", dest="equivalents", action="store_const", const=None,
                    help="count only the target itself")
    ap.add_argument("--out")
    ap.add_argument("--compare", nargs=2, metavar=("A", "B"))
    ap.add_argument("--check", metavar="BASELINE", help="gate this run against a committed baseline")
    ap.add_argument("--config", help="baseline config to gate against (e.g. lexical, semantic)")
    ap.add_argument("--check-result", metavar="RESULT", help="gate an existing result file instead of running")
    ap.add_argument("--write-baseline", metavar="PATH")
    ap.add_argument("--merge", action="store_true", help="with --write-baseline, keep unlisted configs with matching fingerprints")
    ap.add_argument("--from", dest="sources", nargs="+", metavar="NAME=RESULT")
    args = ap.parse_args()
    if args.check and not args.config:
        ap.error("--check needs --config")
    if args.merge and not args.write_baseline:
        ap.error("--merge requires --write-baseline")
    if args.compare:
        compare(*args.compare)
    elif args.write_baseline:
        if not args.sources:
            ap.error("--write-baseline needs --from NAME=RESULT.json ...")
        write_baseline(args.write_baseline, args.sources, merge=args.merge)
    elif args.check_result:
        if not args.check:
            ap.error("--check-result needs --check BASELINE --config NAME")
        sys.exit(check(json.load(open(args.check_result)), args.check, args.config))
    else:
        run(args)


if __name__ == "__main__":
    private_main(main)
