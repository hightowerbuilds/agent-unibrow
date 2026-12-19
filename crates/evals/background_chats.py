"""Switch away from a pending approval and back in a real isolated browser."""
from pathlib import Path
import http.server
import tempfile
import threading

from desktop_restart import run
from desktop_watch import Listing
from run_evals import hide_eval_windows


def exercise(root, origin):
    steps = ("wait;wait;sample-approval;parallel;wait;wait;wait;"
             f"parallel-page:{origin}two;wait;wait;wait;parallel-check;quit")
    result = run(root, origin + 'one', steps, '', 18, True)
    assert 'separate pages=true waiting=true switched=true approvals=1' in result, result[-800:]
    assert len(list((root / 'traces').glob('chat-*-*.jsonl'))) >= 2
    print('PASS separate browser panes and pending approval')


if __name__ == '__main__':
    hide_eval_windows()
    with tempfile.TemporaryDirectory(prefix='ub-parallel-') as root, http.server.ThreadingHTTPServer(('127.0.0.1', 0), Listing) as srv:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        exercise(Path(root), f'http://localhost:{srv.server_port}/')
