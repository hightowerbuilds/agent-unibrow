"""Exercise graceful exit, process loss, interrupted tasks and separate profiles."""
import http.server
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading
import time

from desktop_watch import Listing, stop
from run_evals import BIN, TEST_CLASS, hide_eval_windows


def run(root, url, shell, pane, duration, graceful=False, *, binary=BIN):
    log = root/'desktop.log'
    env = {k: v for k,v in os.environ.items() if not k.startswith('UNIBROW_')}
    env.update(UNIBROW_APP_ID=TEST_CLASS, UNIBROW_START_URL=url, UNIBROW_DATA_DIR=str(root),
               UNIBROW_TEST_PANE=pane, UNIBROW_TEST_SHELL='desktop;'+shell)
    with log.open('w') as output:
        child = subprocess.Popen([binary], env=env, stdout=output, stderr=output, start_new_session=True)
        try:
            if graceful:
                assert child.wait(timeout=duration) == 0, log.read_text()[-700:]
            else:
                time.sleep(duration)
                assert child.poll() is None, log.read_text()[-700:]
                child.kill()
                child.wait()
        finally:
            if child.poll() is None:
                stop(child)
    text = log.read_text()
    assert 'panicked' not in text and 'Agent turn submitted' not in text
    return text


def verify(root, clean):
    with sqlite3.connect(root/'chats.sqlite3') as db:
        session = json.loads(db.execute("SELECT value FROM meta WHERE key='desktop'").fetchone()[0])
        assert session['clean'] == clean and len(session['urls']) == 2, session
        assert session['active'] == 1 and session['split'] == [1, 0], session
        assert session["layouts"][0] == "Rows", session
        assert session["muted"] == [0], session
        assert db.execute('SELECT body FROM drafts').fetchall() == [('Unsent quote $56.46',)]
        assert not db.execute("SELECT 1 FROM items WHERE kind='user'").fetchone()
    events = [json.loads(line) for trace in (root/'traces').glob('*.jsonl')
              for line in trace.read_text().splitlines()]
    assert any(event['kind'] == 'approval_requested' for event in events)
    assert all('Agent turn submitted' not in event['summary'] and 'browser_click approved' not in event['summary']
               for event in events)


def exercise(root, origin):
    steps = ('recovery;draft:Unsent quote $56.46;' + 'idle;' * 27
             + 'sample-approval;check-draft:Unsent quote $56.46;quit')
    log = run(root, origin + 'one', steps, f'mute;newtab;open:{origin}two;splitbutton;layout:Rows;log', 22, True)
    assert 'draft matches=true pending=1' in log, log[-600:]
    verify(root, True)
    print('PASS clean quit with unsent draft and split')
    for clean in (True, False):
        steps = 'idle;idle;restore;check-draft:Unsent quote $56.46'
        if clean:
            steps += ';sample-approval;check-draft:Unsent quote $56.46'
        log = run(root, 'unibrow://home/', steps, 'wait;wait;log', 8)
        assert 'draft matches=true pending=0' in log, log[-600:]
        assert ('draft matches=true pending=1' in log) == clean, log[-600:]
        assert 'joined=2 arrangement=Rows' in log, log[-650:]
        assert 'split=[' in log and 'split=[]' not in log and origin+'two' in log, log[-650:]
        for name, muted in [('one', 'true'), ('two', 'false')]:
            assert any(origin+name in line and 'muted='+muted in line for line in log.splitlines()), log[-1500:]
        verify(root, False)
        print('PASS reopen after', 'quit' if clean else 'kill', 'and preserve draft without sending')
    with tempfile.TemporaryDirectory() as other:
        log = run(Path(other), 'unibrow://home/', 'restore', 'wait;log', 5)
        assert origin not in log
        with sqlite3.connect(Path(other)/'chats.sqlite3') as db:
            assert not db.execute('SELECT * FROM drafts').fetchall()
    print('PASS empty second profile')
    run(root, 'unibrow://home/', 'recovery;idle;quit', '', 12, True)
    with sqlite3.connect(root/'chats.sqlite3') as db:
        assert not db.execute('SELECT * FROM drafts').fetchall()
        assert not db.execute("SELECT value FROM meta WHERE key='desktop'").fetchone()
    print('PASS disable and erase saved state')


if __name__ == '__main__':
    hide_eval_windows()
    with tempfile.TemporaryDirectory(prefix='ub-recover-') as home, http.server.ThreadingHTTPServer(('127.0.0.1', 0), Listing) as srv:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        exercise(Path(home), f'http://localhost:{srv.server_port}/')
