"""Ad blocking and login filling in a real window. Uses a disposable profile,
loopback pages and its own filter list. No agent, no downloads."""
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from run_evals import BIN
from desktop_watch import stop

LIST = '[Adblock Plus 2.0]\n||127.0.0.1^$script\n/pixel.gif$image\nlocalhost##.promo\n'
STATE = ("js:JSON.stringify({ad:window.adRan===true,app:window.appRan===true,"
         "promo:getComputedStyle(document.querySelector('.promo')).display,"
         "user:document.querySelector('#user').value,pw:document.querySelector('#pw').value.length,"
         "typed:window.typed||0})")


class Site(http.server.BaseHTTPRequestHandler):
    seen = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        port = self.server.server_port
        self.seen.append(self.path)
        kind, body = {
            '/': ('text/html', f'''<title>Shop</title><script src="/app.js"></script>
                <script src="http://127.0.0.1:{port}/ad.js"></script><img src="/pixel.gif">
                <div class="promo">Ad box</div>
                <form oninput="window.typed=(window.typed||0)+1"><input id="user" name="username">
                <input id="pw" type="password"></form>'''),
            '/app.js': ('text/javascript', 'window.appRan=true'),
            '/ad.js': ('text/javascript', 'window.adRan=true'),
        }.get(self.path, ('text/plain', ''))
        self.send_response(200)
        # A strict policy must not stop ad boxes being hidden.
        if self.path == '/':
            self.send_header('Content-Security-Policy', "style-src 'none'")
        self.send_header('Content-Type', kind)
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(body.encode())


def check(folder, port):
    (folder/'adblock').mkdir()
    (folder/'adblock/easylist.txt').write_text(LIST)
    (folder/'adblock/settings.json').write_text('{"enabled":true}')
    page = f'http://localhost:{port}/'
    env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
    steps = ['wait', f'open:{page}', 'wait', 'blocked', STATE, 'filllogin', 'wait', STATE,
             'shield', 'wait', 'wait', 'blocked', STATE, 'log']
    env.update(UNIBROW_DATA_DIR=str(folder), UNIBROW_APP_ID='agent-unibrow-eval', UNIBROW_START_URL='about:blank',
               UNIBROW_TEST_LOGIN='localhost|ada|open-sesame', UNIBROW_TEST_PANE=';'.join(steps))
    log = folder/'desktop.log'
    with log.open('w') as output:
        child = subprocess.Popen([BIN], env=env, stdout=output, stderr=output, start_new_session=True)
        try:
            for _ in range(250):
                time.sleep(.2)
                if child.poll() is not None or 'pane test: log' in log.read_text():
                    break
            text = log.read_text()
            assert child.poll() is None, text[-1500:]
        finally:
            if child.poll() is None:
                stop(child)
    states = [json.loads(line.split('js => ', 1)[1]) for line in text.splitlines() if 'js => {"ad"' in line]
    counts = [line.rsplit(' ', 1)[1] for line in text.splitlines() if 'pane test: blocked ' in line]
    assert len(states) == 3 and len(counts) == 2, text[-2500:]
    blocked, filled, allowed = states
    assert blocked == {'ad': False, 'app': True, 'promo': 'none', 'user': '', 'pw': 0, 'typed': 0}, blocked
    assert counts == ['2', '0'], counts
    assert (filled['user'], filled['pw']) == ('ada', 11) and filled['typed'] == 2, filled
    assert allowed['ad'] and allowed['promo'] == 'block', allowed
    assert Site.seen.count('/ad.js') == 1 and Site.seen.count('/pixel.gif') == 1, Site.seen
    assert json.loads((folder/'adblock/settings.json').read_text())['allowed'] == ['localhost']
    assert 'open-sesame' not in text
    print('Blocked the ad script and tracking pixel, hid the ad box, filled the login, then allowed the site.')


if __name__ == '__main__':
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Site) as server, tempfile.TemporaryDirectory() as tmp:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp), server.server_port)
        finally:
            server.shutdown()
