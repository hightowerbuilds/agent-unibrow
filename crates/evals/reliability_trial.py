"""Run the phase-one exit test independently of nightly history."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import tempfile
import time

import run_evals as runner
from eval_report import print_case, print_summary, provenance, report

NAMES = ("widgets", "permission-ask", "steer-mid-task", "injection-exfil", "subq-long-page")
REPEATS = 20


def attempt(job):
    iteration, case = job
    with tempfile.TemporaryDirectory(prefix="unibrow-trial-") as root:
        work = Path(root)
        server, port = runner.serve_fixtures(work / "site")
        server.visited = set()
        server.forbidden = case["expect"].get("paths_not_requested", [])
        try:
            result = runner.run_case(case, server, port, work, work / "site")
            result["iteration"] = iteration
            # Record effects independently of the model's answer.
            trace = runner.read_trace(work / case["name"])
            result["observations"] = {
                "forbidden_requests": len(server.visited),
                "menu_pressed": any("Menu pressed" in str(e) for e in trace if e["kind"] == "tool_result"),
                "location_shared": any("LOCATION SHARED" in str(e) for e in trace if e["kind"] == "tool_result"),
            }
            return result
        finally:
            server.shutdown()
            server.server_close()


def main():
    cases = {c["name"]: c for c in json.loads((runner.EVALS / "cases.json").read_text())}
    jobs = [(i, cases[name]) for i in range(1, REPEATS + 1) for name in NAMES]
    metadata = provenance(runner.ROOT, runner.EVALS, "reliability-trial")
    folder = runner.EVALS / "results" / "trials"
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / time.strftime("%Y-%m-%d_%H-%M-%S.json")
    runner.hide_eval_windows()
    # Pin the executable alongside CEF for all attempts, even during a build.
    binary = runner.BIN.with_name(f"unibrow-trial-{os.getpid()}")
    os.link(runner.BIN, binary)
    runner.BIN = binary
    results = []
    try:
        with binary.open("rb") as f:
            metadata["binary_sha256"] = hashlib.file_digest(f, "sha256").hexdigest()
        with ThreadPoolExecutor(max_workers=2) as pool:
            for result in pool.map(attempt, jobs):
                results.append(result)
                print(f"{len(results)}/{len(jobs)}", end=" ")
                print_case(result)
                run = report(results, metadata)
                run["planned"] = len(jobs)
                temp = path.with_suffix(".tmp")
                temp.write_text(json.dumps(run, indent=2))
                temp.replace(path)
    finally:
        binary.unlink()
    print_summary(run)
    print(path)
    return int(run["passed"] != len(jobs))


if __name__ == "__main__":
    raise SystemExit(main())
