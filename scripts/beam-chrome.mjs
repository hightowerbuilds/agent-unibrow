// Chromium control for scripts/beam-benchmark. No debugging socket or shared profile.
import {spawn, execFileSync} from 'node:child_process';
import {mkdtempSync, readFileSync, writeFileSync, copyFileSync, rmSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {pathToFileURL} from 'node:url';
import {once} from 'node:events';
import {setTimeout as sleep} from 'node:timers/promises';

const seconds = Number(process.argv[2]);
if (!Number.isInteger(seconds) || seconds < 1 || seconds > 3600) throw Error('invalid duration');
const root = mkdtempSync(join(tmpdir(), 'unibrow-chromium-'));
const page = join(root, 'index.html');
const url = pathToFileURL(page).href;
const executable = process.env.CHROMIUM || 'chromium';

function prepare() {
  for (const name of ['trial.css', 'probe.js']) copyFileSync('beam/priv/' + name, join(root, name));
  execFileSync('ffmpeg', ['-nostdin', '-loglevel', 'error', '-f', 'lavfi', '-i',
    'testsrc2=size=640x360:rate=24', '-t', '5', '-an', '-c:v', 'libvpx', '-threads', '2',
    '-deadline', 'realtime', '-b:v', '900k', join(root, 'movie.webm')]);
  const panes = ['video', 'chart'].map(name => {
    const fixture = readFileSync('beam/priv/' + name + '.html', 'utf8') +
      '<script src="probe.js"></script>';
    return '<iframe srcdoc="' + fixture.replaceAll('&', '&amp;').replaceAll('"', '&quot;') + '"></iframe>';
  });
  writeFileSync(page, `<!doctype html><meta charset=utf-8><style>
    body{margin:0;display:flex;gap:2px;background:#101520}
    iframe{border:0;width:632px;height:706px}
    .small iframe{width:552px;height:626px}
    </style>${panes.join('')}`);
}

// One request at a time. Responses on pipe 4 are null-delimited JSON.
function connect(child) {
  let next = 0, pending, buffer = '';
  child.stdio[4].setEncoding('utf8').on('data', part => {
    buffer += part;
    let end;
    while ((end = buffer.indexOf('\0')) !== -1) {
      const msg = JSON.parse(buffer.slice(0, end));
      buffer = buffer.slice(end + 1);
      if (msg.id && msg.id === pending?.id) {
        if (msg.error) pending.reject(Error(msg.error.message));
        else pending.resolve(msg.result);
      }
    }
  });
  child.on('exit', () => pending?.reject(Error('Chromium closed')));
  child.on('error', err => pending?.reject(err));
  return async (method, params = {}, sessionId) => {
    const id = ++next;
    const request = Promise.withResolvers();
    pending = {...request, id};
    const timer = setTimeout(() => request.reject(Error('Timeout in ' + method)), 10000);
    try {
      child.stdio[3].write(JSON.stringify({id, method, params, sessionId}) + '\0');
      return await request.promise;
    } finally {
      clearTimeout(timer);
      pending = undefined;
    }
  };
}

async function measure(call) {
  console.log('Reference ' + (await call('Browser.getVersion')).product);
  let target;
  for (let k = 0; k < 100 && !target; k++) {
    await sleep(100);
    target = (await call('Target.getTargets')).targetInfos.find(t => t.url === url);
  }
  if (!target) throw Error('local page did not open');
  const {sessionId} = await call('Target.attachToTarget', {targetId: target.targetId, flatten: true});
  const send = (method, params) => call(method, params, sessionId);
  async function evaluate(expression) {
    const r = await send('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true});
    if (r.exceptionDetails) throw Error(r.exceptionDetails.exception?.description);
    return r.result.value;
  }
  await sleep(2000);
  const sample = () => evaluate(`({
    ...frames[0].videoMetrics(), chart_frames:frames[1].chartFrames,
    counts:[frames[0].inputCount(),frames[1].inputCount()],
    viewport:[frames[0].innerWidth,frames[0].innerHeight,devicePixelRatio*100],
    active:[...document.querySelectorAll('iframe')].indexOf(document.activeElement)
  })`);
  let last = await sample();
  console.log(JSON.stringify(last));
  const start = performance.now();
  for (let step = 0; step < seconds; step++) {
    const pane = step % 2;
    const key = 'ab山海'[step % 4];
    const x = 48 + pane * (last.viewport[0] + 2);
    for (const type of ['mousePressed', 'mouseReleased']) {
      await send('Input.dispatchMouseEvent', {type, x, y:18, button:'left', clickCount:1});
    }
    const then = performance.now();
    if (step % 4 < 2) {
      await send('Input.dispatchKeyEvent', {type:'keyDown', key, text:key});
      await send('Input.dispatchKeyEvent', {type:'keyUp', key});
    } else {
      await send('Input.imeSetComposition', {text:'x', selectionStart:1, selectionEnd:1});
      await send('Input.insertText', {text:key});
    }
    if (step % 30 === 3) await evaluate("document.body.classList.toggle('small')");
    // No GPUI hook here. Time two animation callbacks after input as a separate proxy.
    await evaluate('new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(()=>done(true))))');
    const proxy = Math.round((performance.now() - then) * 1000);
    await sleep(Math.max(0, start + (step + 1)*1000 - performance.now()));
    const current = await sample();
    current.double_raf_us = proxy;
    console.log(JSON.stringify(current));
    if (current.active !== pane || current.counts[0] !== Math.floor(step/2)+1 ||
        current.counts[1] !== Math.floor((step+1)/2)) throw Error('input mismatch');
    if (current.total - last.total <= current.dropped - last.dropped ||
        current.chart_frames <= last.chart_frames) throw Error('stalled fixture');
    last = current;
  }
  console.log('Chromium control completed');
}

let child;
try {
  prepare();
  child = spawn(executable, ['--remote-debugging-pipe', '--user-data-dir=' + join(root, 'profile'),
    '--no-first-run', '--no-default-browser-check', '--disable-background-networking',
    '--ozone-platform=wayland', '--app=' + url], {stdio:['ignore','ignore','inherit','pipe','pipe']});
  const call = connect(child);
  await measure(call);
  await call('Browser.close');
} finally {
  if (child?.pid && child.exitCode === null) {
    const timer = setTimeout(() => child.kill(), 3000);
    await once(child, 'exit');
    clearTimeout(timer);
  }
  rmSync(root, {recursive:true, force:true});
}
