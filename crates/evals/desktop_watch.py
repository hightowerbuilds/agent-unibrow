"""Real wall-clock watch baseline. A fresh profile and a loopback listing only."""
import argparse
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


class Listing(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("Content-Type", "text/html")
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(b'<title>Watch sample</title><main><span id="price">$56.46</span></main>')


def usage(pid):
    # Process group includes the app, renderer and utility processes. RSS double counts shared mappings.
    ticks = rss = 0
    for path in Path('/proc').glob('[0-9]*/stat'):
        try:
            stat = path.read_text().rsplit(')', 1)[1].split()
            if int(stat[2]) == pid:
                ticks += int(stat[11]) + int(stat[12]) + int(stat[13]) + int(stat[14])
                rss += int(stat[21])
        except (OSError, IndexError, ValueError):
            continue
    return ticks / os.sysconf('SC_CLK_TCK'), round(rss * os.sysconf('SC_PAGE_SIZE') / 2**20, 1)


def launch(root, url, log, steps='', *, fast_watch=False):
    env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
    env.update(UNIBROW_DATA_DIR=str(root), UNIBROW_START_URL=url,
               UNIBROW_APP_ID=TEST_CLASS, UNIBROW_TEST_PANE=steps)
    if fast_watch:
        env["UNIBROW_WATCH_FAST"] = "1"
    return subprocess.Popen([BIN], env=env, stdout=log, stderr=log, start_new_session=True)


def stop(child):
    child.terminate()
    try:
        child.wait(timeout=8)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait()


def monitor(root, url, seconds):
    db = root / 'browsing.sqlite3'
    with (root/'launch.log').open('w') as log:
        start = time.monotonic()
        app = launch(root, url, log)
        try:
            while not db.exists() or db.stat().st_size == 0:
                assert app.poll() is None and time.monotonic() - start < 12
                time.sleep(.1)
            time.sleep(1)
            with sqlite3.connect(db) as conn:
                conn.execute("""INSERT INTO watches(url,label,kind,selector,notify_when,every_min,created)
                             VALUES(?, 'Desktop baseline', 'text', '#price', 'changes', 1, unixepoch())""",
                             (url+'listing',))
                conn.commit()
                previous = None
                checks = 0
                while True:
                    elapsed = time.monotonic()-start
                    assert app.poll() is None
                    stamp, value, error = conn.execute(
                        'SELECT last_checked,last_value,last_error FROM watches').fetchone()
                    if stamp != previous:
                        assert not error and '56.46' in (value or ''), (value, error)
                        previous = stamp
                        checks += 1
                    cpu, rss = usage(app.pid)
                    print(json.dumps(dict(seconds=round(elapsed, 2), cpu_s=cpu,
                                          rss_mib=rss, checks=checks)), flush=True)
                    if elapsed >= seconds:
                        assert checks >= seconds // 100 and checks > 0
                        break
                    time.sleep(min(30, seconds-elapsed))
        finally:
            stop(app)


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--seconds', type=int, default=3600)
    args = parser.parse_args()
    hide_eval_windows()
    with tempfile.TemporaryDirectory(prefix='ub-watch-') as temp, http.server.ThreadingHTTPServer(('127.0.0.1', 0), Listing) as srv:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        monitor(Path(temp), f'http://localhost:{srv.server_port}/', args.seconds)
