"""Exercise sequential HTML media playback and cancellation on local pages."""
import http.server
import json
from pathlib import Path
import tempfile
import threading

from desktop_restart import run
from run_evals import hide_eval_windows


class Music(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        kind = 'text/html'
        if self.path == '/audio':
            data = (Path(__file__).parent / 'fixtures/media/silent.mp3').read_bytes()
            kind = 'audio/mpeg'
        elif self.path in ('/one', '/two'):
            self.server.events.append(self.path)
            data = f'''<title>{self.path}</title>
                <audio controls src="/audio"
                  onplaying="fetch('/playing{self.path}')"
                  onended="fetch('/ended{self.path}')"
                  onpause="fetch('/paused{self.path}')"></audio>'''.encode()
        else:
            self.server.events.append(self.path)
            data = b'<title>Music</title>'
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(data)))
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(data)


def exercise(server, action):
    origin = f'http://localhost:{server.server_port}/'
    server.events = []
    queue = json.dumps({'tracks': [{'title': name, 'url': origin + name} for name in ('one', 'two')]})
    with tempfile.TemporaryDirectory(prefix='ub-playlist-') as root:
        steps = 'playlist:' + queue + action
        log = run(Path(root), origin, 'wait;' * (29 if action else 46) + 'quit', steps, 24, True)
    events = server.events
    print(events, flush=True)
    assert '/one' in events, log[-800:]
    if action:
        assert '/two' not in events and '/ended/one' not in events
        if action == ';playlist-stop':
            assert '/playing/one' not in events or '/paused/one' in events
        else:
            assert '/away' in events
    else:
        expected = ['/one', '/playing/one', '/ended/one', '/two', '/playing/two', '/ended/two']
        assert [event for event in events if event in expected] == expected, [s for s in log.splitlines() if "playlist" in s]
    print('PASS', action or 'sequential playback')


if __name__ == '__main__':
    hide_eval_windows()
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Music) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        exercise(server, '')
        exercise(server, ';playlist-stop')
        exercise(server, f';open:http://localhost:{server.server_port}/away')
