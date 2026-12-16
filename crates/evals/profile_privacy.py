"""Run both real profiles twice with a temporary home and a local cookie origin."""
import http.server
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
import time
from run_evals import BIN, TEST_CLASS, hide_eval_windows


class Origin(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        who = self.path.strip("/")
        if who not in ("daily", "experiment"):
            self.send_error(404)
            return
        self.server.seen[who] = self.headers.get("Cookie", "")
        body = f"<title>{who} workspace</title>Local profile test".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Set-Cookie", f"owner={who}; Path=/; Max-Age=3600; SameSite=Strict")
        self.end_headers()
        self.wfile.write(body)


def run(root, server):
    base = root / "data"
    profiles = {"daily": base / "agent-unibrow", "experiment": base / "agent-unibrow-experiment"}
    env = {k:v for k,v in os.environ.items() if not k.startswith("UNIBROW_")}
    env.update(HOME=str(root), XDG_DATA_HOME=str(base), XDG_CONFIG_HOME=str(root/"config"),
               XDG_CACHE_HOME=str(root/"cache"), UNIBROW_APP_ID=TEST_CLASS)
    url = f"http://localhost:{server.server_port}"
    for name, folder in profiles.items():
        folder.mkdir(parents=True)
        (folder/"site_permissions.json").write_text(json.dumps({url:{"location":name=="daily"}}))
        (folder/"logins.json").write_text(json.dumps([{"site":"localhost","username":name,"added":1}]))
    for restart in (False, True):
        server.seen = {}
        children = []
        try:
            for name in (reversed(profiles) if restart else profiles):
                launch = dict(env, UNIBROW_START_URL=f"{url}/{name}")
                if name == "experiment":
                    launch.update(UNIBROW_DATA_DIR=str(profiles[name]), UNIBROW_EXPERIMENT_PROFILE="1",
                                  UNIBROW_ALLOW_GMAIL="1", UNIBROW_AUTOSEND="test hooks must stay disabled")
                with (root/f"{name}.log").open("w") as log:
                    children.append(subprocess.Popen([BIN], env=launch, stdout=log, stderr=log, start_new_session=True))
            for _ in range(100):
                if len(server.seen)==2:
                    break
                time.sleep(.2)
            assert all(p.poll() is None for p in children)
            assert server.seen == {n: f"owner={n}" if restart else "" for n in profiles}, server.seen
            # Allow Chromium's asynchronous persistent cookie store to flush.
            time.sleep(2 if restart else 35)
            for name, folder in profiles.items():
                workspace = folder/"workspace" if name=="experiment" else root/"Desktop/unibrow-workspace"
                draft = workspace/"Files"/"profile.txt"
                if not restart:
                    draft.write_text(name)
                assert draft.read_text()==name
                assert json.loads((folder/"site_permissions.json").read_text())[url]["location"] == (name=="daily")
                assert json.loads((folder/"logins.json").read_text())[0]["username"]==name
                with sqlite3.connect((folder/"browsing.sqlite3").as_uri()+"?mode=ro",uri=True) as db:
                    assert {v[0] for v in db.execute("SELECT url FROM visits")}=={f"{url}/{name}"}
                if name=="experiment":
                    trace = "".join(f.read_text() for f in (folder/"traces").glob("*.jsonl"))
                    assert "Gmail tools off in the experiment profile" in trace and "Agent turn submitted" not in trace
            print("PASS", "restart with reversed launch order" if restart else "concurrent daily and experiment", flush=True)
        finally:
            for child in children:
                child.terminate()
            for child in children:
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


if __name__ == "__main__":
    hide_eval_windows()
    with tempfile.TemporaryDirectory(prefix="ub-profiles-") as home, http.server.ThreadingHTTPServer(("127.0.0.1",0),Origin) as server:
        threading.Thread(target=server.serve_forever,daemon=True).start()
        try:
            run(Path(home),server)
        finally:
            server.shutdown()
