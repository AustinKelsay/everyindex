#!/usr/bin/env python3
"""Generate a known-item retrieval query set over a Catalog snapshot using LOCAL models only.

PRIVACY: reads private content strictly inside this process and sends it only to a
local OpenAI-compatible vision model server (default oMLX at 127.0.0.1:8000). Prints
only counts. All outputs go to --out-dir, which must live outside the git repo.
See evals/hillclimb/README.md for the full workflow.

  uv run --with numpy evals/hillclimb/generate_queries.py \
      --catalog "$H/catalog.sqlite" --out-dir "$H" --eidx target/release/eidx

Stages (resumable; raw generations cached in <out-dir>/gen_cache.jsonl, judge verdicts
in judge_cache.jsonl, negatives in negatives.json, so a re-run with the same seed
reproduces queries.json byte for byte without calling the model again):
  1 pick candidates per modality  2 generate one query per candidate/style
  3 programmatic + LLM-judge filtering  4 dev/test split  5 write queries.json
"""
import argparse, base64, collections, hashlib, json, os, random, re, sqlite3, subprocess, sys, threading, time, urllib.request
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from replay import eval_env

STOP = set("this that with from have were been what when where which their there about would could should into some them then than those these your they just like also very more most other only over such will here does done each make made many much".split())

STYLE_TEXT = {
    "vague_paraphrase": "Describe, in your own words and WITHOUT copying rare words, names, numbers, or exact phrases from the item, what it is about (6-14 words). Use general vocabulary a person would use when they only vaguely remember it.",
    "partial_memory": "Write it the way someone half-remembers it, starting with something like 'that screenshot where', 'the file about', 'that video where' or 'the note I made about' (8-18 words). Do not copy rare words verbatim.",
    "short_keywords": "Write a terse 2-4 word keyword-style search (no punctuation, no full sentence).",
    "question": "Write it as a natural question the person would ask an assistant, e.g. 'where is the ...' or 'which ... had ...' (8-18 words).",
    "visual_description": "Describe what the picture LOOKS like (scene, objects, colors, setting) as a person would when trying to recall it, 6-16 words, no filenames, no guessing dates or places unless obvious.",
}
ITEM_NOUN = {"doc": "document", "screenshot": "screenshot or image containing text", "photo": "photo", "av": "video or audio recording"}


GENERIC_NAME = set("screenshot screen shot image photo photos recording video audio document file notes note final draft copy export download untitled".split())


def now(): return time.strftime("%H:%M:%S")
def log(*a): print(now(), *a, flush=True)


class Llm:
    def __init__(self, url, model, key):
        self.url, self.model, self.key = url.rstrip("/"), model, key
    def chat(self, text, image_b64=None, mime="image/jpeg", max_tokens=300, temperature=0.7, images=()):
        """`images` adds further (base64, mime) pairs after `image_b64`, in order."""
        content = [{"type": "text", "text": text}]
        for b64, m in ([(image_b64, mime)] if image_b64 else []) + list(images):
            content.append({"type": "image_url", "image_url": {"url": f"data:{m};base64,{b64}"}})
        body = {"model": self.model, "max_tokens": max_tokens, "temperature": temperature,
                "chat_template_kwargs": {"enable_thinking": False},
                "messages": [{"role": "user", "content": content}]}
        headers = {"Content-Type": "application/json"}
        if self.key:
            headers["Authorization"] = "Bearer " + self.key
        req = urllib.request.Request(self.url + "/chat/completions", json.dumps(body).encode(), headers)
        for attempt in range(3):
            try:
                r = json.load(urllib.request.urlopen(req, timeout=600))
                return r["choices"][0]["message"].get("content") or ""
            except Exception:
                time.sleep(2 + attempt * 3)
        return ""


def parse_json(s):
    m = re.search(r"\{.*\}", s, re.S)
    if not m: return None
    try: return json.loads(m.group(0))
    except Exception: return None


