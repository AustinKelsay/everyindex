"""Set-retrieval eval for Owner-written "find all X" queries (see README, "Set queries").

For each query in $H/human/set_queries.json ({"queries": [{"id", "target", "query"}]}), runs
`search` (top 50) in two configs (semantic, the default, and lexical), pools the returned Items
across every run file, and asks the local oMLX model whether each pooled Item belongs in the
answer. Search runs are cached in $H/human/set_runs[_<variant>].json and verdicts in
$H/human/set_judge_cache.jsonl, so re-runs only judge new Items. SET_VARIANT=<name> searches with
each query's optional "search_<name>" text instead (still judged against the original request).
SET_CATALOG_SEM / SET_CATALOG_LEX point the two configs at other Catalog copies (for example a
re-synced one); Item ids must come from the same Catalog lineage for cached verdicts to apply.

Privacy: everything stays under $H and on local models. Output is ids, counts, and metrics only.
"""
import json, os, sqlite3, sys, threading, time
from concurrent.futures import ThreadPoolExecutor

REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(REPO, "evals/hillclimb"))
import generate_queries as gq  # Llm, Mcp (peek keyframes), parse_json, api_key
import run_eval as re_  # Mcp client with search()

H = os.environ.get("EIDX_HILLCLIMB_DATA") or os.path.expanduser("~/.local/share/everyindex/hillclimb")
D = os.path.join(H, "human")
EIDX = os.path.join(REPO, "target/release/eidx")
HELPER = os.path.join(REPO, "helpers/clipstral/clipstral_embed.py")
re_.LIMIT = 50

SEM_CAT = os.environ.get("SET_CATALOG_SEM") or os.path.join(H, "catalog_sem.sqlite")
LEX_CAT = os.environ.get("SET_CATALOG_LEX") or os.path.join(H, "catalog.sqlite")
CONFIGS = {
    "semantic": [EIDX, "--catalog", SEM_CAT, "--visual", "--clipstral-helper", HELPER, "mcp", "serve"],
    "lexical": [EIDX, "--catalog", LEX_CAT, "--visual", "--clipstral-helper", HELPER, "--no-semantic", "mcp", "serve"],
}


