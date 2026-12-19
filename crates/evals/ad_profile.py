"""Foreground CEF smoke test. Uses a disposable profile, a loopback shop and no agent."""
import http.server
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
import time

from run_evals import BIN
from desktop_watch import stop


class Shop(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path == '/go':
            self.send_response(302)
            self.send_header('Location', '/item/PRIVATE-MARKER')
            self.end_headers()
            return
        self.send_response(200)
        self.send_header('Content-Type', 'text/html')
        self.end_headers()
        self.wfile.write(b'<title>PRIVATE-MARKER</title><a style="display:block;height:260px" href="/cart">Cart</a>')


def check(folder, port):
    profile = folder/'ad-profile.sqlite3'
    with sqlite3.connect(profile) as db:
        db.execute("CREATE TABLE settings(id INTEGER PRIMARY KEY, paused INTEGER, rules INTEGER)")
        db.execute("INSERT INTO settings VALUES(1,0,1)")
    origin = f'http://127.0.0.1:{port}'
    env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
    env.update(UNIBROW_DATA_DIR=str(folder), UNIBROW_APP_ID='unibrow-ad-check',
               UNIBROW_TEST_AD_PORT=str(port), UNIBROW_START_URL=origin+'/',
               UNIBROW_TEST_PANE=f'open:{origin}/go;userclick:80:60;log')
    log = folder/'desktop.log'
    with log.open('w') as output:
        child = subprocess.Popen([BIN], env=env, stdout=output, stderr=output, start_new_session=True)
        try:
            for _ in range(80):
                time.sleep(.2)
                if child.poll() is not None or 'pane test: log' in log.read_text():
                    break
            assert child.poll() is None, log.read_text()[-600:]
            with sqlite3.connect(profile) as db:
                rows = db.execute("SELECT site,kind FROM activity ORDER BY kind").fetchall()
            assert rows == [('reverb.com','Cart'),('reverb.com','Product')], (rows,log.read_text()[-600:])
            assert b'PRIVATE-MARKER' not in profile.read_bytes()
            assert 'Agent turn submitted' not in log.read_text()
            print('Foreground redirect and click recorded. Startup and raw identifiers excluded.')
        finally:
            if child.poll() is None:
                stop(child)


if __name__ == '__main__':
    with http.server.ThreadingHTTPServer(('127.0.0.1',0), Shop) as server, tempfile.TemporaryDirectory() as tmp:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp),server.server_port)
        finally:
            server.shutdown()
