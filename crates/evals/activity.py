"""Counting browsing activity in a real window: time, pages, redirects,
blocked sites, turning it off, and what a question sends to Jev. Uses a
disposable profile, loopback pages and a local stand-in for Jev."""
from concurrent.futures import ThreadPoolExecutor
import http.server
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
import time

from run_evals import BIN
from desktop_watch import stop

asked = []


class Site(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body, kind='text/html', status=200, **headers):
        self.send_response(status)
        for name, value in {'Content-Type': kind, **headers}.items():
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body.encode())

    def do_GET(self):
        if self.path == '/hop':
            return self.reply('', status=302, Location='/private-path-two')
        self.reply(f'<title>Secret title {self.path}</title><h1 id="a">Page</h1>')

    def do_POST(self):
        asked.append(self.rfile.read(int(self.headers['Content-Length'])).decode())
        self.reply(json.dumps({'answers': {'fact': {'choice': '0', 'probabilities': {'0': 0.8, '1': 0.15}}}}), 'application/json')


def run(port, pane, shell, done):
    base = f'http://localhost:{port}'
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
        env.update(UNIBROW_DATA_DIR=tmp, UNIBROW_APP_ID='agent-unibrow-eval', UNIBROW_START_URL=base + '/private-path-one',
                   UNIBROW_TEST_ACTIVITY='1', UNIBROW_TEST_DECISION_PORT=str(port),
                   UNIBROW_TEST_PANE=pane.replace('{}', base), UNIBROW_TEST_SHELL=shell)
        log = folder/'desktop.log'
        with log.open('w') as output:
            child = subprocess.Popen([BIN], env=env, stdout=output, stderr=output, start_new_session=True)
            try:
                for _ in range(200):
                    time.sleep(.2)
                    if child.poll() is not None or done in log.read_text():
                        break
            finally:
                if child.poll() is None:
                    stop(child)
        text = log.read_text()
        assert done in text, text[-2000:]
        path = folder/'activity.sqlite3'
        assert path.stat().st_mode & 0o777 == 0o600
        with sqlite3.connect(path) as db:
            rows = db.execute('SELECT site, who, sum(millis), sum(pages) FROM activity GROUP BY site, who').fetchall()
            everything = '\n'.join(db.iterdump())
        # The trace and the chats must not hold the answers.
        # (Only this test's own steps are noted there.)
        lines = [line for f in folder.rglob('*.jsonl') for line in f.read_text(errors='replace').splitlines()]
        kept = '\n'.join(line for line in lines if 'Shell test:' not in line)
        assert 'You opened' not in kept and 'about your browsing' not in kept, kept[-800:]
        assert 'Secret title' not in everything and 'private-path' not in everything, everything
        return rows, text


def counted(port):
    """Three pages: the first, one through a redirect, one more. The same
    page scrolled to a heading isn't another."""
    rows, text = run(port, 'wait;open:{}/hop;wait;open:{}/three;wait;open:{}/three#a;wait',
                     'desktop;' + 'wait;' * 42 + 'activity:1;activityask:How many pages did I open?;' + 'wait;' * 6 + 'activitylast',
                     'activity said')
    assert [(r[0], r[1], r[3]) for r in rows] == [('localhost', 0, 3)], (rows, text[-1500:])
    assert 4_000 < rows[0][2] < 60_000, rows
    assert len(asked) == 1, len(asked)
    assert 'localhost' in asked[0] and 'Secret title' not in asked[0] and 'private-path' not in asked[0], asked[0]
    answer = text.split('activity said', 1)[1]
    assert 'jev=[("You opened 3 pages on 1 site today.", 80)' in answer, answer[:800]
    return f'Counted 3 pages and {rows[0][2] / 1000:.0f} s, and sent Jev totals only.'


def off(port):
    rows, _ = run(port, 'wait;wait;wait;open:{}/two;wait;open:{}/three;wait;log', 'desktop;activityoff', 'pane test: log\n')
    assert sum(r[3] for r in rows) <= 1 and sum(r[2] for r in rows) < 4_000, rows
    return 'Counted nothing once turned off.'


if __name__ == '__main__':
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Site) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        with ThreadPoolExecutor(2) as pool:
            for line in pool.map(lambda check: check(server.server_port), (counted, off)):
                print(line)
        server.shutdown()
