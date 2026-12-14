#!/usr/bin/env python3
"""Build known-item queries from the Owner's real searches (the opt-in query log, ADR 0015).

`eidx --query-log` (or EIDX_QUERY_LOG=1) appends one JSON line per search, peek, and mark to
`query_log.jsonl` beside the Catalog: query text, filters, and result ids only. A search that
is followed within --window-minutes by a peek of an item that was in that search's results is
a real "this was the one" signal. An explicit `eidx mark <n>` is a stronger one: it names the
target and overrides peeks for that search, whatever the window. `eidx mark none` says nothing
was right: it is counted as a miss and makes no query. This script turns the marks and the
peek pairs into queries in the same schema as `queries.json`, with the target's locator looked
up (read-only) in the Catalog:

  from_query_log.py                                   # log beside the live Catalog -> $H/queries_real.json
  from_query_log.py LOG --catalog CATALOG --out OUT   # explicit paths

Repeated text (ignoring case and spacing) with the same filters becomes one query.
Only the normalised text determines the dev/test split, keeping filter variants together.

Privacy: the log and the output hold the Owner's real queries and stay under $H, outside the
repo (the script refuses an --out inside it). The script prints counts only; never add output
that echoes a query or a locator. Peeked ids are looked up in a read-only Catalog, so pass a
snapshot or the live Catalog that the ids came from.
"""
import argparse
import collections
import hashlib
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from replay import REPO, inside, private_main, private_output, readonly_catalog, replay_filters, write_private

HOME = os.path.expanduser("~")
DATA = os.environ.get("EIDX_HILLCLIMB_DATA") or os.path.join(HOME, ".local/share/everyindex/hillclimb")
DEFAULT_CATALOG = os.environ.get("EIDX_CATALOG") or os.path.join(HOME, ".local/share/everyindex/catalog.sqlite")
LOG_NAME = "query_log.jsonl"


def normalize(query):
    return re.sub(r"\s+", " ", query).strip().casefold()


def split_for(norm_query):
    """Deterministic 50/50 dev/test split on the normalised query text."""
    return "dev" if hashlib.sha256(norm_query.encode()).digest()[0] % 2 == 0 else "test"


def filter_key(value):
    """Source kinds, media kinds, formats and Decisions are sets. Preserve their order for replay."""
    if isinstance(value, dict):
        return tuple((k, filter_key(v)) for k, v in sorted(value.items()))
    if isinstance(value, list):
        return frozenset(map(filter_key, value))
    return value


def read_events(path):
    """Events in time order, plus the number of unreadable lines."""
    events, bad = [], 0
    with open(path, encoding="utf-8") as f:
        for line in f:
            if not line.strip():
                continue
            try:
                ev = json.loads(line)
                if ev["event"] not in ("search", "peek", "mark") or not isinstance(ev["ts_ms"], int):
                    raise ValueError
                if ev["event"] == "mark" and not (
                        isinstance(ev["search_ts_ms"], int)
                        and (ev["rank"] is None or (isinstance(ev["rank"], int) and ev["rank"] >= 1))
                        and (ev["rank"] is None or isinstance(ev["item_id"], int))):
                    raise ValueError
            except (ValueError, KeyError, TypeError):
                bad += 1
                continue
            events.append(ev)
    events.sort(key=lambda e: e["ts_ms"])  # stable: concurrent writers may interleave slightly
    return events, bad


def usable_search(ev):
    if ev.get("image_query"):
        return False
    text = ev.get("query")
    if isinstance(text, str) and normalize(text):
        return True
    filters = replay_filters(ev.get("filters"))
    return (text is None or isinstance(text, str)) and ("from" in filters or "with" in filters)


def final_marks(events):
    """{search ts_ms: the last mark made on it}. A mark names its search by `search_ts_ms`;
    when a CLI and an MCP search share a millisecond, the later one in the log is meant."""
    marks = {}
    for ev in events:  # time order, so a later mark replaces an earlier one
        if ev["event"] == "mark":
            marks[ev["search_ts_ms"]] = ev
    return marks


def pair_events(events, window_ms):
    """(search, target) pairs, where target holds `item_id` and `segment_id`, plus the number
    of searches the Owner marked `none`.

    A search with a mark is settled by it: marked with a rank, its target is that result and
    peeks are ignored; marked `none`, it has no target at all. Any other search with query text or a people filter
    is paired with the peeks of its results: the latest earlier such search whose results held
    the peeked item, within the window."""
    marks = final_marks(events)
    seen, pairs, misses = [], [], 0
    for ev in events:
        if ev["event"] == "search":
            seen.append(ev)
        elif ev["event"] == "mark" and marks[ev["search_ts_ms"]] is ev:
            search = next((s for s in reversed(seen) if s["ts_ms"] == ev["search_ts_ms"]), None)
            if search is None:
                continue  # the search was cleared from the log, or never logged
            if ev["rank"] is None:
                misses += 1
            elif usable_search(search):
                pairs.append((search, ev))
        elif ev["event"] == "peek":
            for s in reversed(seen):
                if ev["ts_ms"] - s["ts_ms"] > window_ms:
                    break
                if any(isinstance(r, list) and r and r[0] == ev.get("item_id") for r in s.get("results") or []):
                    # An unsupported listing or image search can explain the Peek but cannot be replayed.
                    if usable_search(s) and s["ts_ms"] not in marks:
                        pairs.append((s, ev))
                    break
    return pairs, misses


