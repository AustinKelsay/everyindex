#!/usr/bin/env python3
"""Label near-duplicates of each known-item image target, so the gate counts them as hits.

Known-item queries name one Item. When a snapshot adds a burst shot, a retake or an edited
copy of that photo (or a second capture of the same screen), returning it first is not a
search failure. This script finds look-alike candidates for every photo and screenshot target
(Clipstral cosine >= --floor, at most --per-target), asks the local vision model whether each
candidate is the same shot or screen, and writes the confirmed ones to an equivalents file
that `run_eval.py` reads.

  label_equivalents.py --catalog "$H/catalog.sqlite" --eidx target/release/eidx

Audio/video (--av): the same method for the supplementary set's audio/video targets, with
video candidates only (audio has no visual vector, so audio-only targets get no labels). A
candidate counts only when the model says "same clip" in BOTH orders (A vs B and B vs A).
Candidates come from Clipstral cosine alone, never from search results. The labels are merged
into the existing --out file (existing labels are kept), and verdicts are cached in
$H/equivalents_cache_av.jsonl.

  label_equivalents.py --av --catalog "$H/catalog.sqlite" --eidx target/release/eidx \
      --queries "$H/queries_extra.json" --out "$H/equivalents_extra.json"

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

AV_PROMPT = (
    "Image A is a frame from a video clip someone is looking for in their personal library. Image B is "
    "a frame from another clip in the same library.\n"
    "Is B the same clip as A, or a near-identical copy of it: the same shot of the same moment and "
    "subject (a re-export, a re-encode, a trimmed or resized copy, or a second take seconds apart with "
    "essentially the same content)? Someone looking for A would accept B.\n"
    "Answer false for a different moment at the same place, different people or objects that look "
    "alike, or a different scene from the same event.\n"
    'Reply ONLY JSON: {"same": true|false}'
)


def merge_labels(existing, new):
    """Union of two {query_id: [locator, ...]} maps. Existing labels are always kept."""
    out = {k: sorted(set(v)) for k, v in existing.items()}
    for k, v in new.items():
        out[k] = sorted(set(out.get(k, [])) | set(v))
    return out


def combine_vectors(item_level, segment_level):
    """One vector per item. An item-level vector wins; otherwise the mean of the item's segment vectors.

    Videos whose picture was embedded per segment (keyframes) have no item-level vector, so looking
    only at item-level vectors would drop them as targets and as candidates.
    """
    out = dict(item_level)
    for item, vs in segment_level.items():
        if item not in out and vs:
            n = len(vs)
            out[item] = [sum(v[k] for v in vs) / n for k in range(len(vs[0]))]
    return out


def load_av_vectors(db, item_ids):
    """Clipstral vectors for audio/video items: item-level, else the mean of segment vectors."""
    import numpy as np
    rows = db.execute("select e.item_id, e.segment_id, r.chunk_id, r.chunk_offset from embeddings e "
                      "join vec_embeddings_rowids r on r.rowid=e.id").fetchall()
    chunks, item_level, seg_level = {}, {}, {}
    for item_id, seg_id, cid, off in rows:
        if item_id not in item_ids:
            continue
        if cid not in chunks:
            blob = db.execute("select vectors from vec_embeddings_vector_chunks00 where rowid=?", (cid,)).fetchone()[0]
            chunks[cid] = np.frombuffer(blob, dtype=np.float32).reshape(-1, 1024)
        v = chunks[cid][off]
        if seg_id is None:
            item_level[item_id] = v
        else:
            seg_level.setdefault(item_id, []).append(v)
    return {i: np.asarray(v, dtype=np.float32) for i, v in combine_vectors(item_level, seg_level).items()}


def same_in_both_orders(cache, a, b):
    """True only when the cache holds a 'same' verdict for (a, b) and for (b, a)."""
    return bool(cache.get((a, b))) and bool(cache.get((b, a)))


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
    ap.add_argument("--av", action="store_true",
                    help="label audio/video targets (video candidates, judged in both orders), merged into --out")
    a = ap.parse_args()
    import numpy as np

    live = os.path.realpath(os.path.expanduser("~/.local/share/everyindex/catalog.sqlite"))
    cat = os.path.realpath(os.path.expanduser(a.catalog))
    if cat == live:
        sys.exit("refusing to run against the live catalog; snapshot it first (see README)")
    db = sqlite3.connect("file:%s?mode=ro" % cat, uri=True, check_same_thread=False)
    loc2id = {l: i for l, i in db.execute("select locator, id from items")}
    id2loc = {i: l for l, i in loc2id.items()}
    kind = "video" if a.av else "image"
    images = {i for (i,) in db.execute("select id from items where media_kind = ? and status = 'active'", (kind,))}
    vecs = load_av_vectors(db, images) if a.av else gq.load_vectors(db, images)
    ids = np.array(sorted(vecs))
    mat = np.stack([vecs[i] for i in ids])
    mat = mat / np.linalg.norm(mat, axis=1, keepdims=True)
    row = {int(i): n for n, i in enumerate(ids)}

    queries = [q for q in json.load(open(a.queries))["queries"] if q["modality"] in (("av",) if a.av else IMAGE_MODALITIES)]
    pairs = {}  # (target_id, candidate_id) -> None, in a stable order
    targets_of = {}
    n_targets = set()
    for q in queries:
        tids = [loc2id[l] for l in q["expected_locators"] if l in loc2id and loc2id[l] in row]
        targets_of[q["id"]] = tids
        n_targets.update(tids)
        for t in tids:
            sims = mat @ mat[row[t]]
            order = np.argsort(-sims)
            picked = [int(ids[k]) for k in order[: a.per_target + 1]
                      if int(ids[k]) != t and sims[k] >= a.floor][: a.per_target]
            for c in picked:
                pairs[(t, c)] = None
    gq.log("av" if a.av else "image", "queries", len(queries), "| targets with a visual vector", len(n_targets),
           "| candidate pairs", len(pairs))

    cache_path = os.path.join(DATA, "equivalents_cache_av.jsonl" if a.av else "equivalents_cache.jsonl")
    cache = {}
    if os.path.exists(cache_path):
        for line in open(cache_path):
            r = json.loads(line)
            cache[(r["target"], r["candidate"])] = r["same"]
    if a.av:  # judge each pair in both orders; the cache holds one verdict per ordered pair
        wanted = list(pairs) + [(c, t) for (t, c) in pairs]
        todo = list(dict.fromkeys(p for p in wanted if p not in cache))
    else:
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
            reply = llm.chat(AV_PROMPT if a.av else PROMPT, img_a, mime_a or "image/jpeg", max_tokens=20, temperature=0.0,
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

    def is_same(t, c):
        return same_in_both_orders(cache, t, c) if a.av else bool(cache.get((t, c)))

    labels = {}
    for qid, tids in targets_of.items():
        same = sorted({id2loc[c] for (t, c) in pairs if t in tids and is_same(t, c)})
        if same:
            labels[qid] = same
    kept = {}
    if a.av and os.path.exists(a.out):
        old = json.load(open(a.out))
        if old.get("queries_sha256") != file_sha256(a.queries):
            sys.exit("existing --out was labelled for a different queries file")
        kept = old.get("equivalent_locators", {})
        labels = merge_labels(kept, labels)
    out = {"schema": 1, "floor": a.floor, "per_target": a.per_target, "model": a.model, "av": a.av,
           "queries_sha256": file_sha256(a.queries), "equivalent_locators": labels}
    with open(a.out, "w") as f:
        json.dump(out, f)
    n_pairs_same = sum(1 for (t, c) in pairs if is_same(t, c))
    gq.log("pairs judged same", n_pairs_same, "/", len(pairs), "| queries with equivalents",
           len(labels), "/", len(queries), "| wrote", os.path.basename(a.out))
    if a.av:
        groups = {}
        for q in queries:
            g = groups.setdefault((q["split"], q.get("source_kind", "-")), [0, 0, 0])
            g[0] += 1
            g[1] += bool(targets_of[q["id"]])
            g[2] += q["id"] in labels and q["id"] not in kept
        for k in sorted(groups):
            gq.log("split/group", k[0], k[1], "queries", groups[k][0], "with vector", groups[k][1],
                   "gained equivalents", groups[k][2])


def file_sha256(path):
    import hashlib
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


if __name__ == "__main__":
    main()
