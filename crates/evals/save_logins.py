"""Offering to save logins, in real windows. Uses disposable profiles and
loopback pages; passwords go to the test keyring service. No agent."""
from concurrent.futures import ThreadPoolExecutor
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlsplit

from run_evals import BIN
from desktop_watch import stop

SECRET = 'open-sesame'
FORM = '''<title>Sign in</title><p>{note}</p><header><form><input name="q" value="boots"><button>Search</button></form></header>
<form id="f" method="post" action="/login"><input id="user" name="username"><input id="pw" name="password" type="password">
<a id="forgot" href="/welcome">Forgot password?</a><button id="go">Sign in</button></form>'''
PAGES = {
    '/login': FORM.format(note=''),
    '/welcome': '<title>Welcome</title><p>Hello</p><input name="passcode">',
    # Two pages, like many large sites.
    '/step1': '<title>Who</title><form action="/step2"><input id="user" type="email" name="email"><button id="go">Next</button></form>',
    '/step2': '<title>Pass</title><form method="post" action="/login"><input id="pw" name="password" type="password"><button id="go">Sign in</button></form>',
    # Signs in without leaving the page: the form hides, then may return.
    '/app': '''<title>App</title><div id="box"><input id="user" name="email"><input id="pw" name="password" type="password">
<div id="go" role="button" style="width:80px;height:30px">Sign in</div></div><script>
document.querySelector('#go').onclick = () => { const b = document.querySelector('#box'), ok = document.querySelector('#pw').value === 'open-sesame';
b.style.display = 'none'; if (!ok) setTimeout(() => b.style.display = '', 700); };</script>''',
    '/signup': '''<title>Join</title><form method="post" action="/login"><input name="full_name" value="Ada L"><input id="user" name="email">
<input id="pw" name="password" type="password"><input id="pw2" name="again" type="password"><button id="go">Join</button></form>''',
}


class Site(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def page(self, body, status=200):
        self.send_response(status)
        self.send_header('Content-Type', 'text/html')
        self.send_header('Cache-Control', 'no-store')
        self.end_headers()
        self.wfile.write(body.encode())

    def do_GET(self):
        self.page(PAGES.get(urlsplit(self.path).path, ''))

    def do_POST(self):
        sent = parse_qs(self.rfile.read(int(self.headers['Content-Length'])).decode())
        if sent.get('password') != [SECRET]:
            return self.page(FORM.format(note='Wrong password'))
        self.send_response(303)
        self.send_header('Location', '/welcome')
        self.end_headers()


def put(field, text):
    return f"js:document.querySelector('{field}').value='{text}'"


def sign_in(user, password, press='signinsel:#go'):
    return ['wait', put('#user', user), put('#pw', password), press]


SEE = ['wait', 'wait', 'wait', 'loginoffer']
SAVE = 'Some(Save {{ site: "{}", username: "{}" }})'.format
UPDATE = 'Some(Update {{ site: "{}", username: "{}" }})'.format
# name: (start page, saved login, steps, offers expected)
CASES = {
    'save': ('/login', None, [*sign_in('save-ada', SECRET), *SEE, 'offersave', 'wait', 'loginoffer',
                              # Signing in again with the login just saved.
                              'open:{}/login', *sign_in('save-ada', SECRET), *SEE],
             [SAVE('localhost', 'save-ada'), 'None', 'None']),
    'enter': ('/login', None, ['wait', put('#user', 'enter-ada'), put('#pw', SECRET),
                               "js:document.querySelector('#pw').focus()", 'userenter', *SEE], [SAVE('localhost', 'enter-ada')]),
    'wrong': ('/login', None, [*sign_in('ada', 'nope'), *SEE], ['None']),
    'agent': ('/login', None, [*sign_in('ada', SECRET, 'clicksel:#go'), *SEE], ['None']),
    'link': ('/login', None, [*sign_in('ada', SECRET, 'signinsel:#forgot'), *SEE], ['None']),
    'two pages': ('/step1', None, ['wait', put('#user', 'ada@shop.test'), 'signinsel:#go', 'wait', put('#pw', SECRET),
                                   'signinsel:#go', *SEE], [SAVE('localhost', 'ada@shop.test')]),
    'same page': ('/app', None, [*sign_in('ada', SECRET), *SEE], [SAVE('localhost', 'ada')]),
    'same page, wrong': ('/app', None, [*sign_in('ada', 'nope'), *SEE], ['None']),
    'sign up': ('/signup', None, ['wait', put('#pw2', SECRET), *sign_in('ada@shop.test', SECRET), *SEE],
                [SAVE('localhost', 'ada@shop.test')]),
    'changed': ('/login', 'localhost|changed-ada|old-one', [*sign_in('changed-ada', SECRET), *SEE, 'offersave', 'wait',
                                                     'open:{}/login', *sign_in('changed-ada', SECRET), *SEE],
                [UPDATE('localhost', 'changed-ada'), 'None']),
    'never': ('/login', None, [*sign_in('ada', SECRET), *SEE, 'offernever', 'open:{}/login', *sign_in('ada', SECRET), *SEE],
              [SAVE('localhost', 'ada'), 'None']),
}


def run(name, base):
    page, saved, steps, expected = CASES[name]
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
        env.update(UNIBROW_DATA_DIR=tmp, UNIBROW_APP_ID='agent-unibrow-eval', UNIBROW_START_URL=base + page,
                   UNIBROW_TEST_PANE=';'.join(['wait', *steps, 'log']).replace('{}', base))
        if saved:
            env['UNIBROW_TEST_LOGIN'] = saved
        log = folder/'desktop.log'
        with log.open('w') as output:
            child = subprocess.Popen([BIN], env=env, stdout=output, stderr=output, start_new_session=True)
            try:
                for _ in range(300):
                    time.sleep(.2)
                    if child.poll() is not None or 'pane test: log\n' in log.read_text():
                        break
            finally:
                if child.poll() is None:
                    stop(child)
        text = log.read_text()
        offers = [line.split(': offer ', 1)[1] for line in text.splitlines() if 'pane test: offer ' in line]
        problems = [] if offers == expected else [f'offers {offers}, expected {expected}', text[-1200:]]
        # The test's own steps are logged; nothing else may hold a password.
        if any(SECRET in line for line in text.splitlines() if not line.startswith('pane test: js')):
            problems.append('the password is in the log')
        for file in folder.rglob('*.json*'):
            if SECRET in file.read_text(errors='replace'):
                problems.append(f'the password is in {file.relative_to(folder)}')
        kept = folder/'login-offers.json'
        if name == 'never' and not (kept.exists() and json.loads(kept.read_text())['never'] == ['localhost']):
            problems.append('the site was not remembered')
        return name, problems


if __name__ == '__main__':
    names = sys.argv[1:] or list(CASES)
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0), Site) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        base = f'http://localhost:{server.server_port}'
        with ThreadPoolExecutor(5) as pool:
            results = list(pool.map(lambda name: run(name, base), names))
        server.shutdown()
    # The logins these cases saved, out of the keyring again.
    if shutil.which('secret-tool'):
        for user in ('save-ada', 'changed-ada'):
            subprocess.run(['secret-tool', 'clear', 'service', 'agent-unibrow-logins-test', 'username', f'localhost\x1f{user}'])
    for name, problems in results:
        print('FAIL' if problems else 'PASS', name, *problems, sep='\n  ' if problems else ' ')
    raise SystemExit(any(problems for _, problems in results))