class SearchServer(re_.Mcp):
    def __init__(self, cmd):
        import subprocess
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, bufsize=1, env=re_.eval_env())
        self.n = 0
        self.call("initialize", {"protocolVersion": "2024-11-05", "capabilities": {},
                                 "clientInfo": {"name": "set-eval", "version": "1"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})


def ranked(server, q):
    try:
        res = server.search(q)
    except Exception:
        return None
    ids = []
    for m in res.get("matches", []):
        if m["item_id"] not in ids:
            ids.append(m["item_id"])
    return ids


def main():
    queries = json.load(open(os.path.join(D, "set_queries.json")))["queries"]
    only = set(sys.argv[1:])
    if only:
        queries = [q for q in queries if q["id"] in only]

    variant = os.environ.get("SET_VARIANT", "")
    runs_path = os.path.join(D, "set_runs%s.json" % (("_" + variant) if variant else ""))
    runs = json.load(open(runs_path)) if os.path.exists(runs_path) else {}
    import urllib.request
    try:
        urllib.request.urlopen("http://127.0.0.1:11434/api/version", timeout=3)
    except Exception:
        sys.exit("Ollama is not reachable: the semantic config would silently fall back to lexical")
    for name, cmd in CONFIGS.items():
        todo = [q for q in queries if f"{name}:{q['id']}" not in runs]
        if not todo:
            continue
        s = SearchServer(cmd)
        for q in todo:
            runs[f"{name}:{q['id']}"] = ranked(s, q.get("search_" + variant, q["query"]) if variant else q["query"])
        s.close()
        json.dump(runs, open(runs_path, "w"))
    gq.log("search done")

    db = sqlite3.connect("file:%s?mode=ro" % SEM_CAT, uri=True, check_same_thread=False)
    items = {i: (k, rel, sk) for i, k, rel, sk in db.execute(
        "select i.id, i.media_kind, i.relative_path, s.kind from items i join sources s on s.id = i.source_id")}
    def text_of(iid, kinds, n):
        rows = db.execute("select content from interpretations where item_id=? and kind in (%s) order by id" %
                          ",".join("?" * len(kinds)), (iid, *kinds)).fetchall()
        return " ".join(r[0] for r in rows)[:n]

    llm = gq.Llm("http://127.0.0.1:8000/v1", "Qwen3.6-35B-A3B-8bit", gq.api_key("OMLX_API_KEY"))
    peek = gq.Mcp(EIDX, SEM_CAT)
    cache_path = os.path.join(D, "set_judge_cache.jsonl")
    cache = {}
    if os.path.exists(cache_path):
        for l in open(cache_path):
            r = json.loads(l); cache[(r["q"], r["item"])] = r["relevant"]
    lock = threading.Lock()
    db_lock = threading.Lock()

    def judge(q, iid):
        k = (q["id"], iid)
        if k in cache:
            return cache[k]
        kind, rel, sk = items[iid]
        with db_lock:
            if kind in ("pdf", "text"):
                ev = "Extracted text:\n\"\"\"\n%s\n\"\"\"" % text_of(iid, ("pdf_text", "text"), 2500)
            elif kind == "image":
                ocr = text_of(iid, ("ocr",), 1200)
                ev = "The image is attached." + ("\nText recognized in the image:\n\"\"\"\n%s\n\"\"\"" % ocr if ocr else " No text was recognized in it.")
            else:
                tr = text_of(iid, ("transcript",), 1500)
                ev = ("A frame of the video is attached." if kind == "video" else "") + (
                    "\nSpeech transcript excerpt:\n\"\"\"\n%s\n\"\"\"" % tr if tr else "\nNo speech transcript exists for it.")
        img = mime = None
        if kind in ("image", "video"):
            img, mime = peek.keyframe(iid)
        origin = "Apple Photos library" if sk == "apple_photos" else "a folder on disk"
        prompt = (f"A person searched their personal file collection with this request:\n\"{q['query']}\"\n\n"
                  f"Candidate item: a {kind} file from {origin}, file name \"{rel.rsplit('/', 1)[-1]}\".\n{ev}\n\n"
                  "Does this item belong in the answer to the request? Judge only from the evidence shown. "
                  "Reply ONLY JSON: {\"relevant\": true|false}")
        j = gq.parse_json(llm.chat(prompt, img, mime or "image/jpeg", max_tokens=20, temperature=0.0)) or {}
        rel_ = bool(j.get("relevant"))
        with lock:
            cache[k] = rel_
            open(cache_path, "a").write(json.dumps({"q": q["id"], "item": iid, "relevant": rel_}) + "\n")
        return rel_

    pairs = []
    for q in queries:
        pool = set()
        for name in CONFIGS:
            pool.update(runs.get(f"{name}:{q['id']}") or [])
        pairs += [(q, i) for i in sorted(pool) if (q["id"], i) not in cache]
    gq.log("to judge", len(pairs))
    t0 = time.time(); done = 0
    with ThreadPoolExecutor(4) as ex:
        for _ in ex.map(lambda p: judge(*p), pairs):
            done += 1
            if done % 100 == 0:
                gq.log(f"judged {done}/{len(pairs)} in {int(time.time() - t0)}s")

    import glob
    all_runs = [json.load(open(f)) for f in glob.glob(os.path.join(D, "set_runs*.json"))]
    def global_rel(qid):
        pool = set()
        for rr in all_runs:
            for name in CONFIGS:
                pool.update(rr.get(f"{name}:{qid}") or [])
        return {i for i in pool if cache.get((qid, i))}
    print("variant:", variant or "original")
    print("id   target      | pool_rel | semantic: n rel@10 rel@20 rel@50 recall | lexical: n rel@10 rel@20 rel@50 recall")
    for q in queries:
        pool = set()
        for name in CONFIGS:
            pool.update(runs.get(f"{name}:{q['id']}") or [])
        rel = global_rel(q["id"])
        cols = []
        for name in CONFIGS:
            r = runs.get(f"{name}:{q['id']}")
            if r is None:
                cols.append("error"); continue
            h = [i in rel for i in r]
            cols.append("%2d %2d %2d %2d %4.2f" % (len(r), sum(h[:10]), sum(h[:20]), sum(h), sum(h) / len(rel) if rel else 0))
        print("%s %-11s | %8d | %s | %s" % (q["id"], q["target"], len(rel), cols[0], cols[1]))


if __name__ == "__main__":
    main()
