#!/usr/bin/env python3
"""Generate and verify supplementary negatives ("not in the library"), local models only. Prints counts only.
Candidates come from themed prompts with NO library content; each is verified by running eidx search
(semantic and lexical configs, top-10 each) and asking the local judge whether any returned item matches.
Caches: $H/extra_neg_raw.jsonl (raw generations), $H/extra_neg_verify.jsonl (per query-item judge verdicts)."""
from common import *
from concurrent.futures import ThreadPoolExecutor

THEMES = [
 "personal photos (family events, trips, pets, hobbies, food, vehicles)",
 "phone screenshots (chats, apps, settings, receipts, maps, social posts, error messages)",
 "documents (PDFs: contracts, manuals, invoices, tax forms, school work, medical or insurance letters, resumes)",
 "text notes and writing (journals, plans, lists, drafts, recipes, meeting notes)",
 "video clips (events, tutorials, screen recordings, travel, kids and pets)",
 "audio recordings (voice memos, interviews, lectures, calls, music practice)",
 "work and hobby projects (code, spreadsheets, designs, presentations, 3D prints, woodworking, gardening)",
 "purchases, bookings and admin (orders, tickets, warranties, rentals, subscriptions, visas)",
]
FORMS = ["short keyword search (2-4 words)", "natural question to an assistant", "vague half-remembered description", "visual description of what the picture looks like"]
N_PER = 22; WANT = 60

def main():
    L = llm(); rnd = random.Random(SEED + 11)
    rawp, verp = H + "/extra_neg_raw.jsonl", H + "/extra_neg_verify.jsonl"
    raw = jl_load(rawp, lambda r: r["theme"])
    for n, th in enumerate(THEMES):
        if th in raw: continue
        p = (f"Write {N_PER} diverse search queries a person might type into a search over their own personal files, about {th}. "
             "Each query should sound like something a real person would plausibly look for, but must contain concrete invented specifics "
             "(a named place, brand, model, person, event, number or date) so that it is very unlikely to match any file in a typical individual's library. "
             f"Mix these forms: {'; '.join(FORMS)}. No file names. Reply ONLY JSON: {{\"queries\": [\"...\"]}}")
        j = gq.parse_json(L.chat(p, max_tokens=1800, temperature=0.9)) or {}
        qs = [q.strip() for q in j.get("queries", []) if isinstance(q, str) and q.strip()]
        raw[th] = dict(theme=th, queries=qs); open(rawp, "a").write(json.dumps(raw[th]) + "\n")
    cands = []
    seen = {q["query"].lower() for q in json.load(open(H + "/queries.json"))["queries"]}
    seen |= {q.lower() for q in json.load(open(H + "/negatives.json"))}
    pre = collections.Counter(); sets = []
    for th in THEMES:
        for q in raw[th]["queries"]:
            t = set(gq.toks(q))
            if q.lower() in seen: pre["dup_exact"] += 1; continue
            if len(q.split()) < 2 or len(q.split()) > 30: pre["bad_length"] += 1; continue
            if any(len(t & s) / max(1, len(t | s)) >= 0.6 for s in sets): pre["dup_near"] += 1; continue
            seen.add(q.lower()); sets.append(t); cands.append((th, q))
    print("raw candidates", sum(len(r["queries"]) for r in raw.values()), "pre-filter drops", dict(pre), "candidates", len(cands), flush=True)
    rnd.shuffle(cands)

    db = snapshot_db(); mcp = gq.Mcp(EIDX, CAT_LEX)
    kinds = {r[0]: r[1] for r in db.execute("select id,media_kind from items")}
    txt = collections.defaultdict(list)
    for iid, kind, c in db.execute("select item_id,kind,content from interpretations where kind in ('ocr','text','pdf_text','transcript','locator_summary') order by item_id,segment_id,id"):
        txt[iid].append(c)
    srch = [Search(CAT_SEM, True), Search(CAT_LEX, False)]
    for s in srch: s.search("warmup")
    ver = jl_load(verp, lambda r: (r["q"], r["item"])); lk = threading.Lock()

    def judge(q, iid):
        k = (q, iid)
        if k in ver: return ver[k]["match"]
        body = "\n".join(txt.get(iid, []))[:1500]; img = mime = None
        if kinds.get(iid) in ("image", "video"): img, mime = mcp.keyframe(iid, 512)
        pr = (f"A person typed this search query over their personal file collection:\n\"{q}\"\n\nHere is one file returned by the search.\n"
              f"{('Extracted text:' + chr(10) + chr(34)*3 + chr(10) + body + chr(10) + chr(34)*3) if body else 'It has no extracted text.'}\n"
              f"{'The image (or a video frame) is attached.' if img else ''}\n\n"
              "Does this file match the query, i.e. is it something the person could be looking for with this query (same main subject)? "
              "Be strict about specifics but treat a clear match of the main subject as a match. Reply ONLY JSON: {\"match\": true|false}")
        j = gq.parse_json(L.chat(pr, img, mime or "image/jpeg", max_tokens=30, temperature=0.0)) or {}
        m = bool(j.get("match"))
        with lk: ver[k] = dict(q=q, item=iid, match=m); open(verp, "a").write(json.dumps(ver[k]) + "\n")
        return m

    def verify(c):
        th, q = c; ids = []
        for s in srch:
            for i in s.search(q, 10)[0]:
                if i not in ids: ids.append(i)
        for iid in ids:
            if judge(q, iid): return dict(theme=th, query=q, ok=False, n_checked=len(ids))
        return dict(theme=th, query=q, ok=True, n_checked=len(ids))
    def safe(c):
        try: return verify(c)
        except Exception as e: print("error", type(e).__name__, flush=True); return None
    with ThreadPoolExecutor(3) as ex: res = [r for r in ex.map(safe, cands) if r]
    ok = [r for r in res if r["ok"]]
    print("verified", len(res), "passed", len(ok), "rejected(judge found a match)", len(res) - len(ok),
          "mean items checked", round(sum(r["n_checked"] for r in res) / max(1, len(res)), 1), flush=True)
    print("passed per theme", collections.Counter(THEMES.index(r["theme"]) for r in ok), flush=True)
    # themes are balanced by taking round-robin from passed list in seeded order
    byt = collections.defaultdict(list)
    for r in ok: byt[r["theme"]].append(r)
    final = []
    while len(final) < WANT and any(byt.values()):
        for th in THEMES:
            if byt[th] and len(final) < WANT: final.append(byt[th].pop(0))
    json.dump([dict(query=r["query"], neg_theme=THEMES.index(r["theme"])) for r in final], open(H + "/extra_neg_kept.json", "w"), indent=1)
    print("final negatives", len(final), flush=True)
    for s in srch: s.close()
    mcp.p.kill()

if __name__ == "__main__": main()
