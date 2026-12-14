"""Tests for from_query_log.py on a synthetic log and a synthetic Catalog (no private data).

  python3 -I -m unittest discover -s evals/hillclimb -p 'test_*.py'
"""
import contextlib
import io
import json
import os
import sqlite3
import tempfile
import unittest

import importlib.util

_spec = importlib.util.spec_from_file_location(
    "from_query_log", os.path.join(os.path.dirname(os.path.abspath(__file__)), "from_query_log.py"))
fql = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(fql)

MIN = 60_000
T0 = 1_800_000_000_000


def search(ts, query, ids, **kw):
    ev = {"v": 1, "event": "search", "ts_ms": ts, "surface": "cli", "query": query, "image_query": False,
          "results": [[i, None, n + 1] for n, i in enumerate(ids)]}
    ev.update(kw)
    return ev


def peek(ts, item_id, segment_id=None):
    return {"v": 1, "event": "peek", "ts_ms": ts, "surface": "mcp", "item_id": item_id, "segment_id": segment_id}


def mark(ts, search_ts, rank, item_id=None, segment_id=None):
    return {"v": 1, "event": "mark", "ts_ms": ts, "surface": "cli", "search_ts_ms": search_ts,
            "rank": rank, "item_id": item_id, "segment_id": segment_id}


class FromQueryLogTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.dir = self.tmp.name
        self.catalog = os.path.join(self.dir, "catalog.sqlite")
        db = sqlite3.connect(self.catalog)
        db.executescript("""
            create table sources (id integer primary key, name text, kind text);
            create table items (id integer primary key, source_id integer, locator text, media_kind text, status text);
            insert into sources values (1, 'notes', 'local_folder'), (2, 'photos', 'apple_photos');
            insert into items values
              (10, 1, 'loc/doc-a.txt', 'text', 'active'),
              (11, 1, 'loc/shot-b.png', 'image', 'active'),
              (12, 2, 'loc/photo-c.heic', 'image', 'active'),
              (13, 1, 'loc/talk-d.mov', 'video', 'active'),
              (14, 1, 'loc/gone-e.txt', 'text', 'stale'),
              (15, 1, 'loc/doc-f.pdf', 'pdf', 'active');
        """)
        db.commit()
        db.close()
        self.log = os.path.join(self.dir, "query_log.jsonl")

    def tearDown(self):
        self.tmp.cleanup()

    def write_log(self, events, extra_lines=()):
        with open(self.log, "w") as f:
            for ev in events:
                f.write(json.dumps(ev) + "\n")
            for line in extra_lines:
                f.write(line + "\n")

    def build(self, events, **kw):
        self.write_log(events, kw.pop("extra_lines", ()))
        return fql.build(self.log, self.catalog, **kw)

    def test_a_search_then_a_peek_of_a_result_becomes_a_known_item_query(self):
        doc, counts = self.build([search(T0, "Alpha Budget", [11, 10, 15]), peek(T0 + 2 * MIN, 10)])
        (q,) = doc["queries"]
        self.assertEqual(q["query"], "Alpha Budget")
        self.assertEqual(q["expected_locators"], ["loc/doc-a.txt"])
        self.assertEqual((q["modality"], q["style"], q["media_kind"], q["source_id"]), ("doc", "real", "text", 1))
        self.assertIn(q["split"], ("dev", "test"))
        self.assertEqual(q["id"], "r0000")
        self.assertEqual((counts["searches"], counts["peeks"], counts["pairs"], counts["queries"]), (1, 1, 1, 1))

    def test_people_filters_survive_marks_peeks_and_filter_only_listings(self):
        filters = {"from": "Alex", "with": "+1 (555) 010-0123"}
        doc, _ = self.build([
            search(T0, None, [10], filters={**filters, "expanded_handles": ["excluded"]}),
            mark(T0 + 1, T0, 1, 10),
            search(T0 + 2, "cabin", [11], filters=filters), peek(T0 + 3, 11),
            search(T0 + 4, "cabin", [11], filters={"with": "Jo"}), peek(T0 + 5, 11),
            search(T0 + 6, None, [10], filters=filters, image_query=True), peek(T0 + 7, 10),
        ])
        self.assertEqual([(q["query"], q["filters"]) for q in doc["queries"]],
                         [("", filters), ("cabin", filters), ("cabin", {"with": "Jo"})])

    def test_output_has_the_queries_json_schema(self):
        doc, _ = self.build([search(T0, "x", [10]), peek(T0 + 1, 10)])
        self.assertEqual(set(doc), {"seed", "generator_model", "queries"})
        for key in ("id", "modality", "style", "query", "expected_locators", "source_id", "media_kind", "specific", "split"):
            self.assertIn(key, doc["queries"][0])

    def test_peeks_outside_the_window_or_of_other_items_do_not_count(self):
        events = [
            search(T0, "late", [10]), peek(T0 + 11 * MIN, 10),            # too late
            search(T0 + 30 * MIN, "elsewhere", [10]), peek(T0 + 31 * MIN, 15),  # not in that search's results
            peek(T0 - 5 * MIN, 10),                                          # peek before any search
        ]
        doc, counts = self.build(events)
        self.assertEqual(doc["queries"], [])
        self.assertEqual(counts["pairs"], 0)

    def test_window_is_configurable(self):
        events = [search(T0, "slow", [10]), peek(T0 + 20 * MIN, 10)]
        self.assertEqual(len(self.build(events)[0]["queries"]), 0)
        self.assertEqual(len(self.build(events, window_minutes=30)[0]["queries"]), 1)

    def test_the_latest_search_that_returned_the_item_gets_the_credit(self):
        events = [search(T0, "first try", [10]), search(T0 + MIN, "second try", [10]), peek(T0 + 2 * MIN, 10)]
        doc, _ = self.build(events)
        self.assertEqual([q["query"] for q in doc["queries"]], ["second try"])

    def test_repeated_queries_are_deduplicated_and_merge_their_targets(self):
        events = [
            search(T0, "Quarterly  Report", [10, 15]), peek(T0 + MIN, 10),
            search(T0 + 3 * MIN, "quarterly report", [15, 10]), peek(T0 + 4 * MIN, 15),
            search(T0 + 5 * MIN, "quarterly report", [10]), peek(T0 + 6 * MIN, 10),
        ]
        doc, counts = self.build(events)
        (q,) = doc["queries"]
        self.assertEqual(q["query"], "Quarterly  Report".strip())
        self.assertEqual(q["expected_locators"], ["loc/doc-a.txt", "loc/doc-f.pdf"])
        self.assertEqual(counts["pairs"], 3)

    def test_split_is_deterministic_and_independent_of_log_order_or_case(self):
        self.assertEqual(fql.split_for(fql.normalize("Some  Query")), fql.split_for("some query"))
        splits = {fql.split_for("query %d" % n) for n in range(40)}
        self.assertEqual(splits, {"dev", "test"})
        events = [search(T0 + n, "query %d" % n, [10]) for n in range(6)] + [peek(T0 + 100, 10)]
        a, _ = self.build(events)
        b, _ = self.build(events)
        self.assertEqual(a, b)

    def test_filter_variants_share_a_text_split_but_only_equivalent_filters_merge(self):
        decisions = [{"question_key": "keep", "min_confidence": 0.0},
                     {"question_key": "topic", "expected_outcome": "travel"}]
        media = {"kinds": ["image", "video"], "formats": ["mov", "png"], "has_audio": False,
                 "min_width": 640, "min_height": 480, "place": "Austin",
                 "created_after_ns": 1735689600000000000, "created_before_ns": 1738368000000000000}
        filters = {"source": "notes", "media": media, "decisions": decisions}
        variants = [
            ({}, 10), ({"limit": 4, "source": None, "media": {}, "decisions": []}, 15),
            ({"source": "notes"}, 11), ({"source": "photos"}, 12),
            (dict(filters, limit=1), 11),
            (dict(filters, media=dict(media, kinds=["video", "image", "image"], formats=["png", "mov"]),
                  decisions=list(reversed(decisions)), limit=30), 13),
            (dict(filters, media=dict(media, has_audio=True)), 13),
            (dict(filters, decisions=decisions[:1]), 11),
        ]
        events = []
        for i, (recorded, target) in enumerate(variants):
            ts = T0 + i * MIN
            events += [search(ts, "Road  Trip" if i % 2 else "road trip", [target],
                              filters=recorded, semantic=bool(i % 2), rerank=bool(i % 2)), peek(ts + 1, target)]
        doc, _ = self.build(events)
        qs = doc["queries"]
        self.assertEqual(len(qs), 6)
        self.assertEqual({q["split"] for q in qs}, {fql.split_for("road trip")})
        self.assertFalse(qs[0].get("filters"))
        self.assertEqual(qs[0]["expected_locators"], ["loc/doc-a.txt", "loc/doc-f.pdf"])
        self.assertEqual([q["filters"]["source"] for q in qs[1:3]], ["notes", "photos"])
        self.assertEqual(qs[2]["source_kind"], "apple_photos")
        self.assertEqual(qs[3]["filters"], filters)
        self.assertEqual(qs[3]["expected_locators"], ["loc/shot-b.png", "loc/talk-d.mov"])
        self.assertEqual({q["signal"] for q in qs}, {"peek"})

    def test_source_kind_sets_round_trip_independently_of_the_target_kind(self):
        kinds = ["local_folder", "apple_photos"]
        doc, _ = self.build([
            search(T0, "trip", [10], filters={"source_kinds": kinds}), peek(T0 + 1, 10),
            search(T0 + 2, "trip", [12], filters={"source_kinds": kinds[::-1]}), peek(T0 + 3, 12),
            search(T0 + 4, "trip", [10], filters={"source_kinds": ["local_folder"]}), mark(T0 + 5, T0 + 4, 1, 10),
            search(T0 + 6, "trip", [10], filters={"source_kinds": []}), peek(T0 + 7, 10),
        ])
        mixed, local, unfiltered = doc["queries"]
        self.assertEqual(mixed["filters"], {"source_kinds": kinds})
        self.assertEqual(mixed["source_kind"], "mixed")
        self.assertEqual(local["filters"], {"source_kinds": ["local_folder"]})
        self.assertNotIn("filters", unfiltered)
        self.assertEqual({q["split"] for q in doc["queries"]}, {fql.split_for("trip")})

    def test_modality_follows_item_kind_and_source(self):
        events = []
        for n, item in enumerate([11, 12, 13, 15]):
            events += [search(T0 + n * MIN, "q%d" % n, [item]), peek(T0 + n * MIN + 1, item)]
        doc, _ = self.build(events)
        self.assertEqual([q["modality"] for q in doc["queries"]], ["screenshot", "photo", "av", "doc"])

    def test_segment_peeks_record_expected_segment_ids(self):
        doc, _ = self.build([search(T0, "talk", [13]), peek(T0 + 1, 13, segment_id=77)])
        self.assertEqual(doc["queries"][0]["expected_segment_ids"], [77])

    def test_unusable_inputs_are_skipped_and_counted(self):
        events = [
            search(T0, "stale target", [14]), peek(T0 + 1, 14),            # item not active
            search(T0, "unknown id", [999]), peek(T0 + 1, 999),            # id not in this Catalog
            search(T0, None, [10]), peek(T0 + 1, 10),                      # filter-only listing, no query text
            search(T0, "ref image", [10], image_query=True), peek(T0 + 1, 10),
            search(T0, "   ", [10]), peek(T0 + 1, 10),
        ]
        doc, counts = self.build(events, extra_lines=["not json", '{"event": "other", "ts_ms": 1}', ""])
        self.assertEqual(doc["queries"], [])
        self.assertEqual(counts["unresolved_items"], 2)
        self.assertEqual(counts["unreadable_lines"], 2)

    def test_a_mark_makes_that_result_the_target_without_a_peek(self):
        doc, counts = self.build([search(T0, "Alpha Budget", [11, 10, 15]), mark(T0 + 3 * MIN, T0, 2, 10)])
        (q,) = doc["queries"]
        self.assertEqual((q["query"], q["expected_locators"]), ("Alpha Budget", ["loc/doc-a.txt"]))
        self.assertEqual((counts["marks"], counts["misses"], counts["pairs"], counts["queries"]), (1, 0, 1, 1))

    def test_peek_after_a_listing_or_image_search_does_not_label_an_older_text_search(self):
        doc, _ = self.build([
            search(T0, "earlier", [10, 11]),
            search(T0 + 1, None, [10], filters={"media": {"kinds": ["text"]}}), peek(T0 + 2, 10),
            search(T0 + 3, None, [11], image_query=True), peek(T0 + 4, 11),
        ])
        self.assertEqual(doc["queries"], [])

    def test_a_mark_beats_peeks_of_other_results_and_ignores_the_window(self):
        events = [
            search(T0, "pick one", [10, 15, 11]),
            peek(T0 + MIN, 15),                      # a peek of another result: overridden
            mark(T0 + 45 * MIN, T0, 3, 11),          # long after the 10 minute window
            peek(T0 + 46 * MIN, 10),                 # a later peek of another result: overridden too
        ]
        doc, counts = self.build(events)
        (q,) = doc["queries"]
        self.assertEqual(q["expected_locators"], ["loc/shot-b.png"])
        self.assertEqual(counts["pairs"], 1)

    def test_a_mark_does_not_stop_peeks_from_crediting_other_searches(self):
        events = [
            search(T0, "marked one", [10]), mark(T0 + 1, T0, 1, 10),
            search(T0 + MIN, "peeked one", [15]), peek(T0 + 2 * MIN, 15),
        ]
        doc, _ = self.build(events)
        self.assertEqual({q["query"]: q["expected_locators"] for q in doc["queries"]},
                         {"marked one": ["loc/doc-a.txt"], "peeked one": ["loc/doc-f.pdf"]})
        self.assertEqual([q["id"] for q in doc["queries"]], ["r0000", "r0001"])

    def test_repeated_search_keeps_only_explicit_targets_when_available(self):
        events = [
            search(T0, "again", [13]), peek(T0 + 1, 13, 77),
            search(T0 + 2, "again", [12]), mark(T0 + 3, T0 + 2, 1, 12),
            search(T0 + 4, "again", [10]), peek(T0 + 5, 10),
            search(T0 + 6, "again", [11]), mark(T0 + 7, T0 + 6, None),
            search(T0 + 8, "again", [10], filters={"source": "notes"}), peek(T0 + 9, 10),
        ]
        doc, counts = self.build(events)
        marked, implicit = doc["queries"]
        self.assertEqual(counts["misses"], 1)
        self.assertEqual(marked["expected_locators"], ["loc/photo-c.heic"])
        self.assertNotIn("expected_segment_ids", marked)
        self.assertEqual((marked["signal"], marked["source_kind"], marked["modality"], marked["source_id"]),
                         ("mark", "apple_photos", "photo", 2))
        self.assertEqual((implicit["signal"], implicit["source_kind"]), ("peek", "local_folder"))
        doc, _ = self.build(events + [search(T0 + 10, "again", [11]), mark(T0 + 11, T0 + 10, 1, 11)])
        mixed = doc["queries"][0]
        self.assertEqual(mixed["expected_locators"], ["loc/photo-c.heic", "loc/shot-b.png"])
        self.assertEqual(mixed["source_kind"], "mixed")

    def test_the_last_mark_on_a_search_wins(self):
        events = [
            search(T0, "changed my mind", [10, 15]),
            mark(T0 + 1, T0, 1, 10), mark(T0 + 2, T0, 2, 15),
        ]
        doc, counts = self.build(events)
        self.assertEqual(doc["queries"][0]["expected_locators"], ["loc/doc-f.pdf"])
        self.assertEqual((counts["marks"], counts["pairs"]), (2, 1))
        doc, counts = self.build(events + [mark(T0 + 3, T0, None)])
        self.assertEqual((doc["queries"], counts["misses"], counts["pairs"]), ([], 1, 0))

    def test_a_none_mark_is_a_miss_that_makes_no_query_and_silences_peeks(self):
        events = [
            search(T0, "nothing here", [10, 15]),
            peek(T0 + MIN, 10),
            mark(T0 + 2 * MIN, T0, None),
            peek(T0 + 3 * MIN, 15),
        ]
        doc, counts = self.build(events)
        self.assertEqual(doc["queries"], [])
        self.assertEqual((counts["misses"], counts["marks"], counts["pairs"]), (1, 1, 0))

    def test_marks_record_segments_and_resolve_like_peeks(self):
        events = [
            search(T0, "talk", [13]), mark(T0 + 1, T0, 1, 13, segment_id=5),
            search(T0 + MIN, "gone", [14]), mark(T0 + MIN + 1, T0 + MIN, 1, 14),   # stale item
            search(T0 + 2 * MIN, "no query", [10], image_query=True), mark(T0 + 2 * MIN + 1, T0 + 2 * MIN, 1, 10),
        ]
        doc, counts = self.build(events)
        (q,) = doc["queries"]
        self.assertEqual((q["query"], q["expected_segment_ids"], q["modality"]), ("talk", [5], "av"))
        self.assertEqual(counts["unresolved_items"], 1)

    def test_a_mark_without_its_search_is_ignored_and_a_bad_mark_is_unreadable(self):
        events = [mark(T0 + 1, T0 - MIN, 1, 10), mark(T0 + 2, T0 - MIN, None)]
        bad = [json.dumps(mark(T0 + 3, T0, 0, 10)), json.dumps(mark(T0 + 4, T0, 1, None)),
               json.dumps({"event": "mark", "ts_ms": T0 + 5})]
        doc, counts = self.build(events, extra_lines=bad)
        self.assertEqual((doc["queries"], counts["misses"], counts["unreadable_lines"]), ([], 0, 3))

    def test_the_catalog_is_opened_read_only(self):
        before = os.stat(self.catalog).st_mtime_ns
        self.build([search(T0, "x", [10]), peek(T0 + 1, 10)])
        self.assertEqual(os.stat(self.catalog).st_mtime_ns, before)
        self.assertEqual(sorted(os.listdir(self.dir)), ["catalog.sqlite", "query_log.jsonl"])

    def test_closed_wal_snapshot_stays_closed_and_active_wal_updates_are_visible(self):
        db = sqlite3.connect(self.catalog)
        self.assertEqual(db.execute("pragma journal_mode=wal").fetchone()[0], "wal")
        db.close()
        events = [search(T0, "x", [10]), peek(T0 + 1, 10)]
        doc, _ = self.build(events)
        self.assertEqual(doc["queries"][0]["expected_locators"], ["loc/doc-a.txt"])
        self.assertEqual(sorted(os.listdir(self.dir)), ["catalog.sqlite", "query_log.jsonl"])
        writer = sqlite3.connect(self.catalog)
        self.addCleanup(writer.close)
        writer.execute("update items set status = 'stale' where id = 10")
        writer.commit()
        self.assertTrue(os.path.exists(self.catalog + "-wal"))
        doc, counts = self.build(events)
        self.assertEqual((doc["queries"], counts["unresolved_items"]), ([], 1))

    def test_command_line_writes_a_private_file_and_prints_counts_only(self):
        self.write_log([search(T0, "needle phrase", [10]), peek(T0 + 1, 10),
                        search(T0 + MIN, "missed phrase", [10]), mark(T0 + MIN + 1, T0 + MIN, None)])
        out = os.path.join(self.dir, "out", "queries_real.json")
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            fql.main(["--catalog", self.catalog, "--out", out])  # log defaults to the one beside the catalog
        printed = buf.getvalue()
        self.assertIn("queries=1", printed)
        self.assertIn("misses=1", printed)
        for secret in ("needle", "missed", "loc/", "doc-a"):
            self.assertNotIn(secret, printed)
        with open(out) as f:
            self.assertEqual(json.load(f)["queries"][0]["query"], "needle phrase")
        self.assertEqual(os.stat(out).st_mode & 0o777, 0o600)

    def test_refuses_to_write_inside_the_repo(self):
        self.write_log([])
        with self.assertRaises(SystemExit):
            fql.main([self.log, "--catalog", self.catalog, "--out", os.path.join(fql.REPO, "queries_real.json")])

    def test_an_existing_looser_output_file_is_tightened(self):
        self.write_log([search(T0, "needle phrase", [10]), peek(T0 + 1, 10)])
        out = os.path.join(self.dir, "queries_real.json")
        with open(out, "w") as f:
            f.write("{}")
        os.chmod(out, 0o644)
        with contextlib.redirect_stdout(io.StringIO()):
            fql.main(["--catalog", self.catalog, "--out", out])
        self.assertEqual(os.stat(out).st_mode & 0o777, 0o600)

    def test_repo_guard_matches_by_identity_not_spelling(self):
        root = os.path.join(self.dir, "Repo")
        os.makedirs(os.path.join(root, "sub"))
        self.assertTrue(fql.inside(os.path.join(root, "sub", "new", "a.json"), root))
        self.assertFalse(fql.inside(root + "-other", root))
        upper = os.path.join(self.dir, "REPO")
        if os.path.exists(upper):  # case-insensitive filesystem (the macOS default)
            self.assertTrue(fql.inside(os.path.join(upper, "a.json"), root))


if __name__ == "__main__":
    unittest.main()
