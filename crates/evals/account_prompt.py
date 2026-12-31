"""A site asking for the browser's own account chooser ("Sign in with Google",
FedCM) or a digital ID must not take the app down. A loopback sign-in provider with one
signed-in account. Disposable profile, no agent."""
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from desktop_watch import stop
from run_evals import BIN, hide_eval_windows

ASK = '''<title>Shop</title><script>
document.title = 'FedCM ' + ('IdentityCredential' in window);
if (navigator.login) navigator.login.setStatus('logged-in');
if ('IdentityCredential' in window) navigator.credentials.get({identity: {providers: [
  {configURL: location.origin + '/config.json', clientId: 'shop', nonce: '1', params: {nonce: '1'}}]}})
  .then(() => document.title = 'signed in', e => document.title = 'refused ' + e.name);
function id() {
  navigator.credentials.get({digital: {requests: [{protocol: 'openid4vp', data: {}}]}})
    .then(() => document.title += ', got an ID', e => document.title += ', ID ' + e.name);
}
</script><button id="id" style="width:300px;height:200px" onclick="id()">Use a digital ID</button>'''


class Provider(http.server.BaseHTTPRequestHandler):
    seen = []

    def log_message(self, *_):
        pass

    def do_GET(self):
        self.seen.append(self.path.split('?')[0])
        origin = f'http://localhost:{self.server.server_port}'
        body = {
            '/.well-known/web-identity': {'provider_urls': [origin + '/config.json']},
            '/config.json': {'accounts_endpoint': '/accounts', 'client_metadata_endpoint': '/client',
                             'id_assertion_endpoint': '/token', 'login_url': '/login'},
            '/accounts': {'accounts': [{'id': '1', 'name': 'Ada', 'given_name': 'Ada', 'email': 'ada@shop.test'}]},
            '/client': {'privacy_policy_url': origin + '/privacy', 'terms_of_service_url': origin + '/terms'},
        }.get(self.seen[-1])
        self.send_response(200)
        self.send_header('Content-Type', 'text/html' if body is None else 'application/json')
        self.send_header('Set-Login', 'logged-in')
        self.end_headers()
        self.wfile.write((ASK if body is None else json.dumps(body)).encode())


def check(folder, port):
    env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
    steps = ['wait', f'open:http://localhost:{port}/', 'wait', 'wait', 'clicksel:#id', 'wait', 'wait', 'js:document.title', 'wait', 'log']
    env.update(UNIBROW_DATA_DIR=str(folder), UNIBROW_APP_ID='agent-unibrow-eval', UNIBROW_START_URL='about:blank',
               UNIBROW_TEST_PANE=';'.join(steps))
    log = folder/'desktop.log'
    with log.open('w') as output:
        child = subprocess.Popen([BIN], env=env, stdout=output, stderr=output, start_new_session=True)
        try:
            for _ in range(200):
                time.sleep(.2)
                if child.poll() is not None or 'pane test: log' in log.read_text():
                    break
            code = child.poll()
        finally:
            if child.poll() is None:
                stop(child)
    said = [line for line in log.read_text().splitlines() if 'js => ' in line]
    assert code is None, f'The app died ({code}) after {Provider.seen}'
    assert said, log.read_text()[-1500:]
    print('Still running.', said[-1], sorted(set(Provider.seen)))


if __name__ == '__main__':
    hide_eval_windows()
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider) as server, tempfile.TemporaryDirectory() as tmp:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            check(Path(tmp), server.server_port)
        finally:
            server.shutdown()
