import sqlite3,json,os,collections
H=os.path.expanduser("~/.local/share/everyindex/hillclimb")
db=sqlite3.connect(f"file:{H}/catalog.sqlite?mode=ro",uri=True)
used={l for q in json.load(open(H+"/queries.json"))["queries"] if q["modality"]=="av" for l in q["expected_locators"]}
print("kinds",db.execute("select media_kind,count(*) from items where status='active' group by 1").fetchall())
tr=collections.defaultdict(list)
for i,s,c in db.execute("select item_id,segment_id,content from interpretations where kind='transcript'"): tr[i].append((s,c))
rows=db.execute("select id,locator,media_kind,source_id,content_hash from items where status='active' and media_kind in ('video','audio')").fetchall()
n=0;ok=0;ok_unused=0;segs=collections.Counter()
for i,l,k,s,h in rows:
    n+=1
    t=tr.get(i,[])
    good=[x for x in t if len(x[1])>=50] or ([(None," ".join(c for _,c in t))] if len(" ".join(c for _,c in t))>=80 else [])
    if good:
        ok+=1
        if l not in used: ok_unused+=1; segs[min(len(good),10)]+=1
print("av items",n,"with usable transcript",ok,"unused",ok_unused,"segcount hist",sorted(segs.items()))
print("used locs",len(used))
print("hash dup groups among av", sum(1 for h,c in collections.Counter(r[4] for r in rows if r[4]).items() if c>1))
