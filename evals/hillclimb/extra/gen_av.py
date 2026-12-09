#!/usr/bin/env python3
"""Generate supplementary AV positives (local oMLX only). Output counts only.
Reuses generate_queries.py's Llm/Mcp/STYLE_TEXT/filters; adds OCR and keyframe-only tiers because only
3 unused items have a usable transcript. Caches: $H/extra_gen_cache.jsonl, $H/extra_judge_cache.jsonl."""
from common import *
import av_pool
from concurrent.futures import ThreadPoolExecutor

QUOTA = {"T": 4, "O": 48, "V": 62}          # T = max queries per transcript item; O/V = items sampled
FINAL = {"T": 10, "O": 24, "V": 28}         # max kept per source kind
STYLES = {"T": ["vague_paraphrase", "partial_memory", "short_keywords", "question"],
          "O": ["vague_paraphrase", "partial_memory", "short_keywords", "question", "visual_description"],
          "V": ["visual_description", "partial_memory", "short_keywords", "question"]}
KIND = {"T": "transcript", "O": "ocr", "V": "visual"}

def main():
    L = llm(); rnd = random.Random(SEED)
    db, items, pools, near, excl, used = av_pool.build()
    mcp = gq.Mcp(EIDX, CAT_LEX)
    plan = []
    for k in ("T", "O", "V"):
        pool = list(pools[k]); rnd.shuffle(pool)
        if k == "T":
            for n0, (iid, segs) in enumerate(pool):
                pick = rnd.sample(segs, min(QUOTA["T"], len(segs)))
                for n, sg in enumerate(pick):
                    plan.append(dict(item=iid, tier=k, style=STYLES[k][(n + n0) % 4], payload=sg))
        else:
            for n, (iid, pl) in enumerate(pool[:QUOTA[k]]):
                plan.append(dict(item=iid, tier=k, style=STYLES[k][n % len(STYLES[k])], payload=pl))
    print("planned", collections.Counter(p["tier"] for p in plan), flush=True)
    gpath, jpath = H + "/extra_gen_cache.jsonl", H + "/extra_judge_cache.jsonl"
    cache = jl_load(gpath, lambda r: (r["item"], r["style"])); jc = jl_load(jpath, lambda r: (r["item"], r["style"]))
    lk = threading.Lock()

    def prompt(p):
        head = "You are helping build a search-quality test. A person owns a large personal collection of files and wants to find ONE video or audio recording again. Write the query they would type or say.\n"
        if p["tier"] == "T": body = f"Transcript excerpt of the recording:\n\"\"\"\n{p['payload'][1][:1500]}\n\"\"\""
        elif p["tier"] == "O": body = f"Text visible on screen in the video (OCR):\n\"\"\"\n{p['payload'][:2200]}\n\"\"\"\nOne frame of the video is also attached."
        else: body = "One frame of the video is attached (the video has no known speech or on-screen text)."
        return head + body + f"\n\nQuery style: {gq.STYLE_TEXT[p['style']]}\nThe query must identify this one item among thousands. Never include a file name or path. Reply with ONLY JSON: {{\"query\": \"...\"}}"

    def gen(p):
        k = (p["item"], p["style"])
        if k in cache: return cache[k]
        img = mime = None
        if p["tier"] != "T":
            img, mime = mcp.keyframe(p["item"], 768)
            if not img: return None
        j = gq.parse_json(L.chat(prompt(p), img, mime or "image/jpeg", max_tokens=120))
        if not j or not isinstance(j.get("query"), str): return None
        rec = dict(item=p["item"], style=p["style"], tier=p["tier"], query=j["query"].strip().strip('"'),
                   seg=[p["payload"][0], p["payload"][1]] if p["tier"] == "T" else None)
        with lk: cache[k] = rec; open(gpath, "a").write(json.dumps(rec) + "\n")
        return rec
    with ThreadPoolExecutor(3) as ex: res = list(ex.map(lambda p: _safe(gen, p), plan))
    gens = [r for r in res if r]; print("generated ok", len(gens), "failed", len(res) - len(gens), flush=True)
    pby = {(p["item"], p["style"]): p for p in plan}

    def judge(g):
        k = (g["item"], g["style"])
        if k in jc: return jc[k]
        p = pby[k]
        if g["tier"] == "T": body = f"Transcript excerpt:\n\"\"\"\n{g['seg'][1][:1500]}\n\"\"\""
        elif g["tier"] == "O": body = f"On-screen text of the video:\n\"\"\"\n{p['payload'][:2500]}\n\"\"\"\nA frame is attached."
        else: body = "One frame of the video is attached."
        img = mime = None
        if g["tier"] != "T": img, mime = mcp.keyframe(g["item"], 768)
        pr = (f"A person is searching a large personal file collection for ONE item. They typed this query:\n\"{g['query']}\"\n\n{body}\n\n"
              "Judge the query. Reply ONLY JSON: {\"matches\": true|false (does the item plausibly fit what the query describes), "
              "\"specific\": 1-5 (5 = clearly identifies this one item, 3 = narrows to a handful of items, 1 = would match countless unrelated items such as 'a photo of a person' or 'a document'), "
              "\"leaks_filename\": true|false}")
        j = gq.parse_json(L.chat(pr, img, mime or "image/jpeg", max_tokens=80, temperature=0.0)) or {}
        rec = dict(item=g["item"], style=g["style"], matches=bool(j.get("matches")), specific=int(j.get("specific", 0) or 0), leaks=bool(j.get("leaks_filename")))
        with lk: jc[k] = rec; open(jpath, "a").write(json.dumps(rec) + "\n")
        return rec

    drop = collections.Counter(); pre = []
    for g in gens:
        it = items[g["item"]]; q = g["query"]; p = pby[(g["item"], g["style"])]; n = len(q.split())
        if not q or n < 2 or n > 30: drop["bad_length"] += 1; continue
        stem = re.sub(r"\.[A-Za-z0-9]+$", "", it["rel"].rsplit("/", 1)[-1])
        shared = {t for t in gq.toks(q) if len(t) >= 5 and t not in gq.STOP and t not in gq.GENERIC_NAME} & set(gq.toks(stem))
        if len(shared) >= 2 or (shared and g["style"] in ("vague_paraphrase", "visual_description")): drop["filename_copy"] += 1; continue
        src = g["seg"][1] if g["tier"] == "T" else (p["payload"] if g["tier"] == "O" else "")
        if g["style"] == "vague_paraphrase" and src:
            qt = gq.content_toks(q); ov = len(qt & set(gq.toks(src))) / max(1, len(qt)); g["lex_overlap"] = round(ov, 2)
            if ov > 0.5: drop["copied_text"] += 1; continue
        pre.append(g)
    with ThreadPoolExecutor(3) as ex: vs = list(ex.map(lambda g: _safe(judge, g), pre))
    kept = []
    for g, v in zip(pre, vs):
        if v is None: drop["judge_error"] += 1; continue
        if not v["matches"]: drop["judge_mismatch"] += 1; continue
        if v["specific"] < 3: drop["judge_generic"] += 1; continue
        if v["leaks"]: drop["judge_filename"] += 1; continue
        g["specific"] = v["specific"]; kept.append(g)
    uniq = {}
    for g in kept: uniq.setdefault(g["query"].lower(), g)
    drop["dup_query"] += len(kept) - len(uniq); kept = list(uniq.values())
    # also drop queries identical to an existing query
    ex_q = {x["query"].lower() for x in json.load(open(H + "/queries.json"))["queries"]}
    before = len(kept); kept = [g for g in kept if g["query"].lower() not in ex_q]; drop["dup_of_existing"] += before - len(kept)
    # cap per source kind, style-balanced, one query per item first (seeded)
    capr = random.Random(SEED + 3); final = []
    for k in ("T", "O", "V"):
        grp = [g for g in kept if g["tier"] == k]; capr.shuffle(grp)
        if len(grp) > FINAL[k]:
            used_items, pick = set(), []
            for second in (False, True):
                for g in list(grp):
                    if len(pick) >= FINAL[k]: break
                    if g in pick: continue
                    if second or g["item"] not in used_items: pick.append(g); used_items.add(g["item"])
            grp = pick
        final += grp
    out = []
    for g in final:
        it = items[g["item"]]
        exp = [it["locator"]] + [items[j]["locator"] for j in near.get(g["item"], []) if j in items]
        q = dict(modality="av", style=g["style"], query=g["query"], expected_locators=exp, source_id=it["src"],
                 media_kind=it["kind"], specific=g["specific"], source_kind=KIND[g["tier"]], item=g["item"])
        if g.get("lex_overlap") is not None: q["lex_overlap"] = g["lex_overlap"]
        if g["tier"] == "T" and g["seg"][0] is not None: q["expected_segment_ids"] = [g["seg"][0]]
        out.append(q)
    json.dump(out, open(H + "/extra_av_kept.json", "w"), indent=1)
    print("drops", dict(drop), "kept", len(kept), "final", collections.Counter(q["source_kind"] for q in out),
          "items", len({q["item"] for q in out}), "styles", collections.Counter(q["style"] for q in out), flush=True)
    mcp.p.kill()

def _safe(f, x):
    try: return f(x)
    except Exception as e: print("error", type(e).__name__); return None

if __name__ == "__main__": main()
