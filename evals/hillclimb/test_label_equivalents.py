"""Tests for the pure helpers in label_equivalents.py (no private data, no models).

  python3 -I -m unittest discover -s evals/hillclimb -p 'test_*.py'
"""
import importlib.util
import os
import sys
import unittest

_dir = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, _dir)
_spec = importlib.util.spec_from_file_location("label_equivalents", os.path.join(_dir, "label_equivalents.py"))
le = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(le)


class MergeLabels(unittest.TestCase):
    def test_keeps_existing_and_adds_new(self):
        old = {"q1": ["a", "b"], "q2": ["c"]}
        new = {"q2": ["d", "c"], "q3": ["e"]}
        self.assertEqual(le.merge_labels(old, new), {"q1": ["a", "b"], "q2": ["c", "d"], "q3": ["e"]})

    def test_does_not_mutate_inputs(self):
        old = {"q1": ["a"]}
        le.merge_labels(old, {"q1": ["b"]})
        self.assertEqual(old, {"q1": ["a"]})


class CombineVectors(unittest.TestCase):
    def test_item_level_wins_and_segments_are_averaged(self):
        item = {1: [1.0, 0.0]}
        seg = {1: [[0.0, 1.0]], 2: [[1.0, 0.0], [0.0, 1.0]], 3: []}
        out = le.combine_vectors(item, seg)
        self.assertEqual(out[1], [1.0, 0.0])
        self.assertEqual(out[2], [0.5, 0.5])
        self.assertNotIn(3, out)


class BothOrders(unittest.TestCase):
    def test_needs_both_directions(self):
        cache = {(1, 2): True, (2, 1): True, (1, 3): True, (3, 1): False, (1, 4): True}
        self.assertTrue(le.same_in_both_orders(cache, 1, 2))
        self.assertFalse(le.same_in_both_orders(cache, 1, 3))
        self.assertFalse(le.same_in_both_orders(cache, 1, 4))


if __name__ == "__main__":
    unittest.main()
