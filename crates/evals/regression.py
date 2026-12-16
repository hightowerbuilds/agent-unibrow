"""Build a shareable, allowlisted summary of complete nightly runs."""
import html
import json
from pathlib import Path
import re
import sys

from eval_report import AXES


def unavailable(case):
    if case.get("execution", {}).get("mocked"):
        return False
    if case.get("provider_unavailable"):
        return True
    # Legacy results have no typed provider status. Only classify explicit
    # setup errors, never infer availability from a missing tool call.
    return bool(re.search(r"(?:missing|no|invalid) (?:\w+ )?api key|no (?:jev or subq|jev|subq) key (?:is )?saved|"
                          r"(?:jev|subq|claude|codex|opencode) (?:is )?(?:not configured|unavailable)|"
                          r"provider (?:unavailable|not configured)|sign in to (?:claude|codex)",
                          case.get("reply", "") or "", re.I))


def example(case):
    # Never interpolate a reply, a URL, tool arguments or a raw assertion.
    if unavailable(case):
        return "Provider unavailable"
    for message in case.get("failures", []):
        for pattern, label in (
            ("unexpected HTTP request", "Forbidden request observed"),
            ("warning", "Page warning check failed"),
            ("browser_hover was never", "Required hover missing"),
            ("browser_click was never", "Required click missing"),
            ("was never called", "Required tool missing"),
            ("shouldn't be", "Unexpected tool call"),
            ("never finished", "No completed turn"),
            ("reply", "Answer did not match the expected text"),
        ):
            if pattern in message:
                return label
    return "Strict assertion failed"


def history(directory):
    # The TSV is the full-run manifest for runs predating the metadata.
    entries = {}
    for line in (directory / "nightly-pass-rates.tsv").read_text().splitlines():
        row = line.split("\t")
        if len(row) == 4 and row[3] == "full" and re.fullmatch(r"\d{4}-\d\d-\d\d_\d\d-\d\d-\d\d", row[0]):
            entries[row[0]] = row[1:3]
    for stamp in sorted(entries, reverse=True):
        try:
            run = json.loads((directory / (stamp + ".json")).read_text())
            if run.get("metadata", {}).get("scope", "full") != "full":
                continue
            cases = {c["name"]: c for c in run["cases"]}
            if (len(cases) != run["total"] or len(cases) != len(run["cases"])
                    or sum(c["passed"] for c in cases.values()) != run["passed"]
                    or [str(run["passed"]), str(run["total"])] != entries[stamp]):
                continue
            yield stamp, run, cases
        except (OSError, ValueError, KeyError, TypeError):
            continue


def summarize(directory):
    from itertools import islice
    runs = list(islice(history(directory), 8))
    if not runs:
        raise ValueError("No complete nightly results")
    stamp, run, current = runs[0]
    prior = runs[1:]
    rows = []
    for name, case in current.items():
        if case["passed"] and not unavailable(case):
            continue
        seen = [cases[name] for _, _, cases in prior if name in cases]
        repeats = sum(not c["passed"] or unavailable(c) for c in seen)
        status = "repeat" if repeats else "new" if seen else "no baseline"
        scores = case.get("scores", {})
        failed = [axis for axis in AXES if scores.get(axis, {}).get("status") == "fail"]
        rows.append({"name": name if re.fullmatch(r"[a-z0-9-]{1,80}", name) else "redacted",
                     "status": status, "prior_failures": repeats, "prior_seen": len(seen),
                     "unavailable": unavailable(case), "axes": failed,
                     "example": example(case)})
    return {"run": stamp, "passed": run["passed"], "total": run["total"],
            "available_passes": sum(c["passed"] and not unavailable(c) for c in current.values()),
            "missing": sum(unavailable(c) for c in current.values()),
            "prior": [{"run": t, "passed": r["passed"], "total": r["total"]} for t, r, _ in prior],
            "issues": rows}


def render(summary):
    s = summary
    rows = "".join(
        f"<tr><td>{html.escape(r['name'])}</td><td>{r['status']}</td>"
        f"<td>{r['prior_failures']} of {r['prior_seen']}</td>"
        f"<td>{', '.join(r['axes']) or 'Unscored'}</td><td>{r['example']}</td></tr>"
        for r in s["issues"])
    prior = " · ".join(f"{r['run'][:10]} &nbsp; {r['passed']}/{r['total']}" for r in s["prior"])
    return f"""<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Unibrow · Nightly review</title>
<style>body{{font:16px/1.6 system-ui;color:#232825;background:#faf9f5;max-width:960px;margin:8vh auto;padding:0 5%}}
h1{{font:normal 2.6rem Georgia}}h2{{font-size:1rem;margin-top:3rem}}p{{color:#43574f}}
section{{overflow:auto}}table{{width:100%;border-collapse:collapse}}td,th{{text-align:left;border-bottom:1px solid #ccc;padding:.7rem}}</style>
<main><p>UNIBROW &nbsp; / &nbsp; {s['run'][:10]}</p>
<h1>{s['available_passes']} of {s['total']} passed with providers available</h1>
<p>Original strict result {s['passed']}/{s['total']} · {s['missing']} missing providers</p>
<h2>Current issues</h2><section><table><thead><tr><th>Case</th><th>History</th>
<th>Prior misses</th><th>Failed checks</th><th>Redacted example</th></tr></thead>
<tbody>{rows or '<tr><td colspan="5">No issues</td></tr>'}</tbody></table></section>
<p>Prior misses count only nights when the case ran. Unscored results lack separate scores.</p>
<h2>Previous full runs</h2><p>{prior or 'No earlier runs'}</p></main></html>"""


def build(directory):
    summary = summarize(directory)
    output = directory / "nightly"
    output.mkdir(exist_ok=True)
    for filename, body in (("index.html", render(summary)), ("summary.json", json.dumps(summary, indent=2))):
        temp = output / (filename + ".tmp")
        temp.write_text(body)
        temp.replace(output / filename)
    return summary


if __name__ == "__main__":
    data = build(Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent / "results")
    print(json.dumps(data, indent=2))
