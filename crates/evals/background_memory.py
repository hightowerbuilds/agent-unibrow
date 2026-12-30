"""A page that never stops moving must not fill memory, also while the window
isn't drawn (another workspace, screen off). Disposable profile, no network.
For the undrawn case, move the test window to another workspace while it runs."""
import os
from pathlib import Path
import subprocess
import tempfile
import time

from desktop_watch import stop
from run_evals import BIN

PAGE = '''<title>Moving</title><body style="margin:0"><div id=b style="width:100vw;height:100vh"></div><script>
let n=0;(function f(){b.style.background=`hsl(${n++%360} 60% 50%)`;requestAnimationFrame(f)})()</script>'''


def megabytes(pid):
    text = Path(f'/proc/{pid}/status').read_text()
    return sum(int(line.split()[1]) for line in text.splitlines() if line.startswith(('RssAnon', 'VmSwap'))) // 1024


def check(folder):
    (folder/'page.html').write_text(PAGE)
    env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
    env.update(UNIBROW_DATA_DIR=str(folder), UNIBROW_APP_ID='agent-unibrow-eval', UNIBROW_START_URL=(folder/'page.html').as_uri())
    with (folder/'desktop.log').open('w') as output:
        child = subprocess.Popen([BIN], env=env, stdout=output, stderr=output, start_new_session=True)
        try:
            time.sleep(8)
            first = megabytes(child.pid)
            most = first
            for _ in range(12):
                time.sleep(1)
                assert child.poll() is None, (folder/'desktop.log').read_text()[-1500:]
                most = max(most, megabytes(child.pid))
                assert most < first + 200, f'Memory grew from {first} MB to {most} MB'
        finally:
            if child.poll() is None:
                stop(child)
    print(f'Memory stayed level: {first} MB, at most {most} MB.')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(tmp))
