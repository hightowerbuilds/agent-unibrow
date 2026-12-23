"""Run with python3 -m unittest discover -s beam -p test_gpu_report.py."""
import gzip
import json
import unittest
from copy import deepcopy
from pathlib import Path

from gpu_report import summarize


class GPUReportTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = Path(__file__).resolve().parents[1] / 'docs/gpu-results/1b80-1-1-gpu.jsonl.gz'
        with gzip.open(source, 'rt') as stream:
            cls.rows = [json.loads(line) for line in stream]

    def test_verdict_uses_all_panes_and_playback(self):
        self.assertTrue(summarize(self.rows, 1, True).endswith('pass'))
        for key in ['missed', 'dropped']:
            with self.subTest(key=key):
                rows = deepcopy(self.rows)
                for n, row in enumerate(rows[1:], start=1):
                    if key == 'missed':
                        row['meters'][2][key] += 1000
                    else:
                        row[key] = n
                self.assertTrue(summarize(rows, 1, True).endswith('hold'))

    def test_rejects_partial_or_invalid_samples(self):
        with self.assertRaises(ValueError):
            summarize(self.rows[:-1], 1, True)
        for key, value in [('active', 99), ('dpr', 2), ('counts', [0, 0, 0]),
                           ('textures', [None] * 3), ('chart_frames', 0)]:
            rows = list(self.rows)
            rows[100] = {**rows[100], key: value}
            with self.subTest(key=key), self.assertRaises(ValueError):
                summarize(rows, 1, True)
