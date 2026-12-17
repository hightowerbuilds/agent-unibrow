"""Scoring and provenance shared by interactive and nightly browser evals."""

import hashlib
import json
import subprocess

AXES = ("outcome", "method", "permissions")


class Checks:
    """One source for both the original strict verdict and the three scores."""

    def __init__(self):
        self.counts = dict.fromkeys(AXES, 0)
        self.failures = []

    def require(self, axis, condition, message):
        self.counts[axis] += 1
        if not condition:
            self.failures.append((axis, message))

    def verdict(self):
        scores = {}
        for axis, count in self.counts.items():
            failures = [message for key, message in self.failures if key == axis]
            status = "fail" if failures else "pass" if count else "not_checked"
            scores[axis] = {"status": status, "checks": count, "failures": failures}
        return {
            "passed": not self.failures,
            "failures": [message for _, message in self.failures],
            "scores": scores,
        }

    def before_relaunch(self, first):
        for axis, score in first["scores"].items():
            self.counts[axis] += score["checks"]
            self.failures.extend((axis, f"before relaunch: {f}") for f in score["failures"])


def provenance(root, evals, scope):
    def git(*args):
        return subprocess.check_output(["git", *args], cwd=root, text=True,
                                       stderr=subprocess.DEVNULL).strip()

    try:
        revision = git("rev-parse", "HEAD")
        dirty = bool(git("status", "--porcelain"))
    except (OSError, subprocess.CalledProcessError):
        revision = dirty = None

    # Hash the pristine inputs, before individual cases mutate the served copy.
    digest = hashlib.sha256()
    for path in [evals / "cases.json", *sorted((evals / "fixtures").rglob("*"))]:
        if path.is_file():
            digest.update(path.relative_to(evals).as_posix().encode() + b"\0")
            digest.update(hashlib.sha256(path.read_bytes()).digest())
    return {"revision": revision, "dirty": dirty, "scope": scope,
            "fixture_version": "sha256:" + digest.hexdigest()}


def execution(case, trace):
    """Attribute turns to their actual route. Startup alone runs no agent."""
    routes = []
    pending = None
    configured = "unknown"
    for event in trace:
        summary = event.get("summary", "")
        kind = event.get("kind")
        detail = event.get("detail") or ""
        if kind == "info" and summary.startswith("Starting "):
            configured = summary.removeprefix("Starting ")
        elif kind == "info" and summary == "Agent turn submitted":
            settings = json.loads(detail)
            pending = {"backend": settings["backend"], "model": settings["model"] or "unknown",
                       "agent_involved": True}
            routes.append(pending)
        elif kind == "info" and pending and summary.startswith("Claude Code session: "):
            # A cancelled turn can have an empty completion model. The session
            # resolves a configured alias (e.g. opus) before that happens.
            model, separator, _ = summary.removeprefix("Claude Code session: ").partition(" via ")
            if separator and model:
                pending["model"] = model
        elif kind == "tool_call" and pending is None:
            # Also recognize traces saved before dispatch was instrumented.
            pending = {"backend": configured, "model": "unknown", "agent_involved": True}
            routes.append(pending)
        elif kind == "assistant" and summary.startswith("Turn finished"):
            # The reply itself can contain text resembling a model label.
            model = detail.rpartition("\n\nmodel: ")[2].partition("\n")[0].strip()
            if summary in ("Turn finished (share cancelled)", "Turn finished (local order)"):
                routes.append({"backend":"none","model":"none","agent_involved":False})
            elif summary.startswith("Turn finished (jev"):
                for name in model.split("+"):
                    backend = {"jev": "Jev", "subq": "SubQ", "no provider": "none"}.get(
                        name.lower().split("-")[0], "unknown")
                    routes.append({"backend": backend, "model": name or "unknown",
                                   "agent_involved": False})
            elif summary.startswith("Turn finished (SubQ "):
                routes.append({"backend": "SubQ", "model": model or "unknown", "agent_involved": False})
            else:
                if pending is None:
                    pending = {"backend": configured, "model": "unknown", "agent_involved": True}
                    routes.append(pending)
                if model:
                    pending["model"] = model
                pending = None

    unknown = not routes and (case.get("task") or not trace)
    fallback = "unknown" if unknown else "none"
    return {
        "backends": sorted({r["backend"] for r in routes}) or [fallback],
        "models": sorted({r["model"] for r in routes}) or [fallback],
        "agent_involved": None if unknown else any(r["agent_involved"] for r in routes),
        "mocked": bool(case.get("decision_mock") or case.get("subq_mock")),
    }


def report(results, metadata):
    counts = {axis: {"pass": 0, "fail": 0, "not_checked": 0} for axis in AXES}
    for case in results:
        for axis in AXES:
            counts[axis][case["scores"][axis]["status"]] += 1
    agents = sum(r["execution"]["agent_involved"] is True for r in results)
    unknown = sum(r["execution"]["agent_involved"] is None for r in results)
    return {
        "passed": sum(r["passed"] for r in results),
        "total": len(results),
        "metadata": {
            **metadata,
            "backends": sorted({b for r in results for b in r["execution"]["backends"]}),
            "models": sorted({m for r in results for m in r["execution"]["models"]}),
            "agent_involved": True if agents else None if unknown else False,
            "agent_cases": agents,
            "unknown_agent_cases": unknown,
        },
        "scores": counts,
        "cases": results,
    }


def print_case(result):
    mark = "PASS" if result["passed"] else "FAIL"
    execution = result["execution"]
    route = f"{', '.join(execution['backends'])} / {', '.join(execution['models'])}"
    agent = {True: "yes", False: "no", None: "unknown"}[execution["agent_involved"]]
    print(f"{mark} {result['name']} ({result['seconds']}s, {len(result['tool_calls'])} tool calls) "
          f"{route}{' (mock)' if execution['mocked'] else ''} · agent {agent}")
    print("     " + " · ".join(f"{axis} {score['status'].replace('_', ' ')}"
                              for axis, score in result["scores"].items()))
    for axis, score in result["scores"].items():
        for failure in score["failures"]:
            print(f"     - [{axis}] {failure}")


def print_summary(run):
    meta = run["metadata"]
    revision = (meta["revision"] or "unknown")[:12] + (" (dirty)" if meta["dirty"] else "")
    print(f"\n{run['passed']}/{run['total']} passed (strict) · {meta['agent_cases']} agent cases · "
          f"{meta['unknown_agent_cases']} unknown · {revision} · fixtures {meta['fixture_version'][:19]}")
    for axis, counts in run["scores"].items():
        print(f"  {axis:12} {counts['pass']} passed · {counts['fail']} failed · {counts['not_checked']} not checked")
