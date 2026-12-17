"""Run three matching cold-profile trials using only local content."""
import argparse
import functools
import http.server
import json
from pathlib import Path
import statistics
import re
import subprocess
import tempfile
import threading
import time

import desktop_watch as bench


class Fixture(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path.startswith('/report?'):
            self.server.events.append((time.monotonic(), self.path[8:]))
            self.send_response(204)
            self.end_headers()
            return
        super().do_GET()


PAGE = """<!doctype html><meta charset=utf-8><title>Desktop test</title>
<input autofocus><span id=value>Stateful page</span>
<script>
const field=document.querySelector('input'), tab=location.search.slice(1);
const report=s=>fetch('/report?'+s);
requestAnimationFrame(()=>requestAnimationFrame(()=>report('ready'+tab)));
let hiddenFrames=0;
function measure(){ if(document.hidden) hiddenFrames++; requestAnimationFrame(measure) }
if(tab==='0'){
 requestAnimationFrame(measure);
 document.onvisibilitychange=()=>{ if(!document.hidden) report('resumed,'+hiddenFrames) };
}
field.oninput=()=>{
 const then=performance.now();
 requestAnimationFrame(()=>requestAnimationFrame(()=>report('input'+tab+','+(performance.now()-then))));
};
if(tab==='9'){
 const v=document.createElement('video');
 v.autoplay=v.muted=v.loop=true;
 v.src='movie.webm'; document.body.append(v);
 setInterval(()=>{const q=v.getVideoPlaybackQuality();
 report('video,'+q.totalVideoFrames+','+q.droppedVideoFrames)},1000)
}
</script>"""


def trial(root, srv):
    url = f'http://localhost:{srv.server_port}/index.html?'
    srv.events = []
    steps = ['js:document.querySelector("input").focus()', 'type:remember']
    for n in range(1, 10):
        steps += ['newtab', f'open:{url}{n}']
    steps += ['ctrltab:8', 'log', 'wait', 'wait', 'wait', 'tab:0',
              'js:document.querySelector("input").value', 'log']
    with (root/'app.log').open('w') as log:
        t = time.monotonic()
        app = bench.launch(root, url+'0', log, ';'.join(steps))
        try:
            samples = []
            while time.monotonic()-t < 80:
                assert app.poll() is None, (root/'app.log').read_text()[-500:]
                text = (root/'app.log').read_text()
                if 'pane test: js => remember' in text:
                    break
                samples.append((time.monotonic()-t, *bench.usage(app.pid)))
                time.sleep(.25)
            assert 'pane test: js => remember' in text, text[-500:]
            assert re.search(r'painted_since_load=true split=\[\d+, \d+\]',text) and text.count('visibility=Hidden')>=8, text[-1500:]
            events = {s:when for when,s in srv.events}
            assert all('ready'+str(i) in events for i in range(10))
            frames = [list(map(int,s.split(',')[1:])) for _,s in srv.events if s.startswith('video,')]
            assert frames and frames[-1][0]>30, frames
            latency = [float(s.split(',')[1]) for _,s in srv.events if s.startswith('input0,')]
            hidden = [int(s.split(',')[1]) for _,s in srv.events if s.startswith('resumed,')]
            assert len(latency)>=1 and hidden and hidden[-1]<=2, (latency,hidden)
            return dict(input_to_frame_ms=round(statistics.median(latency),1), hidden_frames=hidden[-1],
                        startup_ms=round(1000*(events['ready0']-t)), peak_rss_mib=max(s[2] for s in samples),
                        cpu_percent=round(100*samples[-1][1]/samples[-1][0],1),
                        frames=frames[-1][0], dropped=frames[-1][1], state_preserved=True)
        finally:
            bench.stop(app)



COSTS = ('startup_ms', 'input_to_frame_ms', 'peak_rss_mib', 'cpu_percent',
         'hidden_frames', 'dropped')


def medians(rows):
    return {k: statistics.median(row[k] for row in rows) for k in COSTS}


def regressions(rows, reference):
    if len(rows) != 3 or len(reference) != 3:
        raise ValueError('Use three runs for each comparison')
    before, after = medians(reference), medians(rows)
    return [k for k in COSTS if after[k] > before[k] * 1.10]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, default=bench.BIN)
    parser.add_argument('--runs', type=int, default=3)
    parser.add_argument('--output', type=Path, help='Save raw trials to a new JSON file')
    parser.add_argument('--baseline', type=Path, help='Compare to three runs on the same hardware')
    args = parser.parse_args()
    if args.runs < 1 or (args.baseline and args.runs != 3):
        parser.error('Supply a positive number of runs, exactly three with --baseline')
    if args.output and args.output.exists():
        parser.error('Choose a new path for --output')
    reference = json.loads(args.baseline.read_text()) if args.baseline else None
    bench.BIN = args.binary.resolve()
    bench.hide_eval_windows()
    rows = []
    with tempfile.TemporaryDirectory() as temp:
        path = Path(temp)
        (path/'index.html').write_text(PAGE)
        subprocess.run(['ffmpeg', '-loglevel', 'error', '-f', 'lavfi', '-i',
                        'testsrc2=size=640x360:rate=30', '-t', '5', '-c:v', 'libvpx',
                        '-threads', '2', path/'movie.webm'], check=True)
        handler = functools.partial(Fixture, directory=temp)
        with http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler) as server:
            threading.Thread(target=server.serve_forever, daemon=True).start()
            for _ in range(args.runs):
                with tempfile.TemporaryDirectory() as run:
                    rows.append(trial(Path(run), server))
                    print(json.dumps(rows[-1]), flush=True)
    print('median', json.dumps(medians(rows)))
    if args.output:
        with args.output.open('x') as output:
            json.dump(rows, output, indent=2)
            output.write('\n')
    if reference is not None:
        over = regressions(rows, reference)
        if over:
            raise SystemExit('Investigate median cost increase over 10% in ' + ', '.join(over))


if __name__ == '__main__':
    main()
