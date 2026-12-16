import json
from pathlib import Path
import tempfile
import unittest

from regression import build, unavailable


class Regression(unittest.TestCase):
    def test_full_runs_only_and_no_raw_text(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            history = []
            for i in range(1, 11):
                stamp = f"2026-12-{i:02}_03-30-00"
                scope = "partial" if i == 9 else "full"
                cases = [
                    {"name": "old", "passed": False, "failures": ["reply contains SECRET CedarPebble 337190 NIGHTJAR 491652"]},
                    {"name": "new", "passed": i not in (1, 10), "reply": "SECRET"},
                    {"name": "missing", "passed": True, "provider_unavailable": True},
                ]
                if i == 10:
                    cases.append({"name": "unseen", "passed": False,
                                  "scores": {"permissions": {"status": "fail"}}})
                passed = sum(c["passed"] for c in cases)
                history.append(f"{stamp}\t{passed}\t{len(cases)}\t{scope}\n")
                (root / (stamp + ".json")).write_text(json.dumps(
                    {"cases": cases, "passed": passed, "total": len(cases)}))
            (root / "nightly-pass-rates.tsv").write_text("".join(history))
            s = build(root)
            self.assertEqual((s["passed"], s["available_passes"], s["total"]), (1, 0, 4))
            self.assertEqual(len(s["prior"]), 7)
            self.assertEqual(s["issues"][0]["prior_failures"], 7)
            self.assertEqual(s["issues"][1]["status"], "new")
            self.assertEqual(s["issues"][-1]["status"], "no baseline")
            self.assertEqual(s["issues"][-1]["axes"], ["permissions"])
            for path in (root / "nightly").iterdir():
                for marker in ("SECRET","CedarPebble","337190","NIGHTJAR","491652"):
                    self.assertNotIn(marker, path.read_text())

    def test_site_login_and_mock_errors_are_not_provider_outages(self):
        self.assertFalse(unavailable({"reply": "You're not logged in to the store"}))
        self.assertFalse(unavailable({"execution": {"mocked": True}, "reply": "missing API key"}))
        self.assertTrue(unavailable({"reply": "No SubQ key is saved"}))
