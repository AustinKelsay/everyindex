"""Synthetic scorecards only, including the pre-confidence format."""
import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("run_eval", Path(__file__).with_name("run_eval.py"))
run_eval = importlib.util.module_from_spec(spec)
spec.loader.exec_module(run_eval)


FAKE_EIDX = r"""#!/usr/bin/env python3
import json, os, sys
from pathlib import Path

def record(**data):
    with Path(__file__).with_name("calls.jsonl").open("a") as log:
        print(json.dumps(data), file=log)

record(argv=sys.argv[1:], local=os.getenv("EIDX_LOCAL_ONLY"), log=os.getenv("EIDX_QUERY_LOG"))
if "--version" in sys.argv:
    print("synthetic")
elif "doctor" in sys.argv:
    print(json.dumps({"checks": [{"name": "rerank_model", "detail": "cached"}]}))
else:
    for line in sys.stdin:
        msg = json.loads(line)
        if "id" not in msg:
            continue
        result = {}
        if msg["method"] == "tools/call":
            record(**msg["params"])
            matches = [{"item_id": i, "score": 1.0, "locator": "private-result"} for i in (10, 11)]
            result = {"content": [{"type": "text", "text": json.dumps({"matches": matches})}]}
        print(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}), flush=True)
"""


class ReplayTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.eidx = self.root / "fake-eidx"
        self.eidx.write_text(FAKE_EIDX)
        self.eidx.chmod(0o700)
        self.cat = self.root / "snapshot.sqlite"
        db = sqlite3.connect(self.cat)
        db.executescript("""
            create table items (id integer, locator text, content_hash text, status text);
            insert into items values (10, 'private-a', null, 'active'), (11, 'private-b', null, 'active');
        """)
        db.close()
        self.queries = self.root / "queries.json"
        self.out = self.root / "scorecard.json"
        self.base = dict(id="r1", query="private-words", split="dev", modality="doc",
                         style="real", expected_locators=["private-a"])

    def evaluate(self, queries, *flags):
        self.queries.write_text(json.dumps({"queries": queries}))
        return subprocess.run(
            [sys.executable, run_eval.__file__, "--queries", self.queries, "--catalog", self.cat,
             "--eidx", self.eidx, "--no-equivalents", "--out", self.out, *flags],
            env={**os.environ, "EIDX_QUERY_LOG": "1", "EIDX_LOCAL_ONLY": "0"},
            capture_output=True, text=True, check=True)

    def test_exact_search_arguments_and_isolation_for_every_process_and_warmup(self):
        decisions = [{"question_key": "private-question", "expected_outcome": "yes",
                      "min_confidence": 0.0, "min_score": 0.1, "schema_version": "1", "model_id": "m"}]
        media = dict(kinds=["video"], formats=["mov"], has_audio=False, place="private-place",
                     min_width=720, min_height=480, created_after_ns=1735689600000000000,
                     created_before_ns=1738368001000000000, peer="excluded")
        filters = dict(source="private-source", source_kinds=["apple_mail", "apple_messages"],
                       media=media, decisions=decisions,
                       limit=1, semantic=False, rerank=False, peer="excluded", local_only=False)
        self.evaluate([dict(self.base, filters=filters), dict(self.base, id="old", style="question")],
                      "--semantic", "--rerank")
        calls = [json.loads(line) for line in (self.root / "calls.jsonl").read_text().splitlines()]
        processes = [c for c in calls if "argv" in c]
        self.assertEqual(len(processes), 3)
        for proc in processes:
            self.assertEqual((proc["local"], proc["log"]), ("1", "0"))
        doctor = next(p["argv"] for p in processes if "doctor" in p["argv"])
        self.assertEqual(doctor[doctor.index("--catalog") + 1], str(self.cat.resolve()))
        cmd = next(p["argv"] for p in processes if "mcp" in p["argv"])
        self.assertIn("--semantic", cmd)
        self.assertIn("--rerank", cmd)
        expected = dict(query="private-words", limit=20, source="private-source", decisions=decisions,
                        source_kinds=["apple_mail", "apple_messages"],
                        kinds=["video"], formats=["mov"], has_audio=False, place="private-place",
                        min_width=720, min_height=480, after="2025-01-01", before="2025-02-01T00:00:01Z")
        self.assertEqual([c for c in calls if "name" in c], [
            {"name": "search", "arguments": args} for args in
            [dict(query="warmup", limit=20), expected, expected, dict(query="private-words", limit=20)]])

    def test_reminders_aliases_share_one_safe_source_label(self):
        for kind in ("reminders", "apple-reminders", "apple_reminders", "vtodo"):
            self.assertEqual(run_eval.replay_metadata({"source_kind": kind})["source_kind"], "reminders")

    def test_calendar_aliases_share_one_safe_source_label(self):
        for kind in ("calendar", "apple-calendar", "apple_calendar", "ics"):
            self.assertEqual(run_eval.replay_metadata({"source_kind": kind})["source_kind"], "calendar")
        self.assertEqual(run_eval.replay_metadata({"source_kind": "private.ics"})["source_kind"], "unknown")

    def test_filter_only_people_replay_omits_query_and_protects_names(self):
        filters = {"from": "Private Alex", "with": "+15550100123"}
        self.evaluate([dict(self.base, query="", filters=filters)])
        calls = [json.loads(line) for line in (self.root / "calls.jsonl").read_text().splitlines()]
        searches = [c["arguments"] for c in calls if c.get("name") == "search"]
        self.assertEqual(searches[-1], {"limit": 20, **filters})
        for value in filters.values():
            self.assertNotIn(value, self.out.read_text())

    def test_replay_breakdowns_are_aggregate_only_and_compare_with_old_scorecards(self):
        proc = self.evaluate([
            dict(self.base, source_kind="apple_notes", signal="mark", filters={"source": "private-source"}),
            dict(self.base, id="r2", source_kind="local_folder", signal="peek", expected_locators=["private-b"],
                 filters={"media": {}, "decisions": [], "limit": 1}),
            dict(self.base, id="r3", source_kind="/private-path", signal="private-unknown",
                 filters={"media": {"has_audio": False}}, expected_locators=["private-miss"]),
        ])
        res = json.loads(self.out.read_text())
        for secret in ("private-", str(self.root)):
            self.assertNotIn(secret, proc.stdout + proc.stderr)
        self.assertNotIn("private-", json.dumps(res["queries"]))
        for name, n, hit, recall, mrr in [
            ("source_kind:apple_notes", 1, 1, 1, 1), ("source_kind:local_folder", 1, 0, 1, 0.5),
            ("filter:filtered", 2, 0.5, 0.5, 0.5), ("filter:unfiltered", 1, 0, 1, 0.5),
            ("signal:mark", 1, 1, 1, 1), ("signal:peek", 1, 0, 1, 0.5),
        ]:
            self.assertIn(name, proc.stdout)
            m = run_eval.aggregates(res)["dev"][name]
            self.assertEqual((m["n"], m["hit@1"], m["R@5"], m["MRR@20"]), (n, hit, recall, mrr))
        old = self.root / "old.json"
        for q in res["queries"]:
            for key in ("source_kind", "signal", "filtered"):
                q.pop(key, None)
        old.write_text(json.dumps(res))
        with contextlib.redirect_stdout(io.StringIO()) as output:
            run_eval.compare(self.out, self.out)
            run_eval.compare(self.out, old)
        self.assertIn("signal:mark", output.getvalue())
        self.assertNotIn("private-", output.getvalue())

    def test_other_hillclimb_search_and_peek_processes_are_also_isolated(self):
        # Start only the MCP clients, never the generators, judges or private datasets.
        subprocess.run([sys.executable, "-I", "-c", """
import sys
sys.path.insert(0, sys.argv[1])
import generate_queries, set_eval
from extra import common
common.EIDX = sys.argv[2]
for client in (generate_queries.Mcp(sys.argv[2], sys.argv[3]),
               set_eval.SearchServer([sys.argv[2], "mcp", "serve"]),
               common.Search(sys.argv[3], False)):
    client.p.communicate()
""", Path(run_eval.__file__).parent, self.eidx, self.cat], check=True,
                       env={**os.environ, "EIDX_QUERY_LOG": "1", "EIDX_LOCAL_ONLY": "0"})
        calls = [json.loads(line) for line in (self.root / "calls.jsonl").read_text().splitlines()]
        self.assertEqual([(c["local"], c["log"]) for c in calls], [("1", "0")] * 3)

    def test_scorecards_are_private_and_baseline_messages_omit_paths(self):
        self.out.write_text("{}")
        self.out.chmod(0o644)
        self.evaluate([self.base])
        self.assertEqual(self.out.stat().st_mode & 0o777, 0o600)
        with contextlib.redirect_stdout(io.StringIO()) as output:
            run_eval.write_baseline(self.root / "baseline.json", ["lexical=" + str(self.out)])
        self.assertNotIn(str(self.root), output.getvalue())
        self.out = Path(run_eval.__file__).parent  # existing directory, even without a guard
        with self.assertRaises(subprocess.CalledProcessError) as err:
            self.evaluate([self.base])
        self.assertIn("outside the git repo", err.exception.stderr)
        self.assertNotIn(str(self.out), err.exception.stderr)

    def test_failed_replay_does_not_echo_paths(self):
        self.eidx = self.root / "private-missing-executable"
        with self.assertRaises(subprocess.CalledProcessError) as err:
            self.evaluate([self.base])
        self.assertNotIn("private-", err.exception.stderr)
        self.assertNotIn(str(self.root), err.exception.stderr)
        self.assertNotIn("Traceback", err.exception.stderr)


