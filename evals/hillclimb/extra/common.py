"""Shared helpers for the supplementary eval (imports the repo's generate_queries machinery)."""
import os, sys, json, sqlite3, subprocess, threading, collections, re, hashlib, random
REPO = os.path.dirname(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))))
sys.path.insert(0, os.path.join(REPO, "evals", "hillclimb"))
sys.dont_write_bytecode = True
import generate_queries as gq
from replay import eval_env

H = os.path.expanduser("~/.local/share/everyindex/hillclimb")
WORK = os.environ.get("EIDX_EXTRA_WORK", "/tmp/eidx-evalgrow")  # disposable catalog copies
EIDX = os.environ.get("EIDX_BIN", os.path.join(REPO, "target", "release", "eidx"))
HELPER = os.path.join(REPO, "helpers", "clipstral", "clipstral_embed.py")
CAT_LEX = WORK + "/catalog.sqlite"
CAT_SEM = WORK + "/catalog_sem.sqlite"
MODEL = "Qwen3.6-35B-A3B-8bit"
SEED = 20261209

def llm():
    return gq.Llm("http://127.0.0.1:8000/v1", MODEL, gq.api_key("OMLX_API_KEY"))

def snapshot_db():
    # read-only view of the hill-climb snapshot (text + ids); never the live catalog
    return sqlite3.connect(f"file:{H}/catalog.sqlite?mode=ro", uri=True, check_same_thread=False)

class Search:
    """eidx mcp serve on a disposable catalog copy; returns ranked item ids only."""
    def __init__(self, catalog, semantic):
        cmd = [EIDX, "--catalog", catalog, "--visual", "--clipstral-helper", HELPER,
               "--semantic" if semantic else "--no-semantic", "--no-rerank", "mcp", "serve"]
        self.p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, text=True, bufsize=1, env=eval_env())
        self.n = 0; self.lock = threading.Lock()
        self.rpc("initialize", {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "x", "version": "1"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n"); self.p.stdin.flush()
    def rpc(self, m, params):
        with self.lock:
            self.n += 1
            self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": m, "params": params}) + "\n"); self.p.stdin.flush()
            while True:
                msg = json.loads(self.p.stdout.readline())
                if msg.get("id") == self.n: return msg
    def search(self, q, limit=10):
        r = self.rpc("tools/call", {"name": "search", "arguments": {"query": q, "limit": limit}})
        for c in r["result"]["content"]:
            if c.get("type") == "text":
                j = json.loads(c["text"]); ids = []
                for m in j.get("matches", []):
                    if m["item_id"] not in ids: ids.append(m["item_id"])
                return ids, bool(j.get("confident", True))
        return [], False
    def close(self): self.p.kill()

def jl_load(path, keyf):
    d = {}
    if os.path.exists(path):
        for l in open(path):
            r = json.loads(l); d[keyf(r)] = r
    return d