def modality(kind, source_kind):
    if kind in ("pdf", "text"):
        return "doc"
    if kind in ("video", "audio"):
        return "av"
    return "photo" if source_kind == "apple_photos" else "screenshot"


def build(log_path, catalog_path, window_minutes=10):
    """Returns (queries document, counts). Counts are the only thing safe to print."""
    events, bad = read_events(log_path)
    pairs, misses = pair_events(events, int(window_minutes * 60_000))
    with readonly_catalog(catalog_path) as db:
        by_query = {}  # (normalised text, filters) -> accumulated target info
        unresolved = 0
        for search, target in pairs:
            row = db.execute(
                "select i.locator, i.media_kind, i.source_id, s.kind from items i "
                "join sources s on s.id = i.source_id where i.id = ? and i.status = 'active'",
                (target["item_id"],),
            ).fetchone()
            if row is None:
                unresolved += 1
                continue
            locator, kind, source_id, source_kind = row
            # The requested source_kinds can span several kinds even for one target.
            filters = replay_filters(search.get("filters"))
            text = (search.get("query") or "").strip()
            key = (normalize(text), filter_key(filters))
            signal = target["event"]
            q = by_query.get(key)
            # Across repeats, merge equally strong targets. A resolved mark supersedes
            # the entire implicit answer, including its Segment and Source metadata.
            if q is None or (signal == "mark" and q["signal"] == "peek"):
                q = by_query[key] = {
                    "filters": filters, "signal": signal, "query": text,
                    "locators": [], "segments": [], "kind": kind, "source_id": source_id,
                    "source_kind": source_kind, "modality": modality(kind, source_kind)}
            elif q["signal"] != signal:
                continue
            if q["source_kind"] != source_kind:
                q["source_kind"] = "mixed"
            if locator not in q["locators"]:
                q["locators"].append(locator)
            if target.get("segment_id") is not None and target["segment_id"] not in q["segments"]:
                q["segments"].append(target["segment_id"])
    queries = []
    for n, ((norm, _), q) in enumerate(by_query.items()):
        item = {"id": "r%04d" % n, "modality": q["modality"], "style": "real",
                "query": q["query"], "expected_locators": q["locators"], "source_id": q["source_id"],
                "source_kind": q["source_kind"], "signal": q["signal"],
                "media_kind": q["kind"], "specific": None, "split": split_for(norm)}
        if q["filters"]:
            item["filters"] = q["filters"]
        if q["segments"]:
            item["expected_segment_ids"] = q["segments"]
        queries.append(item)
    counts = {
        "events": len(events), "unreadable_lines": bad,
        "searches": sum(e["event"] == "search" for e in events),
        "peeks": sum(e["event"] == "peek" for e in events),
        "marks": sum(e["event"] == "mark" for e in events), "misses": misses,
        "pairs": len(pairs), "unresolved_items": unresolved, "queries": len(queries),
        "dev": sum(q["split"] == "dev" for q in queries), "test": sum(q["split"] == "test" for q in queries),
    }
    for mod, n in collections.Counter(q["modality"] for q in queries).items():
        counts["modality_" + mod] = n
    return {"seed": None, "generator_model": "query_log", "queries": queries}, counts


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("log", nargs="?", help="query log (default: %s beside --catalog)" % LOG_NAME)
    ap.add_argument("--catalog", default=DEFAULT_CATALOG, help="Catalog to look targets up in, read-only (default: the live one)")
    ap.add_argument("--out", default=os.path.join(DATA, "queries_real.json"))
    ap.add_argument("--window-minutes", type=float, default=10.0, help="how soon after a search a peek still counts (default 10)")
    a = ap.parse_args(argv)
    catalog = os.path.realpath(os.path.expanduser(a.catalog))
    log = os.path.realpath(os.path.expanduser(a.log)) if a.log else os.path.join(os.path.dirname(catalog), LOG_NAME)
    out = private_output(a.out)
    if not os.path.isfile(catalog):
        sys.exit("no Catalog at the given path")
    if not os.path.isfile(log):
        sys.exit("no query log at the given path; turn it on with EIDX_QUERY_LOG=1 and search for a while first")
    doc, counts = build(log, catalog, a.window_minutes)
    write_private(out, doc, indent=1)
    print(" ".join("%s=%s" % kv for kv in counts.items()))


if __name__ == "__main__":
    private_main(main)
