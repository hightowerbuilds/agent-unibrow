"""Run ten matched, model-free trials per flow with the debug desktop binary."""
import json
import os
import re
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from statistics import median

from run_evals import BIN, ROOT, TEST_CLASS, hide_eval_windows

FLOWS = ("quote", "order", "watch")
ARMS = ("direct", "saved", "browser")


def money(cents):
    return f"{'-' if cents < 0 else ''}${abs(cents)/100:.2f}"


def data(flow, day):
    if flow == "quote":
        return f"item,price\nNut,13.98\nSaddle,{9.50 - (day-1)/10:.2f}"
    if flow == "watch":
        return money(2500 - (day//2)*50)
    return f"Shipment {day} in transit"


def expected(flow, day):
    if flow == "quote":
        change = -30*(day-1)
        return f"Change: {money(change)} Total: {money(5646+change)}"
    if flow == "watch" and day % 2 == 0:
        return f"{data(flow, day-1)} → {data(flow, day)}"
    return data(flow, day)


class Supplier(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        def move(path):
            self.send_response(302)
            self.send_header("Location", path)
            self.end_headers()

        if self.path == "/old":
            return move("/new")
        html = {"/new": '<a href="/find">Find parts</a>', "/find": "<h1>Parts found</h1>"}.get(self.path)
        mime = "text/html"
        if not html:
            match = re.fullmatch(r"/(api|index|detail|moved)/(order|quote|watch)\?day=d(10|[1-9])", self.path)
            if not match:
                return self.send_error(404)
            route, flow, trial = match.groups()
            day = int(trial)
            destination = f"/{'moved' if day == 8 else 'detail'}/{flow}?day=d{day}"
            payload = data(flow, day)
            if route == "api":
                if day == 7:
                    return self.send_error(503)
                html, mime = payload, "text/plain"
            elif route == "index":
                html = f'<a href="{destination}">{flow} for day {day}</a>'
            elif route == "detail" and day == 8:
                return move(destination)
            elif flow == "order":
                html = ('<div data-order-id="UB-120"><span data-status>Delivered</span></div>'
                        f'<div data-order-id="UB-12"><span data-status>{payload}</span></div>')
            else:
                html = f'<pre id="value">{payload}</pre>'
        body = html.encode()
        self.send_response(200)
        self.send_header("Content-Type", mime + "; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def verify(rows):
    keys = {(r["flow"], r["arm"], r["day"]) for r in rows}
    if len(rows) != 90 or keys != {(f, a, d) for f in FLOWS for a in ARMS for d in range(1, 11)}:
        raise ValueError("incomplete trial set")
    for r in rows:
        r["success"] = r["value"] == expected(r["flow"], r["day"])
    for flow in FLOWS:
        for arm in ARMS:
            group = [r for r in rows if r["flow"] == flow and r["arm"] == arm]
            print(flow, arm, "median ms", round(median(r["ms"] for r in group), 2),
                  "success", sum(r["success"] for r in group), "calls", sum(r["calls"] for r in group),
                  "fallback calls", sum(r["fallback_calls"] for r in group))
    path = ROOT / "docs/repeat-trials.json"
    path.write_text(json.dumps(rows, ensure_ascii=False, separators=(",", ":\u0020"), indent=2)+"\n")
    for r in rows:
        fallback = (r["arm"], r["day"]) in {("direct", 7), ("saved", 8)}
        if not r["success"] or r["interruptions"] or bool(r["first_error"]) != fallback or r["fallback_calls"] != 4*fallback:
            raise ValueError(r)


def run(port, root):
    hide_eval_windows()
    env = {k: v for k, v in os.environ.items() if not k.startswith("UNIBROW_")}
    env.update(UNIBROW_DATA_DIR=str(root / "profile"), UNIBROW_APP_ID=TEST_CLASS,
               UNIBROW_TEST_EVAL="1", UNIBROW_TEST_REPEAT=str(port))
    log = root / "trial.log"
    with log.open("w") as f:
        proc = subprocess.Popen([str(BIN)], env=env, stdout=f, stderr=f, start_new_session=True)
    try:
        deadline = time.monotonic()+420
        rows, repaired = [], False
        with log.open() as stream:
            while time.monotonic() < deadline and proc.poll() is None:
                line = stream.readline()
                if not line:
                    time.sleep(.2)
                    continue
                if line.startswith("REPEAT {"):
                    rows.append(json.loads(line[7:]))
                    if len(rows) % 15 == 0:
                        print(len(rows), "/ 90")
                elif line.startswith("REPEAT repair passed"):
                    print("Moved page, changed control, replay and restore passed")
                    repaired = True
                elif line.startswith("REPEAT done") and repaired:
                    return verify(rows)
                elif line.startswith("REPEAT error") or "panicked at" in line:
                    break
        raise RuntimeError(log.read_text()[-1300:])
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp, ThreadingHTTPServer(("127.0.0.1", 0), Supplier) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run(server.server_port, Path(tmp))
        finally:
            server.shutdown()
