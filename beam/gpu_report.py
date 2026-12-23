"""Replay a matched three-pane run. Only counters are persisted."""
import argparse
import gzip
import json
import math
from pathlib import Path


def percent(part, total):
    if not 0 <= part <= total or total <= 0:
        raise ValueError("invalid counter delta")
    return 100 * part / total


def summarize(rows, scale, gpu):
    if len(rows) != 601 or not 599 <= rows[-1]["seconds"] <= 605:
        raise ValueError("expected a warm baseline and 600 one-second samples")
    first, last = rows[0], rows[-1]
    ids = first["tabs"]
    if len(set(ids)) != 3:
        raise ValueError("expected three distinct tabs")
    times = []
    for n, row in enumerate(rows):
        w, h, pct = row["viewport"]
        if (pct != 100 * scale or row["dpr"] != scale or row["css_width"] != w
                or row["sizes"][0] != [w * scale, h * scale]):
            raise ValueError(f"wrong scale at {n}")
        if row["tabs"] != ids or row["counts"] != [(n + 2 - i) // 3 for i in range(3)]:
            raise ValueError(f"wrong text or binding at {n}")
        if len(row["meters"]) != 3 or len(row["textures"]) != 3:
            raise ValueError(f"missing pane at {n}")
        for entry in row["textures"]:
            if gpu != bool(entry and entry["copies"]):
                raise ValueError(f"wrong renderer at {n}")
        if not n:
            continue
        before = rows[n - 1]
        pane = (n - 1) % 3
        if row["active"] != ids[pane] or row["chart_frames"] <= before["chart_frames"]:
            raise ValueError(f"wrong focus or stalled chart at {n}")
        if not 0 <= row["dropped"] - before["dropped"] < row["total"] - before["total"]:
            raise ValueError(f"stalled playback at {n}")
        for i, (old, new) in enumerate(zip(before["meters"], row["meters"])):
            if new["missed"] < old["missed"] or new["drawn"] < old["drawn"]:
                raise ValueError(f"counter reset at {n}")
            if (i < 2 or pane == i) and new["drawn"] == old["drawn"]:
                raise ValueError(f"stalled pane {i} at {n}")
        us = row["meters"][pane]["latency_us"]
        if not isinstance(us, int) or us <= 0:
            raise ValueError(f"no marker for input {n}")
        times.append(us)
    skipped = []
    for old, new in zip(first["meters"], last["meters"]):
        missed = new["missed"] - old["missed"]
        skipped.append(percent(missed, new["drawn"] - old["drawn"] + missed))
    drops = percent(last["dropped"] - first["dropped"], last["total"] - first["total"])
    p95 = sorted(times)[math.ceil(.95 * len(times)) - 1] / 1000
    cpu = 100 * (last["cpu_s"] - first["cpu_s"]) / last["seconds"]
    peak = max(row["rss_mib"] for row in rows)
    tail = last["rss_mib"] - rows[60]["rss_mib"]
    copies = "—"
    if gpu:
        def delta(key):
            return sum(b[key] - a[key] for a, b in zip(first["textures"], last["textures"]))
        mean = delta("callback_us") / (delta("copies") + delta("busy")) / 1000
        worst = max(t["max_us"] for t in last["textures"]) / 1000
        fds = [row["textures"][0]["descriptors"] for row in rows]
        copies = f"{mean:.2f}/{worst:.2f} | {delta('busy')} | {min(fds)}–{max(fds)}"
    else:
        copies = "— | — | —"
    verdict = "pass" if p95 < 50 and max(drops, *skipped) < 1 else "hold"
    skips = "/".join(f"{n:.3f}" for n in skipped)
    return (f"{p95:.2f} | {skips} | {drops:.3f} | {cpu:.1f} | {peak:.0f} | {tail:+.0f} | "
            f"{copies} | {verdict}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    print("| PCI | Scale | Round | Path | p95 ms | Skips % | Drops % | CPU % | Peak MiB | Δ MiB | Copy ms | Busy | FDs | Timing |")
    print("| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |")
    for path in sorted(args.files):
        device, scale, iteration, host = path.name.split(".")[0].split("-")
        if host not in ("buffered", "gpu"):
            raise ValueError("unexpected host")
        with (gzip.open if path.suffix == ".gz" else open)(path, "rt") as stream:
            result = summarize([json.loads(line) for line in stream], int(scale), host == "gpu")
        print(f"| {device} | {scale}× | {iteration} | {host} | {result} |")
