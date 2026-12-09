#!/usr/bin/env python3
"""Numbers-only quality check of queries_extra.json: (a) judge re-ask agreement, (b) 4-way discrimination accuracy for AV positives."""
from common import *
from concurrent.futures import ThreadPoolExecutor
def main():
    L = llm(); db = snapshot_db(); mcp = gq.Mcp(EIDX, CAT_LEX)
    Q = json.load(open(H + "/queries_extra.json"))["queries"]; av = [q for q in Q if q["modality"] == "av"]
    loc2id = {l: i for i, l in db.execute("select id,locator from items")}
    tx = collections.defaultdict(list)
    for iid, c in db.execute("select item_id,content from interpretations where kind='transcript' order by item_id,segment_id"): tx[iid].append(c)
    pool = {k: [] for k in ("transcript", "ocr", "visual")}
    for q in av: pool[q["source_kind"]].append(loc2id[q["expected_locators"][0]])
    others = {r[0] for r in db.execute("select id from items where status='active' and media_kind='video'")}
    rnd = random.Random(SEED + 99)
    def one(q):
        tid = loc2id[q["expected_locators"][0]]; sk = q["source_kind"]
        # (a) re-ask
        img = mime = None; seg = (q.get("expected_segment_ids") or [None])[0]
        if sk == "transcript":
            r = db.execute("select content from interpretations where item_id=? and kind='transcript' and segment_id is ?", (tid, seg)).fetchone()
            body = f"Transcript excerpt:\n\"\"\"\n{(r[0] if r else '')[:1500]}\n\"\"\""
        else:
            body = "A frame of the video is attached."; img, mime = mcp.keyframe(tid, 768)
        j = gq.parse_json(L.chat(f"Does this search query describe the item below? Query: \"{q['query']}\"\n\n{body}\nReply ONLY JSON: {{\"yes\": true|false}}", img, mime or "image/jpeg", max_tokens=20, temperature=0.0)) or {}
        agree = bool(j.get("yes"))
        # (b) 4-way discrimination among same-kind items
        cand = [i for i in (pool[sk] if sk != "visual" else sorted(others)) if i != tid]
        ds = random.Random(SEED * 7 + int(q["id"][1:])).sample(cand, 3); opts = [tid] + ds
        random.Random(SEED + int(q["id"][1:])).shuffle(opts)
        parts = []; imgs = []
        for n, o in enumerate(opts):
            if sk == "transcript": parts.append(f"Option {n+1}:\n" + " ".join(tx[o])[:700])
            else:
                b, m = mcp.keyframe(o, 512); imgs.append((b, m)); parts.append(f"Option {n+1}: (image {n+1})")
        pr = f"A person typed this query to find one video/audio:\n\"{q['query']}\"\n\nWhich option is it?\n" + "\n".join(parts) + "\nDo not explain. Output exactly one JSON object like {\"answer\": 2} and nothing else."
        j2 = gq.parse_json(L.chat(pr, None, "image/jpeg", max_tokens=60, temperature=0.0, images=imgs)) or {}
        return sk, agree, j2.get("answer") == opts.index(tid) + 1
    def safe(q):
        try: return one(q)
        except Exception as e: print("err", type(e).__name__); return None
    with ThreadPoolExecutor(3) as ex: res = [r for r in ex.map(safe, av) if r]
    for sk in ("transcript", "ocr", "visual", None):
        r = [x for x in res if sk is None or x[0] == sk]
        print(sk or "all", "n", len(r), "reask_agree", round(sum(x[1] for x in r) / max(1, len(r)), 3), "pick1of4_acc", round(sum(x[2] for x in r) / max(1, len(r)), 3))
    mcp.p.kill()
main()
