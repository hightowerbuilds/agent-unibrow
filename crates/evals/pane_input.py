"""Drive CEF across all pane sizes and verify the target using site events."""
import http.server
from pathlib import Path
import tempfile
import threading

from desktop_restart import run
from run_evals import hide_eval_windows


class Page(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        if self.path.startswith('/event/'):
            self.server.events.append(self.path)
        page = b"""<title>Pane</title>
            <style>body { height: 500vh } input { position: fixed; inset: 0; width: 100%; height: 100% }</style>
            <input>
            <script>
            const record = event => fetch('/event/' + event + location.pathname);
            record('load');
            document.onclick = () => record('click');
            document.onwheel = () => record('wheel');
            document.onscroll = () => record('scroll');
            document.oninput = () => record('input');
            </script>"""
        self.send_response(200)
        self.send_header('Content-Length', str(len(page)))
        self.end_headers()
        self.wfile.write(page)


def exercise(root, server):
    base = f'http://localhost:{server.server_port}'
    steps = ['pinagent']
    layouts_by_size = {1: ('Columns', 'Rows')}
    for tab in range(2, 5):
        layouts_by_size[tab] = ('Grid', 'Columns', 'Left', 'Right', 'Top', 'Rows')
    for tab, layouts in layouts_by_size.items():
        steps.extend(['newtab', f'open:{base}/{tab}', 'tab:0', f'tabright:{tab}', 'membership'])
        for layout in layouts:
            steps.extend([f'layout:{layout}', f'paneclick:{tab}', 'type:x', 'tab:0'])
    log = run(root, base+'/0', '', ';'.join(steps), 5 + 1.5 * len(steps))
    for tab, layouts in layouts_by_size.items():
        count = len(layouts)
        assert log.count(f'pane input: active={tab} agent=Some(0)') == count, log[-1600:]
        for event in ('click', 'wheel', 'input'):
            assert server.events.count(f'/event/{event}/{tab}') == count, server.events
        assert server.events.count(f'/event/scroll/{tab}') >= count, server.events
        assert server.events.count(f'/event/load/{tab}') == 1, server.events
    assert [e for e in server.events if e.endswith('/0')] == ['/event/load/0'], server.events
    print('PASS focus, click, wheel, typing, stable agent target and page identity in all 20 layouts')


if __name__ == '__main__':
    hide_eval_windows()
    with tempfile.TemporaryDirectory(prefix='ub-panes-') as home, http.server.ThreadingHTTPServer(('127.0.0.1', 0), Page) as srv:
        srv.events = []
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        exercise(Path(home), srv)
