#!/usr/bin/env python3
"""Known-item search-quality harness for `eidx mcp serve` (python3 stdlib only).

Runs each query in a private queries file against a private Catalog snapshot via the
MCP `search` tool, maps returned/expected locators to item ids, and reports hit@1,
recall@5, recall@10, MRR@20 per split x bucket. Private data lives outside the repo;
this script never prints query text, locators, or paths.

  run_eval.py --eidx target/release/eidx --split all --out results/x.json
  run_eval.py --semantic --catalog <copy with text chunks> --split dev --out results/y.json
  run_eval.py --compare A.json B.json
"""
import argparse
import json
import os
import sqlite3
import statistics
import subprocess
import sys
import time

HOME = os.path.expanduser("~")
# Private-eval convention (see evals/README.md); override with EIDX_HILLCLIMB_DATA or the flags.
DATA = os.environ.get("EIDX_HILLCLIMB_DATA") or os.path.join(HOME, ".local/share/everyindex/hillclimb")
FORBIDDEN = os.path.realpath(os.path.join(HOME, ".local/share/everyindex/catalog.sqlite"))
LIMIT = 20
MODALITIES = ["doc", "screenshot", "photo", "av"]
STYLES = ["question", "partial_memory", "short_keywords", "visual_description", "vague_paraphrase"]


class Mcp:
    def __init__(self, cmd):
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, bufsize=1)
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

    def search(self, query):
        r = self.call("tools/call", {"name": "search", "arguments": {"query": query, "limit": LIMIT}})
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


def run(args):
    cat = os.path.realpath(os.path.expanduser(args.catalog))
    if cat == FORBIDDEN:
        sys.exit("refusing to run against the live catalog")
    qs = json.load(open(args.queries))["queries"]
    if args.split != "all":
        qs = [q for q in qs if q["split"] == args.split]
    db = sqlite3.connect("file:%s?mode=ro" % cat, uri=True)
    loc2id = {l: i for l, i in db.execute("select locator, id from items")}
    helper = os.path.abspath(args.helper)
    cmd = [os.path.abspath(args.eidx), "--catalog", cat, "--visual", "--clipstral-helper", helper]
    if args.semantic:
        cmd.append("--semantic")
    cmd += ["mcp", "serve"]
    t0 = time.time()
    srv = Mcp(cmd)
    tw = time.time()
    srv.search("warmup")  # loads the Clipstral worker
    warm = time.time() - tw
    out, errors = [], 0
    for q in qs:
        exp = {loc2id[l] for l in q["expected_locators"] if l in loc2id}
        t1 = time.time()
        try:
            res = srv.search(q["query"])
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
        out.append({"id": q["id"], "modality": q["modality"], "style": q["style"],
                    "split": q["split"], "latency_ms": round(lat, 1), "n_results": len(ms),
                    "ranked_item_ids": ids, "top_score": ms[0]["score"] if ms else 0.0,
                    "top_is_visual": bool(ms) and ms[0].get("interpretation_kind") in ("visual", "hybrid"),
                    "rank": rank, "error": err})
    srv.close()
    res = {"meta": {"eidx": args.eidx, "split": args.split, "n_queries": len(out),
                    "wall_s": round(time.time() - t0, 1), "warmup_s": round(warm, 1),
                    "queries_file": os.path.basename(args.queries)}, "queries": out}
    if args.out:
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        json.dump(res, open(args.out, "w"))
    report(res)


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
        m["R@5"] = sum(q["rank"] is not None and q["rank"] <= 5 for q in pos) / n
        m["R@10"] = sum(q["rank"] is not None and q["rank"] <= 10 for q in pos) / n
        m["MRR@20"] = sum(1 / q["rank"] for q in pos if q["rank"]) / n
    if neg:
        m["neg_fp"] = sum(q["n_results"] > 0 for q in neg) / len(neg)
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
    return {k: v for k, v in b.items() if v}


def report(res):
    mt = res["meta"]
    print("split=%s n=%d wall_s=%s warmup_s=%s" % (mt["split"], mt["n_queries"], mt["wall_s"], mt["warmup_s"]))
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
                print("  %-26s n=%-3d hit@1=%.3f R@5=%.3f R@10=%.3f MRR@20=%.3f p50=%.0f p95=%.0f err=%d" % (
                    name, m["n"], m["hit@1"], m["R@5"], m["R@10"], m["MRR@20"], m["p50_ms"], m["p95_ms"], m["errors"]))


def compare(a_path, b_path):
    a, b = json.load(open(a_path)), json.load(open(b_path))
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
            ma, mb = metrics(ba[name]), metrics(bb[name])
            keys = ["neg_fp"] if name == "mod:negative" else ["hit@1", "R@5", "R@10", "MRR@20"]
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


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--eidx", default="target/release/eidx")
    ap.add_argument("--catalog", default=os.path.join(DATA, "catalog.sqlite"))
    ap.add_argument("--queries", default=os.path.join(DATA, "queries.json"))
    ap.add_argument("--helper", default="helpers/clipstral/clipstral_embed.py")
    ap.add_argument("--split", choices=["dev", "test", "all"], default="all")
    ap.add_argument("--semantic", action="store_true", help="pass --semantic (dense text search) to eidx")
    ap.add_argument("--out")
    ap.add_argument("--compare", nargs=2, metavar=("A", "B"))
    args = ap.parse_args()
    if args.compare:
        compare(*args.compare)
    else:
        run(args)


if __name__ == "__main__":
    main()
