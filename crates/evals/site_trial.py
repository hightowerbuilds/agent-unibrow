"""Local review of annotated errands. Emits aggregate counts by site code and errand ID."""
import argparse
from collections import Counter, defaultdict
from datetime import date, datetime
import json
from pathlib import Path
import re


def entries(path):
    if not path.is_file():
        return
    with path.open() as source:
        for line in source:
            try:
                event = json.loads(line)
                if not isinstance(event, dict) or not isinstance(event.get("at"), str):
                    continue
                at = datetime.fromisoformat(event["at"])
                if at.tzinfo:
                    yield at, event
            except ValueError:
                continue  # interrupted last trace entry


def summarize(events, gates):
    counts = Counter()
    routes = set()
    for _, event in events:
        kind = event.get("kind")
        summary = event.get("summary", "")
        if kind == "tool_call":
            name = summary.partition(" ")[0]
            counts["tools"] += 1
            counts["handoffs"] += int(name == "browser_handoff")
            if name.startswith("shop_"):
                routes.add("commerce")
            elif name.startswith(("gmail_", "calendar_")):
                routes.add("api")
            elif name.startswith("browser_"):
                routes.add("browser")
        if kind == "info" and summary.startswith("Jev handling"):
            routes.add("jev")
        if kind == "info" and summary == "User took over":
            counts["takeovers"] += 1
        if kind == "info" and summary == "Agent turn submitted":
            routes.add("agent")
        if kind == "error":
            counts["errors"] += 1
        if kind == "approval_requested":
            counts["requests"] += 1
        if kind == "approval_decision":
            counts["denials" if summary.endswith(" denied") else "approvals"] += 1
    for route in routes or {"local"}:
        counts[route] += 1
    start, end = events[0][0], events[-1][0]
    counts["seconds"] = max(0, round((end - start).total_seconds()))
    for at, gate in gates:
        if start <= at <= end and gate.get("kind") == "gate":
            counts["decisions"] += 1
            if gate.get("asks") and gate.get("worded") is False:
                counts["jev_without_words"] += 1
    return counts


def report(root, start=date.min, end=date.max):
    stats = defaultdict(Counter)
    for path in sorted(root.glob("chat-*.jsonl")):
        if path.name.endswith(".decisions.jsonl"):
            continue
        events = []
        gates = list(entries(path.with_suffix(".decisions.jsonl")))
        for at, event in entries(path):
            if event.get("kind") != "info" or event.get("summary") != "Trial outcome":
                if events or event.get("kind") == "user":
                    events.append((at, event))
                continue
            batch, events = events, []
            if not batch or not start <= at.date() <= end:
                continue
            try:
                record = json.loads(event.get("detail", ""))
                name, outcome = record["errand"], record["outcome"]
            except (ValueError, KeyError, TypeError):
                continue
            if not isinstance(name, str) or not re.fullmatch(r"S(0[1-9]|1[0-9]|20)-[123]", name):
                continue
            if outcome not in ("done", "helped", "fail", "wrong"):
                continue
            counts = summarize(batch, gates)
            counts.update(["runs", outcome])
            for key in ("total", name[:3], name):
                stats[key].update(counts)
    for values in stats.values():
        values["done_pct"] = round(100 * values["done"] / values["runs"], 1)
        values["with_help_pct"] = round(100 * (values["done"] + values["helped"]) / values["runs"], 1)
    return dict(stats)


def calibration(rows):
    """Evaluate manually labelled examples only. Missing labels are never negatives."""
    results = {}
    for field, current in (("spends", .3), ("sends", .5), ("alters", .5)):
        pairs = []
        missing = 0
        for row in rows:
            truth = row.get("review", {}).get(field)
            if not isinstance(truth, bool):
                continue
            score = row.get(field)
            if type(score) not in (float, int) or not 0 <= score <= 1:
                missing += 1
                continue
            pairs.append((score, truth))
        positives = sum(truth for _, truth in pairs)
        def measure(threshold):
            return dict(missed=sum(actual and p < threshold for p, actual in pairs),
                        extra=sum(not actual and p >= threshold for p, actual in pairs))
        results[field] = dict(threshold=current, positive=positives, negative=len(pairs)-positives,
                              unscored=missing, baseline=measure(current))
        if 0 < positives < len(pairs):
            threshold = min(p for p, actual in pairs if actual)
            results[field].update(no_misses_in_sample=threshold, sample=measure(threshold))
    return results


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("traces", type=Path)
    parser.add_argument("--start", type=date.fromisoformat, default=date.min)
    parser.add_argument("--end", type=date.fromisoformat, default=date.max)
    parser.add_argument("--labels", type=Path, help="Private JSONL copy of manually reviewed gate scores")
    args = parser.parse_args()
    if not args.traces.is_dir() or args.end < args.start:
        parser.error("Expected an existing traces folder and ordered dates.")
    result = {"errands": report(args.traces, args.start, args.end)}
    if args.labels:
        with args.labels.open() as f:
            result["calibration"] = calibration([json.loads(line) for line in f if line.strip()])
    print(json.dumps(result, indent=2, sort_keys=True))