class ConfidenceMetrics(unittest.TestCase):
    def setUp(self):
        positive = dict(modality="doc", style="question", latency_ms=1, split="test")
        self.result = {
            "meta": dict(n_queries=4, wall_s=1, warmup_s=0, split="test", queries_sha256="synthetic"),
            "queries": [
                dict(positive, id=1, rank=1),
                dict(positive, id=2, rank=1, confident=False),
                dict(positive, id=3, rank=2, confident=True),
                dict(positive, id=4, rank=None, confident=False),
            ],
        }

    def test_only_positive_queries_contribute(self):
        neg = dict(modality="negative", n_results=1, confident=False, top_is_visual=True, latency_ms=1)
        m = run_eval.metrics(self.result["queries"] + [neg])
        self.assertEqual(m["hit@1"], 0.5)
        self.assertEqual(m["strict_hit@1"], 0.25)
        self.assertEqual(m["pos_abstentions"], 2)
        self.assertNotIn("pos_abstentions", run_eval.metrics([neg]))

    def test_report_compare_and_legacy_gate(self):
        old = {"hit@1": 0.5, "R@10": 0.75, "MRR@20": 0.625}
        baseline = {"queries_sha256": "synthetic", "configs": {
            "lexical": {"metrics": {"test": {"all_positive": old}}}}}
        with tempfile.TemporaryDirectory() as tmp, contextlib.redirect_stdout(io.StringIO()) as output:
            path = Path(tmp) / "synthetic.json"
            path.write_text(json.dumps(baseline))
            self.assertEqual(run_eval.check(self.result, path, "lexical"), 0)
            path.write_text(json.dumps(self.result))
            run_eval.report(self.result)
            run_eval.compare(path, path)
        for field in ("strict_hit@1", "pos_abstentions"):
            self.assertIn(field + "=", output.getvalue())
            self.assertIn(field + " ", output.getvalue())
            self.assertNotIn(field, run_eval.GATED_KEYS)
