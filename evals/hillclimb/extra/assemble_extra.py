#!/usr/bin/env python3
"""Assemble $H/queries_extra.json (+ equivalents_extra.json with exact-copy rule only) from the kept AV and negative sets."""
from common import *
def main():
    av = json.load(open(H + "/extra_av_kept.json")); neg = json.load(open(H + "/extra_neg_kept.json"))
    qs = []
    for q in av:
        q = dict(q); q.pop("item", None); qs.append(q)
    for n in neg:
        qs.append(dict(modality="negative", style="negative", query=n["query"], expected_locators=[], approximate=True, neg_theme=n["neg_theme"]))
    rnd = random.Random(SEED + 2); by = collections.defaultdict(list)
    for q in qs: by[(q["modality"], q["style"], q.get("source_kind", ""))].append(q)
    for k in sorted(by):
        g = by[k]; rnd.shuffle(g)
        for n, q in enumerate(g): q["split"] = "dev" if n % 2 == 0 else "test"
    rnd.shuffle(qs)
    for n, q in enumerate(qs): q["id"] = "x%04d" % (n + 1)
    meta = dict(seed=SEED, generator_model=MODEL, supplementary=True, base_queries_file="queries.json",
                snapshot="catalog.sqlite (hillclimb snapshot, read-only)", generator="/tmp/eidx-evalgrow/gen_av.py + gen_neg.py + assemble_extra.py",
                settings=dict(av_quota=dict(transcript_queries_per_item=4, ocr_items=48, visual_items=62), av_final_cap=dict(transcript=10, ocr=24, visual=28),
                              av_max_queries_per_item=4, av_visual_neardup_cos=0.95, judge="same prompt as generate_queries.py (matches, specific>=3, no filename leak)",
                              gen_temperature=0.7, judge_temperature=0.0, keyframe_max_dim=768,
                              negatives="themed LLM candidates, verified: none of semantic+lexical top-10 judged a match (judge temp 0)",
                              negative_themes=8, split="alternating after seeded shuffle per (modality, style, source_kind)"))
    json.dump({"seed": SEED, "generator_model": MODEL, "meta": meta, "queries": qs}, open(H + "/queries_extra.json", "w"), indent=1)
    sha = hashlib.sha256(open(H + "/queries_extra.json", "rb").read()).hexdigest()
    json.dump({"queries_sha256": sha, "note": "empty on purpose: exact-copy rule applies, no near-dup labels", "equivalent_locators": {}}, open(H + "/equivalents_extra.json", "w"))
    c = collections.Counter((q["modality"], q.get("source_kind", "-"), q["split"]) for q in qs)
    print("total", len(qs), "sha", sha[:12]); print(sorted(c.items()))
    print("style x split", sorted(collections.Counter((q["modality"], q["style"], q["split"]) for q in qs).items()))
    print("av items", len({tuple(q["expected_locators"]) for q in qs if q["modality"] == "av"}), "media_kind", collections.Counter(q["media_kind"] for q in qs if q["modality"] == "av"),
          "max q/item", max(collections.Counter(q["expected_locators"][0] for q in qs if q["modality"] == "av").values()))
main()
