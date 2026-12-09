"""AV candidate pools (counts printed only when run directly)."""
from common import *
import numpy as np

def norm_hash(s): return hashlib.sha1(re.sub(r"\s+", " ", s[:2000]).strip().lower().encode()).hexdigest()

def build():
    db = snapshot_db()
    q = json.load(open(H + "/queries.json"))["queries"]
    used_locs = {l for x in q for l in x["expected_locators"]}
    items = {r[0]: dict(id=r[0], src=r[1], locator=r[2], rel=r[3], kind=r[4], hash=r[5]) for r in db.execute(
        "select id,source_id,locator,relative_path,media_kind,content_hash from items where status='active'")}
    used_ids = {i for i, it in items.items() if it["locator"] in used_locs}
    used_hashes = {items[i]["hash"] for i in used_ids if items[i]["hash"]}
    tx = collections.defaultdict(list); ocr = collections.defaultdict(list)
    for iid, kind, seg, c in db.execute("select item_id,kind,segment_id,content from interpretations where kind in ('transcript','ocr') order by item_id,segment_id,id"):
        (tx if kind == "transcript" else ocr)[iid].append((seg, c))
    embedded = {r[0] for r in db.execute("select distinct item_id from embeddings where segment_id is null")}
    av = {i: it for i, it in items.items() if it["kind"] in ("video", "audio")}
    excl = collections.Counter()
    pools = {"T": [], "O": [], "V": []}
    seen_hash = set(); seen_txt = set()
    for iid in sorted(av):
        it = av[iid]
        if iid in used_ids: excl["already_target"] += 1; continue
        if it["hash"] and it["hash"] in used_hashes: excl["exact_copy_of_target"] += 1; continue
        if it["hash"] and it["hash"] in seen_hash: excl["exact_copy_of_other_candidate"] += 1; continue
        t = tx.get(iid, [])
        segs = [(s, c) for s, c in t if len(c) >= 50]
        if not segs:
            full = " ".join(c for _, c in t)
            if len(full) >= 80: segs = [(None, full)]
        o = "\n".join(c for _, c in ocr.get(iid, []))
        if segs:
            pools["T"].append((iid, segs))
        elif len(o) >= 60:
            h = norm_hash(o)
            if h in seen_txt: excl["dup_ocr"] += 1; continue
            seen_txt.add(h); pools["O"].append((iid, o))
        elif iid in embedded:
            pools["V"].append((iid, ""))
        else: excl["no_text_no_embedding"] += 1; continue
        if it["hash"]: seen_hash.add(it["hash"])
    # near-duplicate clusters (Clipstral >= 0.95), as generate_queries does for photos
    vecs = gq.load_vectors(db, {i for p in pools.values() for i, _ in p} | used_ids)
    ids = sorted(vecs); M = np.stack([vecs[i] for i in ids]); M /= np.linalg.norm(M, axis=1, keepdims=True) + 1e-9
    S = M @ M.T; np.fill_diagonal(S, 0)
    near = {ids[i]: [ids[j] for j in np.nonzero(S[i] >= 0.95)[0]] for i in range(len(ids))}
    # a candidate that is a near-dup of an existing target is dropped (would collide with that target's answer set)
    for k in ("O", "V"):
        keep = []
        for iid, pl in pools[k]:
            if any(j in used_ids for j in near.get(iid, [])): excl["neardup_of_existing_target"] += 1; continue
            if len(near.get(iid, [])) > 4: excl["big_dup_cluster"] += 1; continue
            keep.append((iid, pl))
        pools[k] = keep
    return db, items, pools, near, excl, used_ids

if __name__ == "__main__":
    db, items, pools, near, excl, used = build()
    print({k: len(v) for k, v in pools.items()}, dict(excl))
    print("T items kinds", [items[i]["kind"] for i, _ in pools["T"]], "segs", [len(s) for _, s in pools["T"]])
    print("O/V kinds", {k: collections.Counter(items[i]["kind"] for i, _ in pools[k]) for k in "OV"})
    print("O/V sources", {k: collections.Counter(items[i]["src"][:6] for i, _ in pools[k]) for k in "OV"})
    print("near-dup counts V", collections.Counter(len(near.get(i, [])) for i, _ in pools["V"]))
