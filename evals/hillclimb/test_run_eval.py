"""Synthetic scorecards only, including the pre-confidence format."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("run_eval", Path(__file__).with_name("run_eval.py"))
run_eval = importlib.util.module_from_spec(spec)
spec.loader.exec_module(run_eval)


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
