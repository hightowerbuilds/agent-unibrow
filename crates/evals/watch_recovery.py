"""Exercise a missed day, sign-in and three identical readings in desktop CEF."""
import http.server
from pathlib import Path
import sqlite3
import tempfile
import threading
import time

from desktop_watch import launch, stop
from run_evals import hide_eval_windows, read_trace


class Listing(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Type", "text/html")
        self.end_headers()
        if self.path == "/listing":
            self.wfile.write(self.server.body)


def exercise(root, server):
    url = f"http://127.0.0.1:{server.server_port}/"
    server.body = b'<h1>Session expired</h1><span id="price">$0.01</span>'
    with (root/"app.log").open("w") as log:
        app = launch(root, url, log, fast_watch=True)
        try:
            db = root/"browsing.sqlite3"
            deadline = time.monotonic()+70
            while not db.exists() and time.monotonic() < deadline:
                time.sleep(.1)
            time.sleep(1)
            with sqlite3.connect(db) as conn:
                conn.execute("""INSERT INTO watches(url,label,kind,selector,notify_when,every_min,
                             created,last_value,last_checked,last_success)
                             VALUES(?, 'Strings', 'price', '#price', 'drops', 15, unixepoch()-86400,
                             '$24.99', unixepoch()-86400, unixepoch()-86400)""", (url+"listing",))
                conn.commit()
                previous, baseline = conn.execute("SELECT revision,last_success FROM watches").fetchone()
                for step in range(5):
                    while True:
                        assert time.monotonic() < deadline and app.poll() is None, "checker timed out"
                        time.sleep(.15)
                        row = conn.execute("SELECT revision,last_success,last_value,last_error FROM watches").fetchone()
                        if row[0] != previous:
                            break
                    previous, at, value, error = row
                    print(step+1, value, error or "checked")
                    if step < 2:
                        assert error and at == baseline and value == "$24.99"
                        assert ("Sign in" if step == 0 else "Missing price") in error
                    else:
                        assert not error and at > baseline and value == "$19.99"
                    server.body = (b'<span id="price">Unavailable</span>' if step == 0
                                   else b'<span id="price">$19.99</span>')
                time.sleep(.5)
                alerts = [e for e in read_trace(root) if e["summary"].startswith("Watch fired")]
                assert len(alerts) == 1 and alerts[0]["detail"] == url+"listing", alerts
                assert "$24.99 → $19.99" in alerts[0]["summary"] and time.strftime("%Y-%m-%d") in alerts[0]["summary"]
                print(alerts[0]["summary"], alerts[0]["detail"])
        finally:
            stop(app)


if __name__ == "__main__":
    hide_eval_windows()
    with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(("127.0.0.1", 0), Listing) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise(Path(tmp), server)
        finally:
            server.shutdown()
