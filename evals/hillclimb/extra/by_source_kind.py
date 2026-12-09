import json,os,collections
H=os.path.expanduser("~/.local/share/everyindex/hillclimb")
sk={q["id"]:q.get("source_kind","neg") for q in json.load(open(H+"/queries_extra.json"))["queries"]}
for cfg in ("semantic","lexical"):
    R=json.load(open(f"{H}/results/extra-{cfg}.json"))["queries"]
    for k in ("transcript","ocr","visual"):
        r=[q for q in R if sk[q["id"]]==k]; n=len(r)
        print(cfg,k,"n",n,"hit@1 %.3f R@10 %.3f MRR %.3f"%(sum(q["rank"]==1 for q in r)/n,sum(bool(q["rank"]) and q["rank"]<=10 for q in r)/n,sum(1/q["rank"] for q in r if q["rank"])/n),"exact-copy/neardup lift (rank vs rank_target differ):",sum(q["rank"]!=q["rank_target"] for q in r))