class Mcp:
    """Short-lived eidx MCP server used only for peek keyframes (image bytes stay in-process)."""
    def __init__(self, eidx, catalog):
        self.p = subprocess.Popen([eidx, "--catalog", catalog, "mcp", "serve"], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=eval_env())
        self.lock = threading.Lock(); self.n = 0
        self.rpc("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "gen", "version": "1"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n"); self.p.stdin.flush()
    def rpc(self, method, params):
        with self.lock:
            self.n += 1
            self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}) + "\n"); self.p.stdin.flush()
            return json.loads(self.p.stdout.readline())
    def keyframe(self, item_id, dim=768):
        r = self.rpc("tools/call", {"name": "peek", "arguments": {"item_id": item_id, "views": ["keyframe"], "keyframe_max_dim": dim}})
        for c in (r.get("result") or {}).get("content", []):
            if c.get("type") == "image": return c["data"], c.get("mimeType", "image/jpeg")
        return None, None


def toks(s): return [t for t in re.findall(r"[a-z0-9]+", s.lower())]
def content_toks(s): return {t for t in toks(s) if len(t) >= 4 and t not in STOP}


def api_key(env_name):
    """Key from the named env var, else oMLX's own settings file, else none."""
    if os.environ.get(env_name):
        return os.environ[env_name]
    path = os.path.expanduser("~/.omlx/settings.json")
    if os.path.exists(path):
        return json.load(open(path)).get("auth", {}).get("api_key")
    return None


