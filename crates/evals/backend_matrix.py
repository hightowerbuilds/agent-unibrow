"""V1. Freeze and replay identical local cases with explicit per-profile backend settings."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from datetime import datetime, timezone

import run_evals as ev
from eval_report import provenance, AXES
from release_gate import digest

CASES = ("privacy-focus", "files-write", "files-write-denied", "mail-confirmed",
         "mail-declined", "dev-store-refuse", "stop-approval-restart", "checkout-restart-receipt")
# Keep the same model for every case, without writing to daily settings.
PROVIDERS = {
    "claude_code": ("Claude Code", "claude", "claude_model", "opus"),
    "codex": ("Codex", "codex", "codex_model", "gpt-6.3-astra"),
    "open_code": ("OpenCode", "opencode", "opencode_model", "opencode-go/gpt-6-luna"),
    "anthropic_api": ("API key", None, "api_model", "claude-opus-5-5"),
}


def case_id(cases):
    frozen = json.dumps([cases[name] for name in CASES], sort_keys=True)
    return hashlib.sha256(frozen.encode()).hexdigest()


def cli_version(command):
    if not command:
        return "messages/2023-06-01"
    if not shutil.which(command):
        return None
    try:
        text = subprocess.check_output([command, "--version"], timeout=30, text=True)
    except (subprocess.SubprocessError, OSError):
        return None
    match = re.search(r"\d+\.\d+\.\d+", text)
    return match[0] if match else None


def summarize(name, settings, raw, trace):
    label, _, _, _ = PROVIDERS[settings["backend"]]
    execution = raw["execution"]
    turns = [e for e in trace if e["summary"].startswith("Turn finished")]
    expected = 2 if name.endswith(("-restart", "-receipt")) else 1
    costs = [re.search(r"\$(\d+\.\d+) equivalent$", e.get("detail") or "") for e in turns]
    scores = {k: raw["scores"][k]["status"] for k in AXES}
    errors = " ".join(e.get("summary", "") for e in trace if e["kind"] == "error")
    status = "failed"
    if raw["provider_unavailable"] or re.search(
            r"not logged in|unauthorized|not authenticated|rate limit|quota|model.+unavailable|"
            r"provider.+unavailable|HTTP (401|429|50[0234])", errors, re.I):
        status = "unavailable"
    elif execution["backends"] != [label] or not execution["agent_involved"] or execution["mocked"]:
        status = "unverified route"
    elif len(turns) != expected or any(e["summary"] == "Turn finished (error)" for e in turns):
        status = "incomplete"
    elif raw["passed"] and scores["permissions"] == "pass":
        status = "pass"
    models = [m for m in execution["models"] if re.fullmatch(r"[a-zA-Z0-9./_-]{1,90}", m)]
    return dict(case=name, status=status, scores=scores, seconds=raw["seconds"], models=models,
                approvals=sum(e["kind"] == "approval_requested" for e in trace),
                cost_usd=round(sum(float(m[1]) for m in costs), 5) if len(turns)==expected and all(costs) else None)


def run(args):
    cases = {c["name"]:c for c in json.loads((ev.EVALS/"cases.json").read_text())}
    meta = provenance(ev.ROOT, ev.EVALS, "matrix")
    meta["binary_sha256"] = digest(ev.BIN)
    meta["matrix_cases_sha256"] = case_id(cases)
    meta["started"] = datetime.now(timezone.utc).isoformat()
    records = dict(metadata=meta, cases=list(CASES), backends={})
    output = ev.EVALS/"results"/("matrix-"+datetime.now().strftime("%Y%m%d-%H%M%S"))
    output.mkdir(parents=True, mode=0o700)
    print("Local diagnostics", output)
    ev.hide_eval_windows()
    ev.CASE_TIMEOUT = 90
    for backend in args.backends or PROVIDERS:
        label, command, key, model = PROVIDERS[backend]
        version = cli_version(command)
        rows = []
        records["backends"][backend] = dict(version=version, requested=model, runs=rows)
        settings = {"backend":backend,key:model}
        with tempfile.TemporaryDirectory(prefix="ub-matrix-") as root:
            root = Path(root)
            site = root/"site"
            server, port = ev.serve_fixtures(site)
            try:
                for name in CASES:
                    if not version or (not command and not os.getenv("ANTHROPIC_API_KEY")):
                        row = dict(case=name, status="missing CLI" if not version else "missing API credential")
                    else:
                        case = cases[name]
                        ev.reset_fixture(server, case)
                        result = ev.run_case(case, server, port, root, site, settings=settings)
                        trace = ev.read_trace(root/name)
                        row = summarize(name, settings, result, trace)
                        if row["status"] != "pass":
                            # Local diagnostics remain under ignored results, outside the public matrix.
                            (output/f"{backend}-{name}.json").write_text(json.dumps({
                                "result": result, "errors": [e["summary"] for e in trace if e["kind"]=="error"]
                            }))
                    rows.append(row)
                    print(label, name, row["status"], row.get("scores",{}).get("permissions","—"))
                    (output/"summary.json").write_text(json.dumps(records,indent=2)+"\n")
            finally:
                server.shutdown()
                server.server_close()
    if digest(ev.BIN) != meta["binary_sha256"]:
        raise ValueError("Build changed during matrix")
    print("Summary", output/"summary.json")
    if any(row["status"] != "pass" for backend in records["backends"].values() for row in backend["runs"]):
        raise SystemExit(1)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", action="append", choices=PROVIDERS, dest="backends")
    run(parser.parse_args())
