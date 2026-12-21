import json
from datetime import date
from pathlib import Path
import tempfile
import unittest

from site_trial import report, calibration


class TrialTests(unittest.TestCase):
    def test_per_chat_windows_dates_and_privacy(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            path = root / "chat-1-test.jsonl"
            def event(s, kind, summary="", **data):
                return json.dumps(dict(at=f"2026-12-19T09:00:{s:02}+00:00", kind=kind,
                                       summary=summary, **data)) + "\n"
            detail = json.dumps(dict(errand="S07-2", outcome="helped", site="private.example", note="sensitive"))
            path.write_text(event(1, "user", "sensitive") + event(2, "tool_call", "shop_product x")
                            + event(3, "approval_decision", "browser_click denied")
                            + event(4, "info", "User took over") + event(5, "assistant")
                            + event(7, "info", "Trial outcome", detail=detail)
                            + event(9, "info", "Trial outcome", detail=detail) + '{"broken"')
            path.with_suffix(".decisions.jsonl").write_text(event(3, "gate", asks="yes", worded=False)
                                                             + event(6, "gate", asks="yes", worded=False))
            out = report(root)
            self.assertEqual(out["total"], out["S07"])
            self.assertEqual(out["S07-2"]["seconds"], 4)
            for metric in ["runs", "takeovers", "commerce", "denials", "jev_without_words"]:
                self.assertEqual(out["S07"][metric], 1)
            for secret in ("private.example", "sensitive"):
                self.assertNotIn(secret, json.dumps(out))
            self.assertEqual(report(root, date(2026, 12, 20)), {})

    def test_no_inference_from_unlabelled_examples(self):
        results = calibration([dict(sends=.2, review={"sends": True}), dict(sends=.9),
                               dict(sends=.6, review={"sends": False}), dict(review={"sends": True})])
        self.assertEqual(results["sends"]["baseline"], {"missed": 1, "extra": 1})
        self.assertEqual(results["sends"]["unscored"], 1)
        self.assertNotIn("no_misses_in_sample", results["spends"])
