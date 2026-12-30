"""Check decoded audio in two joined videos, after switching the active pane."""
import argparse
import http.server
from pathlib import Path
import subprocess
import tempfile
import threading

from desktop_restart import run
from run_evals import BIN, hide_eval_windows


class Player(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path.startswith('/click/'):
            self.server.clicks.append(self.path.removeprefix('/click/'))
            self.send_response(204)
            self.end_headers()
            return
        if self.path.startswith('/signal/'):
            if len(self.server.clicks) >= 3:
                self.server.signals.add(self.path.removeprefix('/signal/'))
            self.send_response(204)
            self.end_headers()
            return
        if self.path in ('/webm', '/mp4'):
            kind = 'text/html'
            data = b"""<title>Joined audio test</title><video loop></video>
            <script>
            const video = document.querySelector('video');
            video.src = '/clip.' + location.pathname.slice(1);
            document.addEventListener('click', () => fetch('/click' + location.pathname));
            document.addEventListener('click', async () => {
                const ctx = new AudioContext();
                const analyser = ctx.createAnalyser();
                const silent = ctx.createGain();
                silent.gain.value = 0;
                ctx.createMediaElementSource(video).connect(analyser).connect(silent).connect(ctx.destination);
                await ctx.resume();
                await video.play();
                const samples = new Float32Array(analyser.fftSize);
                setInterval(() => {
                    if (video.paused || document.hidden) return;
                    analyser.getFloatTimeDomainData(samples);
                    if (samples.some(s => Math.abs(s) > 0.02)) {
                        fetch('/signal' + location.pathname);
                    }
                }, 150);
            }, {once: true});
            </script>"""
        elif self.path in ('/clip.webm', '/clip.mp4'):
            kind = 'video/' + self.path.split('.')[-1]
            data = (self.server.media / self.path[1:]).read_bytes()
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header('Content-Type', kind)
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def exercise(root, server, binary):
    server.clicks = []
    server.signals = set()
    server.media = root
    # VP9 stays playable without AAC, reproducing a moving but silent picture.
    for extension, audio in [('webm', 'libopus'), ('mp4', 'aac')]:
        subprocess.run(['ffmpeg', '-loglevel', 'error', '-f', 'lavfi', '-i', 'testsrc2=size=160x90:rate=8',
                        '-f', 'lavfi', '-i', 'sine=frequency=340:sample_rate=48000', '-t', '8',
                        '-c:v', 'libvpx-vp9', '-threads', '2', '-c:a', audio, root/f'clip.{extension}'], check=True)
    base = f'http://127.0.0.1:{server.server_port}'
    steps = f'newtab;open:{base}/mp4;splitbutton;paneclick:0;paneclick:1;paneclick:0'
    log = run(root, base+'/webm', '', steps, 15, binary=binary)
    assert server.clicks == ['mp4', 'webm', 'mp4'] or server.clicks == ['webm', 'mp4', 'webm'], log[-600:]
    missing = {'mp4', 'webm'} - server.signals
    assert not missing, f'Missing decoded audio after switching panes: {missing}'
    print('PASS joined Opus and AAC videos both decoded audio after switching panes')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', nargs='?', type=Path, default=BIN)
    args = parser.parse_args()
    hide_eval_windows()
    with tempfile.TemporaryDirectory(prefix='ub-audio-') as home, http.server.ThreadingHTTPServer(('127.0.0.1', 0), Player) as srv:
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        exercise(Path(home), srv, args.binary.resolve())
