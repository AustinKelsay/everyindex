#!/usr/bin/env python3
"""Label near-duplicates of each known-item image target, so the gate counts them as hits.

Known-item queries name one Item. When a snapshot adds a burst shot, a retake or an edited
copy of that photo (or a second capture of the same screen), returning it first is not a
search failure. This script finds look-alike candidates for every photo and screenshot target
(Clipstral cosine >= --floor, at most --per-target), asks the local vision model whether each
candidate is the same shot or screen, and writes the confirmed ones to an equivalents file
that `run_eval.py` reads.

  label_equivalents.py --catalog "$H/catalog.sqlite" --eidx target/release/eidx

Privacy: everything stays under $H and on local models. Output is ids and counts only.
Verdicts are cached in $H/equivalents_cache.jsonl, so re-runs only judge new pairs.
"""
import argparse
import json
import os
import sqlite3
import sys
import threading
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import generate_queries as gq  # Llm, Mcp (peek keyframes), parse_json, api_key, load_vectors, log

DATA = os.environ.get("EIDX_HILLCLIMB_DATA") or os.path.expanduser("~/.local/share/everyindex/hillclimb")
IMAGE_MODALITIES = ("photo", "screenshot")
PROMPT = (
    "Image A is a picture someone is looking for in their personal library. Image B is another "
    "picture from the same library.\n"
    "Is B the same picture as A, or a near-duplicate of it: the same moment and subject captured "
    "again (a burst or retake seconds apart, an edited, cropped or resized copy), or the same "
    "screen captured again with essentially the same content? Someone looking for A would accept B.\n"
    "Answer false for a different moment at the same place, different people or objects that look "
    "alike, or a screen of the same app showing different content.\n"
    'Reply ONLY JSON: {"same": true|false}'
)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--catalog", required=True, help="snapshot the gate runs on")
    ap.add_argument("--queries", default=os.path.join(DATA, "queries.json"))
    ap.add_argument("--out", default=os.path.join(DATA, "equivalents.json"))
    ap.add_argument("--eidx", required=True)
    ap.add_argument("--floor", type=float, default=0.80, help="minimum Clipstral cosine to consider a pair")
    ap.add_argument("--per-target", type=int, default=15)
    ap.add_argument("--model", default="Qwen3.6-35B-A3B-8bit")
    ap.add_argument("--llm-url", default="http://127.0.0.1:8000/v1")
    ap.add_argument("--api-key-env", default="OMLX_API_KEY")
    ap.add_argument("--workers", type=int, default=4)
    a = ap.parse_args()
    import numpy as np

    live = os.path.realpath(os.path.expanduser("~/.local/share/everyindex/catalog.sqlite"))
    cat = os.path.realpath(os.path.expanduser(a.catalog))
    if cat == live:
        sys.exit("refusing to run against the live catalog; snapshot it first (see README)")
    db = sqlite3.connect("file:%s?mode=ro" % cat, uri=True, check_same_thread=False)
    loc2id = {l: i for l, i in db.execute("select locator, id from items")}
    id2loc = {i: l for l, i in loc2id.items()}
    images = {i for (i,) in db.execute("select id from items where media_kind = 'image' and status = 'active'")}
    vecs = gq.load_vectors(db, images)
    ids = np.array(sorted(vecs))
    mat = np.stack([vecs[i] for i in ids])
    mat = mat / np.linalg.norm(mat, axis=1, keepdims=True)
    row = {int(i): n for n, i in enumerate(ids)}

    queries = [q for q in json.load(open(a.queries))["queries"] if q["modality"] in IMAGE_MODALITIES]
    pairs = {}  # (target_id, candidate_id) -> None, in a stable order
    targets_of = {}
    for q in queries:
        tids = [loc2id[l] for l in q["expected_locators"] if l in loc2id and loc2id[l] in row]
        targets_of[q["id"]] = tids
        for t in tids:
            sims = mat @ mat[row[t]]
            order = np.argsort(-sims)
            picked = [int(ids[k]) for k in order[: a.per_target + 1]
                      if int(ids[k]) != t and sims[k] >= a.floor][: a.per_target]
            for c in picked:
                pairs[(t, c)] = None
    gq.log("image queries", len(queries), "candidate pairs", len(pairs))

    cache_path = os.path.join(DATA, "equivalents_cache.jsonl")
    cache = {}
    if os.path.exists(cache_path):
        for line in open(cache_path):
            r = json.loads(line)
            cache[(r["target"], r["candidate"])] = r["same"]
    todo = [p for p in pairs if p not in cache]
    gq.log("to judge", len(todo))

    llm = gq.Llm(a.llm_url, a.model, gq.api_key(a.api_key_env))
    peek = gq.Mcp(a.eidx, cat)
    lock = threading.Lock()

    def judge(pair):
        t, c = pair
        img_a, mime_a = peek.keyframe(t)
        img_b, mime_b = peek.keyframe(c)
        if not img_a or not img_b:
            same = False
        else:
            reply = llm.chat(PROMPT, img_a, mime_a or "image/jpeg", max_tokens=20, temperature=0.0,
                             images=[(img_b, mime_b or "image/jpeg")])
            same = bool((gq.parse_json(reply) or {}).get("same"))
        with lock:
            cache[pair] = same
            with open(cache_path, "a") as f:
                f.write(json.dumps({"target": t, "candidate": c, "same": same}) + "\n")

    done = 0
    with ThreadPoolExecutor(a.workers) as ex:
        for _ in ex.map(judge, todo):
            done += 1
            if done % 100 == 0:
                gq.log("judged", done, "/", len(todo))

    labels = {}
    for qid, tids in targets_of.items():
        same = sorted({id2loc[c] for (t, c) in pairs if t in tids and cache.get((t, c))})
        if same:
            labels[qid] = same
    out = {"schema": 1, "floor": a.floor, "per_target": a.per_target, "model": a.model,
           "queries_sha256": file_sha256(a.queries), "equivalent_locators": labels}
    with open(a.out, "w") as f:
        json.dump(out, f)
    n_pairs_same = sum(1 for p in pairs if cache.get(p))
    gq.log("pairs judged same", n_pairs_same, "/", len(pairs), "| queries with equivalents",
           len(labels), "/", len(queries), "| wrote", os.path.basename(a.out))


def file_sha256(path):
    import hashlib
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


if __name__ == "__main__":
    main()
