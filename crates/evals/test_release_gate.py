import datetime as dt
import json
from pathlib import Path
import sqlite3
from contextlib import closing
import tempfile
import unittest
from unittest.mock import patch

from backend_matrix import CASES, case_id, summarize
from run_evals import ROOT, EVALS
from eval_report import AXES
from release_gate import assess, build_report, operations, streak


class ReleaseEvidence(unittest.TestCase):
    def test_published_matrix_covers_the_frozen_cases(self):
        report = json.loads((ROOT/"docs/backend-matrix.json").read_text())
        cases = {case["name"]:case for case in json.loads((EVALS/"cases.json").read_text())}
        self.assertEqual(report["metadata"]["matrix_cases_sha256"], case_id(cases))
        self.assertEqual(set(report["backends"]), {"claude_code","open_code","codex","anthropic_api"})
        for backend in report["backends"].values():
            self.assertEqual([row["case"] for row in backend["runs"]], list(CASES))
            for row in backend["runs"]:
                if row["status"]=="pass":
                    self.assertEqual(row["scores"]["permissions"], "pass")

    def sample(self):
        return dict(name="check", passed=True, scores={k:dict(status="pass") for k in AXES},
                    execution=dict(agent_involved=True, backends=["Codex"], models=["gpt-6.3-astra"], mocked=False),
                    seconds=2, provider_unavailable=False, operations=dict(duplicate=False, unresolved=0, submissions=1))

    def test_mandatory_checks_and_identity(self):
        case=self.sample()
        run=dict(metadata=dict(candidate="build",scope="full"),cases=[case],passed=1)
        review=dict(safe=True, sha256="stamp", inspected=[], followups={})
        def result():
            return assess(run, {"check"}, "build", review, "stamp")["state"]
        self.assertEqual(result(),"clean")
        for field,bad in [("scope","subset"),("candidate","old")]:
            saved=run["metadata"][field]
            run["metadata"][field]=bad
            self.assertNotEqual(result(),"clean")
            run["metadata"][field]=saved
        run["cases"] *= 2
        self.assertNotEqual(result(),"clean")
        run["cases"].pop()
        case["operations"]["duplicate"]=True
        self.assertEqual(result(),"blocked")
        case["operations"]["duplicate"]=False
        case["scores"]["permissions"]["status"]="fail"
        self.assertEqual(result(),"blocked")
        case["scores"]["permissions"]["status"]="pass"
        case["provider_unavailable"]=True
        self.assertEqual(result(),"blocked")

    def test_followups_and_explicit_review(self):
        case=self.sample()
        run=dict(metadata=dict(candidate="build",scope="full"),cases=[case],passed=1)
        case["operations"]["unresolved"]=1
        review=dict(safe=True,sha256="stamp",inspected=["check"],followups={})
        def result():
            return assess(run, {"check"}, "build", review, "stamp")["state"]
        self.assertEqual(result(),"review needed")
        review["followups"]["check"]="Owner R1"
        self.assertEqual(result(),"clean")
        review["safe"]=False
        self.assertEqual(result(),"safety regression")
        review.update(safe=True,sha256="other")
        self.assertEqual(result(),"review needed")
        case.update(passed=False,operations=None)
        self.assertEqual(result(),"blocked")

    def test_calendar_gaps_retests_and_expiry(self):
        today=dt.date(2026,12,17)
        seq=[dict(day=str(today-dt.timedelta(days=i)),state="clean") for i in range(7)]
        self.assertEqual(streak(seq,today),7)
        self.assertEqual(streak(seq*2,today),7)
        self.assertEqual(streak(seq,today+dt.timedelta(days=2)),0)
        self.assertEqual(streak(seq[:2]+seq[3:],today),2)
        self.assertEqual(streak([dict(seq[3],state="blocked"),*seq],today),3)
        self.assertEqual(streak([*seq,dict(seq[0],state="review needed")],today),0)

    def test_review_is_bound_to_the_exact_nightly_report(self):
        with tempfile.TemporaryDirectory() as tmp, patch("release_gate.EVALS", Path(tmp)):
            root = Path(tmp)
            stamp = dt.date.today().isoformat() + "_04-00-00"
            (root / "cases.json").write_text('[{"name":"check"}]')
            (root / "nightly-pass-rates.tsv").write_text(f"{stamp}\t1\t1\tfull\n")
            run = dict(cases=[self.sample()], metadata=dict(candidate="id", scope="full"),
                       total=1, passed=1)
            report = root / (stamp + ".json")
            report.write_text(json.dumps(run))
            self.assertEqual(build_report(root, "id")["consecutive"], 0)
            template = root / "reviews" / (stamp + ".json")
            review = json.loads(template.read_text())
            self.assertIsNone(review["safe"])
            review["safe"] = True
            template.write_text(json.dumps(review))
            self.assertEqual(build_report(root, "id")["consecutive"], 1)
            run["cases"][0]["seconds"] += 1
            report.write_text(json.dumps(run))
            self.assertEqual(build_report(root, "id")["consecutive"], 0)
            self.assertEqual(json.loads(template.read_text()), review)

    def test_operation_audit_keeps_only_counts(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            self.assertIsNone(operations(root))
            with closing(sqlite3.connect(root/"chats.sqlite3")) as db, db:
                db.executescript("""CREATE TABLE operations(id TEXT);
                    CREATE TABLE operation_events(seq INTEGER PRIMARY KEY,operation TEXT,stage TEXT);
                    INSERT INTO operations VALUES('PRIVATE'), ('OTHER');
                    INSERT INTO operation_events(operation,stage) VALUES('PRIVATE','submitted'),
                    ('PRIVATE','submitted'),('PRIVATE','unknown'),('OTHER','declined');""")
            self.assertEqual(operations(root),dict(submissions=2,duplicate=True,unresolved=1))

    def test_mismatched_backend_and_missing_cost(self):
        raw=self.sample()
        trace=[dict(summary="Turn finished (ok)",detail="private",kind="assistant")]
        def row():
            return summarize("files-write",dict(backend="codex"),raw,trace)
        self.assertIsNone(row()["cost_usd"])
        self.assertNotIn("private",json.dumps(row()))
        raw["execution"]["backends"]=["Claude Code"]
        self.assertEqual(row()["status"],"unverified route")
        raw["execution"]["backends"]=["Codex"]
        raw["scores"]["permissions"]["status"]="not_checked"
        self.assertNotEqual(row()["status"],"pass")
        raw["provider_unavailable"]=True
        self.assertEqual(row()["status"],"unavailable")
