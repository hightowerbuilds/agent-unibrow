import unittest

from desktop_perf import COSTS, regressions


class BudgetTests(unittest.TestCase):
    def test_three_comparable_trials(self):
        reference = [dict.fromkeys(COSTS, 100)] * 3
        changed = [dict(row) for row in reference]
        changed[0]['startup_ms'] = 200
        changed[1]['startup_ms'] = 110
        self.assertEqual(regressions(changed, reference), [])
        changed[1]['startup_ms'] = 111
        self.assertEqual(regressions(changed, reference), ['startup_ms'])
        with self.assertRaises(ValueError):
            regressions(changed[:2], reference)

    def test_zero_baseline(self):
        reference = [dict.fromkeys(COSTS, 0)] * 3
        changed = [dict(row, dropped=1) for row in reference]
        self.assertEqual(regressions(changed, reference), ['dropped'])
