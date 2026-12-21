"""Exercise sequential HTML media playback and cancellation on local pages."""
from contextlib import ExitStack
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
        elif self.path in ('/one', '/two', '/three'):
            self.server.pages.append(self.path)
            self.server.events.append(self.path)
            # Two players, with the first still empty, as on a music site.
            player = '<audio></audio><audio' if self.path == '/two' else '<audio controls'
            data = f'''<title>{self.path}</title>
                {player} src="/audio"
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


def exercise(servers, action):
    server = servers[0]
    origin = f'http://localhost:{server.server_port}/'
    events = []
    for site in servers:
        site.events = events
        site.pages = []
    queue = json.dumps({'tracks': [
        {'title': name, 'url': f'http://localhost:{site.server_port}/{name}'}
        for name, site in zip(('one', 'two', 'three'), servers, strict=True)
    ]})
    with tempfile.TemporaryDirectory(prefix='ub-playlist-') as root:
        steps = 'playlist:' + queue + action
        log = run(Path(root), origin, 'wait;' * (29 if action else 74) + 'quit', steps, 32, True)
    print(events, flush=True)
    assert '/one' in events, log[-800:]
    if action:
        assert '/three' not in events and '/two' not in events and '/ended/one' not in events
        if action == ';playlist-stop':
            assert '/playing/one' not in events or '/paused/one' in events
        else:
            assert '/away' in events
    else:
        expected = []
        for name, site in zip(('one', 'two', 'three'), servers, strict=True):
            assert '/' + name in site.pages
            expected.extend(['/' + name, '/playing/' + name, '/ended/' + name])
        assert [event for event in events if event in expected] == expected, [s for s in log.splitlines() if "playlist" in s]
    print('PASS', action or 'sequential playback')


if __name__ == '__main__':
    hide_eval_windows()
    with ExitStack() as stack:
        servers = [stack.enter_context(http.server.ThreadingHTTPServer(('127.0.0.1', 0), Music)) for _ in range(3)]
        for site in servers:
            threading.Thread(target=site.serve_forever, daemon=True).start()
            stack.callback(site.shutdown)
        exercise(servers, '')
        exercise(servers, ';playlist-stop')
        exercise(servers, f';open:http://localhost:{servers[0].server_port}/away')