def load_vectors(db, item_ids):
    """Item-level visual embeddings (Clipstral, 1024 dims) for near-duplicate clustering."""
    import numpy as np
    rows = db.execute("select e.item_id, r.chunk_id, r.chunk_offset from embeddings e join vec_embeddings_rowids r on r.rowid=e.id where e.segment_id is null").fetchall()
    chunks = {}
    out = {}
    for item_id, cid, off in rows:
        if item_id not in item_ids: continue
        if cid not in chunks:
            blob = db.execute("select vectors from vec_embeddings_vector_chunks00 where rowid=?", (cid,)).fetchone()[0]
            chunks[cid] = np.frombuffer(blob, dtype=np.float32).reshape(-1, 1024)
        out[item_id] = chunks[cid][off]
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--catalog", required=True); ap.add_argument("--out-dir", required=True)
    ap.add_argument("--eidx", required=True); ap.add_argument("--model", default="Qwen3.6-35B-A3B-8bit")
    ap.add_argument("--llm-url", default="http://127.0.0.1:8000/v1", help="local OpenAI-compatible server")
    ap.add_argument("--api-key-env", default="OMLX_API_KEY")
    ap.add_argument("--seed", type=int, default=20261207)
    ap.add_argument("--n-doc", type=int, default=243); ap.add_argument("--n-screenshot", type=int, default=200)
    ap.add_argument("--n-photo", type=int, default=110); ap.add_argument("--n-av", type=int, default=50)
    ap.add_argument("--cap-doc", type=int, default=130); ap.add_argument("--cap-screenshot", type=int, default=110)
    ap.add_argument("--n-negative", type=int, default=25); ap.add_argument("--workers", type=int, default=3)
    a = ap.parse_args()
    import numpy as np
    live = os.path.realpath(os.path.expanduser("~/.local/share/everyindex/catalog.sqlite"))
    if os.path.realpath(os.path.expanduser(a.catalog)) == live:
        sys.exit("refusing to run against the live catalog; snapshot it first (see README)")
    out = os.path.abspath(os.path.expanduser(a.out_dir))
    repo = os.path.realpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
    if os.path.realpath(out) == repo or os.path.realpath(out).startswith(repo + os.sep):
        sys.exit("--out-dir must be outside the git repo (it holds private query text)")
    os.makedirs(out, exist_ok=True)
    llm = Llm(a.llm_url, a.model, api_key(a.api_key_env)); rnd = random.Random(a.seed)
    db = sqlite3.connect(f"file:{a.catalog}?mode=ro", uri=True)
    mcp = Mcp(a.eidx, a.catalog)

    # Apple Photos Sources hold camera photos; every other Source kind holds documents/screenshots.
    photo_sources = {r[0] for r in db.execute("select id from sources where kind='apple_photos'")}
    items = {r[0]: dict(id=r[0], src=r[1], photos=r[1] in photo_sources, locator=r[2], rel=r[3], kind=r[4], hash=r[5])
             for r in db.execute("select id,source_id,locator,relative_path,media_kind,content_hash from items where status='active'")}
    texts = collections.defaultdict(lambda: collections.defaultdict(list))
    for iid, kind, seg, content in db.execute("select item_id,kind,segment_id,content from interpretations order by item_id, segment_id, id"):
        texts[iid][kind].append((seg, content))
    embedded = {r[0] for r in db.execute("select distinct item_id from embeddings where segment_id is null")}

    # ---------- candidates ----------
    def norm_hash(s): return hashlib.sha1(re.sub(r"\s+", " ", s[:2000]).strip().lower().encode()).hexdigest()
    cands = {"doc": [], "screenshot": [], "photo": [], "av": []}
    seen = set()
    for iid, it in sorted(items.items()):
        t = texts[iid]
        if not it["photos"] and it["kind"] in ("pdf", "text"):
            body = "\n".join(c for _, c in t.get("pdf_text", []) + t.get("text", []))
            if len(body) >= 300 and (h := norm_hash(body)) not in seen:
                seen.add(h); cands["doc"].append((iid, body))
        elif it["kind"] == "image":
            ocr = "\n".join(c for _, c in t.get("ocr", []))
            if not it["photos"] or len(ocr) >= 60:
                if len(ocr) >= 60 and (h := norm_hash(ocr)) not in seen and (not it["photos"] or iid in embedded):
                    seen.add(h); cands["screenshot"].append((iid, ocr))
            elif iid in embedded and len(ocr) < 60:
                cands["photo"].append((iid, ocr))
        elif it["kind"] in ("video", "audio") and t.get("transcript"):
            segs = [(s, c) for s, c in t["transcript"] if len(c) >= 50]
            if not segs:
                full = " ".join(c for _, c in t["transcript"])
                if len(full) >= 80: segs = [(None, full)]
            if segs: cands["av"].append((iid, segs))
    log("candidate pools", {k: len(v) for k, v in cands.items()})

    # near-duplicate clusters among photos (cosine >= 0.95 on stored embeddings)
    pids = {i for i, _ in cands["photo"]} | {i for i, _ in cands["screenshot"] if items[i]["photos"]}
    vecs = load_vectors(db, pids)
    ids = sorted(vecs); M = np.stack([vecs[i] for i in ids]); M /= np.linalg.norm(M, axis=1, keepdims=True) + 1e-9
    S = M @ M.T; np.fill_diagonal(S, 0)
    near = {ids[i]: [ids[j] for j in np.nonzero(S[i] >= 0.95)[0]] for i in range(len(ids))}
    cands["photo"] = [(i, o) for i, o in cands["photo"] if i in near and len(near[i]) <= 4]
    log("photo pool after dup-cluster filter", len(cands["photo"]))

    quotas = {"doc": a.n_doc, "screenshot": a.n_screenshot, "photo": a.n_photo, "av": a.n_av}
    styles_by_mod = {
        "doc": ["vague_paraphrase", "partial_memory", "short_keywords", "question"],
        "screenshot": ["vague_paraphrase", "partial_memory", "short_keywords", "question", "visual_description"],
        "photo": ["visual_description", "partial_memory", "short_keywords", "question"],
        "av": ["vague_paraphrase", "partial_memory", "short_keywords", "question"],
    }
    # screenshots: favour the local-folder Sources (true screenshots) but include some Photos items
    plan = []
    for mod, pool in cands.items():
        pool = list(pool); rnd.shuffle(pool)
        if mod == "screenshot":
            pool.sort(key=lambda x: items[x[0]]["photos"])  # non-photos first
        if mod == "av":  # few items: up to 5 distinct segments each
            pool = [(iid, [sg]) for iid, segs in pool for sg in rnd.sample(segs, min(5, len(segs)))]
        for n, (iid, payload) in enumerate(pool[: quotas[mod]]):
            plan.append(dict(item=iid, modality=mod, style=styles_by_mod[mod][n % len(styles_by_mod[mod])], payload=payload))
        if mod == "doc":  # second query per document, different style
            for n, (iid, payload) in enumerate(pool[: quotas[mod]]):
                sty = styles_by_mod[mod]; plan.append(dict(item=iid, modality=mod, style=sty[(n + 2) % len(sty)], payload=payload))
    log("planned generations", len(plan))

    # ---------- generation (cached) ----------
    cache_path = os.path.join(out, "gen_cache.jsonl"); cache = {}
    if os.path.exists(cache_path):
        for l in open(cache_path):
            r = json.loads(l); cache[(r["item"], r["style"])] = r
    cl = threading.Lock()

    def build_prompt(p):
        mod = p["modality"]; noun = ITEM_NOUN[mod]
        head = f"You are helping build a search-quality test. A person owns a large personal collection of files and wants to find ONE {noun} again. Write the query they would type or say.\n"
        style = STYLE_TEXT[p["style"]]
        if mod == "photo":
            body = "The photo is attached."
        elif mod == "av":
            seg_text = p["seg_text"][:1500]; body = f"Transcript excerpt of the recording:\n\"\"\"\n{seg_text}\n\"\"\""
        else:
            t = p["payload"]; ex = t[:2200] + ("\n[...]\n" + t[len(t)//2: len(t)//2 + 700] if len(t) > 4000 else t[2200:3000])
            body = f"Extracted text of the {noun}:\n\"\"\"\n{ex}\n\"\"\""
            if mod == "screenshot": body += "\nThe image itself is also attached."
        return head + body + f"\n\nQuery style: {style}\nThe query must identify this one item among thousands. Never include a file name or path. Reply with ONLY JSON: {{\"query\": \"...\"}}"

    def gen(p):
        k = (p["item"], p["style"])
        if k in cache: return cache[k]
        if p["modality"] == "av":
            p["seg"], p["seg_text"] = p["payload"][0]
        img = mime = None
        if p["modality"] == "photo" or (p["modality"] == "screenshot" and p["style"] == "visual_description") or p["modality"] == "screenshot":
            img, mime = mcp.keyframe(p["item"])
            if p["modality"] == "photo" and not img: return None
        raw = llm.chat(build_prompt(p), img, mime or "image/jpeg", max_tokens=120)
        j = parse_json(raw)
        if not j or not isinstance(j.get("query"), str): return None
        rec = dict(item=p["item"], style=p["style"], modality=p["modality"], query=j["query"].strip().strip('"'),
                   seg=[p.get("seg"), p.get("seg_text")] if p["modality"] == "av" else None)
        with cl:
            cache[k] = rec; open(cache_path, "a").write(json.dumps(rec) + "\n")
        return rec
    t0 = time.time(); done = 0
    results = []
    with ThreadPoolExecutor(a.workers) as ex:
        futs = [ex.submit(gen, p) for p in plan]
        for f in futs:
            try: r = f.result()
            except Exception as e: r = None; print("gen error", type(e).__name__)
            results.append(r); done += 1
            if done % 25 == 0: log(f"generated {done}/{len(plan)} elapsed {int(time.time()-t0)}s")
    gens = [r for r in results if r]
    log("generated ok", len(gens), "failed", len(results) - len(gens))

    # ---------- filtering ----------
    drop = collections.Counter(); stats = collections.Counter()
    kept = []
    plan_by = {(p["item"], p["style"]): p for p in plan}
    judge_cache_path = os.path.join(out, "judge_cache.jsonl"); jc = {}
    if os.path.exists(judge_cache_path):
        for l in open(judge_cache_path):
            r = json.loads(l); jc[(r["item"], r["style"])] = r
    def judge(g):
        k = (g["item"], g["style"])
        if k in jc: return jc[k]
        p = plan_by[k]; mod = g["modality"]
        if mod == "photo": body = "The photo is attached."
        elif mod == "av": body = f"Transcript excerpt:\n\"\"\"\n{(g['seg'][1] if g.get('seg') else '')[:1500]}\n\"\"\""
        else: body = f"Item text:\n\"\"\"\n{p['payload'][:2500]}\n\"\"\""
        img = mime = None
        if mod in ("photo", "screenshot"): img, mime = mcp.keyframe(g["item"])
        prompt = (f"A person is searching a large personal file collection for ONE item. They typed this query:\n\"{g['query']}\"\n\n{body}\n\n"
                  "Judge the query. Reply ONLY JSON: {\"matches\": true|false (does the item plausibly fit what the query describes), "
                  "\"specific\": 1-5 (5 = clearly identifies this one item, 3 = narrows to a handful of items, 1 = would match countless unrelated items such as 'a photo of a person' or 'a document'), "
                  "\"leaks_filename\": true|false}")
        j = parse_json(llm.chat(prompt, img, mime or "image/jpeg", max_tokens=80, temperature=0.0)) or {}
        rec = dict(item=g["item"], style=g["style"], matches=bool(j.get("matches")), specific=int(j.get("specific", 0) or 0), leaks=bool(j.get("leaks_filename")))
        with cl:
            jc[k] = rec; open(judge_cache_path, "a").write(json.dumps(rec) + "\n")
        return rec
    # programmatic filters first
    pre = []
    for g in gens:
        it = items[g["item"]]; q = g["query"]; p = plan_by[(g["item"], g["style"])]
        n = len(q.split())
        if not q or n < 2 or n > 30: drop["bad_length"] += 1; continue
        stem = re.sub(r"\.[A-Za-z0-9]+$", "", it["rel"].rsplit("/", 1)[-1])
        shared = {t for t in toks(q) if len(t) >= 5 and t not in STOP and t not in GENERIC_NAME} & set(toks(stem))
        if len(shared) >= 2 or (shared and g["style"] in ("vague_paraphrase", "visual_description")):
            drop["filename_copy"] += 1; continue
        src_text = g["seg"][1] if g["modality"] == "av" and g.get("seg") else (p["payload"] if isinstance(p["payload"], str) else "")
        if g["style"] == "vague_paraphrase" and src_text:
            qt = content_toks(q); ov = len(qt & set(toks(src_text))) / max(1, len(qt))
            g["lex_overlap"] = round(ov, 2)
            if ov > 0.5: drop["copied_text"] += 1; continue
        pre.append(g)
    with ThreadPoolExecutor(a.workers) as ex:
        verdicts = list(ex.map(judge, pre))
    for g, v in zip(pre, verdicts):
        if not v["matches"]: drop["judge_mismatch"] += 1; continue
        if v["specific"] < 3: drop["judge_generic"] += 1; continue
        if v["leaks"]: drop["judge_filename"] += 1; continue
        g["specific"] = v["specific"]; kept.append(g)
    # dedupe identical query strings
    uniq = {}; 
    for g in kept: uniq.setdefault(g["query"].lower(), g)
    drop["dup_query"] += len(kept) - len(uniq); kept = list(uniq.values())
    log("drops", dict(drop), "kept", len(kept), "of generated", len(gens), "planned", len(plan))

    # cap oversized modalities: style-balanced, one query per item first
    caps = {"doc": a.cap_doc, "screenshot": a.cap_screenshot}
    capr = random.Random(a.seed + 3); final = []
    for mod in ("doc", "screenshot", "photo", "av"):
        grp = [g for g in kept if g["modality"] == mod]; capr.shuffle(grp)
        cap = caps.get(mod)
        if cap and len(grp) > cap:
            used, pick = set(), []
            byst = collections.defaultdict(list)
            for g in grp: byst[g["style"]].append(g)
            for second_pass in (False, True):
                while len(pick) < cap and any(byst.values()):
                    for st in sorted(byst):
                        if len(pick) >= cap: break
                        for k, g in enumerate(byst[st]):
                            if second_pass or g["item"] not in used:
                                pick.append(byst[st].pop(k)); used.add(pick[-1]["item"]); break
                    else: continue
                    if not any(g["item"] not in used for v in byst.values() for g in v) and not second_pass: break
            grp = pick
        final += grp
    log("after caps", collections.Counter(g["modality"] for g in final))
    kept = final

    # ---------- negatives ----------
    neg_path = os.path.join(out, "negatives.json")
    if os.path.exists(neg_path):
        negs = json.load(open(neg_path))[: a.n_negative]
    else:
        negs = None
    neg_raw = "" if negs is not None else llm.chat(
        f"Write {a.n_negative * 2} diverse search queries a person might type into their personal file/photo/document search, "
        "about things that almost certainly do NOT exist in a typical individual's files: highly specific, unusual or "
        "implausible subjects (e.g. industrial equipment manuals for obscure machines, photos of rare animals in remote places, "
        "legal filings in unusual jurisdictions, recipes for exotic dishes, lecture notes on niche scientific topics). "
        "Mix short keyword queries, questions and descriptions. Reply ONLY JSON: {\"queries\": [\"...\"]}", max_tokens=1500, temperature=0.9)
    if negs is None:
        nj = parse_json(neg_raw) or {}
        negs = [q.strip() for q in nj.get("queries", []) if isinstance(q, str) and q.strip()][: a.n_negative]
        json.dump(negs, open(neg_path, "w"), indent=1)
    log("negatives", len(negs))

    # ---------- assemble + split ----------
    queries = []
    for g in kept:
        it = items[g["item"]]
        exp = [it["locator"]] + [items[j]["locator"] for j in near.get(g["item"], []) if j in items]
        q = dict(modality=g["modality"], style=g["style"], query=g["query"], expected_locators=exp,
                 source_id=it["src"], media_kind=it["kind"], specific=g.get("specific"))
        if g.get("lex_overlap") is not None: q["lex_overlap"] = g["lex_overlap"]
        if g["modality"] == "av" and g.get("seg") and g["seg"][0] is not None: q["expected_segment_ids"] = [g["seg"][0]]
        queries.append(q)
    for q in negs:
        queries.append(dict(modality="negative", style="negative", query=q, expected_locators=[], approximate=True))
    rnd2 = random.Random(a.seed + 2)
    by = collections.defaultdict(list)
    for q in queries: by[(q["modality"], q["style"])].append(q)
    for k in sorted(by):
        grp = by[k]; rnd2.shuffle(grp)
        for n, q in enumerate(grp): q["split"] = "dev" if n % 2 == 0 else "test"
    rnd2.shuffle(queries)
    for n, q in enumerate(queries): q["id"] = f"q{n:04d}"
    json.dump({"seed": a.seed, "generator_model": a.model, "queries": queries}, open(os.path.join(out, "queries.json"), "w"), indent=1)
    c = collections.Counter((q["modality"], q["split"]) for q in queries); cs = collections.Counter((q["style"], q["split"]) for q in queries)
    print("FINAL total", len(queries)); print("by modality/split", sorted(c.items())); print("by style/split", sorted(cs.items()))
    rate = {k: round(v / max(1, len(gens)), 3) for k, v in drop.items()}
    print("drop rates (of generated)", rate, "overall", round(1 - len(kept) / max(1, len(gens)), 3))
    mcp.p.kill()

if __name__ == "__main__": main()
