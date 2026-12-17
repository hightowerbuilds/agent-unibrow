"""Launch a local invoice and synthetic approval for keyboard and print checks."""
import argparse
import functools
import http.server
import os
from pathlib import Path
import subprocess
import tempfile
import threading

from run_evals import BIN

INVOICE = """<!doctype html>
<meta charset="utf-8">
<title>Invoice UB-2041</title>
<style>
body {font: 18px system-ui; margin: 2rem; max-width: 48rem}
input {display:block; padding:9px; margin-bottom:1rem}
input[type=file] {height:74px; border:2px dashed green}
output {white-space: pre-wrap}
@media print { output {display:none} }
</style>
<label>Attach sample file<input type="file"></label>
<h1>Invoice UB-2041</h1>
<p>Sample quote $56.46</p>
<label>First field<input autofocus></label>
<label>Second field<input></label>
<output></output>
<script>
const out = document.querySelector('output');
document.onkeydown = e => out.textContent = e.key + ' / ' + e.code;
document.onchange = e => { if (e.target.files) out.textContent = e.target.files[0]?.name || ''; };
</script>"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=BIN)
    parser.add_argument('--popout', action='store_true')
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='unibrow-invoice-') as temp:
        root = Path(temp)
        site = root/'site'
        site.mkdir()
        (site/'index.html').write_text(INVOICE)
        sample = root/'sample.txt'
        sample.write_text('Unibrow desktop fixture')
        print('Sample file for drag and drop', sample, flush=True)
        handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=site)
        with http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            env = {k: v for k, v in os.environ.items() if not k.startswith('UNIBROW_')}
            steps = 'desktop;draft:Unsent quote;' + 'idle;' * 40 + 'sample-approval'
            url = f'http://localhost:{server.server_port}/'
            if args.popout:
                steps += ';popout'
                env['UNIBROW_TEST_PANE'] = f'newtab;open:{url}?second;splitbutton;log'
            env.update(UNIBROW_DATA_DIR=str(root/'profile'), UNIBROW_START_URL=url,
                       UNIBROW_TEST_SHELL=steps, UNIBROW_DEBUG_PANE='1')
            try:
                subprocess.run([args.binary.resolve()], env=env, check=True)
            finally:
                server.shutdown()
            for trace in (root/'profile/traces').glob('*.jsonl'):
                for line in trace.read_text().splitlines():
                    if '"approval_decision"' in line:
                        print(line)


if __name__ == '__main__':
    main()
