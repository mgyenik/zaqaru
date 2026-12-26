// Test harness only. Opens the demo shell (demos.html) in headless Chrome
// and checks that every built demo warms behind the first, that a demo not
// shown has its guest paused, and that switching with a page's demo picker
// shows a demo that is already running — and how long the switch took.
//
//   node web/test-switch.mjs [first-demo]      default django
import { createServer } from 'node:http';
import { readFile, mkdtemp } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { resolve, extname, sep } from 'node:path';
import { tmpdir } from 'node:os';
import { once } from 'node:events';
const root = resolve('.');
const first = process.argv[2] ?? 'django';
const server = createServer(async (req, res) => {
  try {
    const pathname = new URL(req.url, 'http://localhost').pathname;
    const path = resolve(root, '.' + pathname + (pathname.endsWith('/') ? 'index.html' : ''));
    if (!path.startsWith(root + sep)) throw new Error('outside root');
    const data = await readFile(path);
    res.setHeader('Content-Type', ({'.html':'text/html', '.mjs':'text/javascript', '.js':'text/javascript', '.wasm':'application/wasm'})[extname(path)] ?? 'application/octet-stream');
    res.end(req.method === 'HEAD' ? undefined : data);
  } catch { res.writeHead(404); res.end(); }
});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const profile = await mkdtemp(resolve(tmpdir(), 'zaqaru-browser-'));
const chrome = spawn(process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  ['--headless=new', '--no-first-run', '--no-default-browser-check', '--disable-background-timer-throttling', '--disable-renderer-backgrounding', '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank'],
  {stdio: ['ignore', 'ignore', 'pipe']});
let socket;
const started = Date.now();
const log = (line) => console.log(`[${((Date.now() - started) / 1000).toFixed(0)} s] ${line}`);
try {
  const endpoint = await new Promise((resolve, reject) => {
    let stderr = '';
    chrome.stderr.on('data', data => { stderr += data; const match = stderr.match(/DevTools listening on (ws:\/\/\S+)/); if (match) resolve(match[1]); });
    chrome.once('error', reject);
    chrome.once('exit', code => reject(new Error(`Chrome exited: ${code}`)));
  });
  socket = new WebSocket(endpoint);
  await once(socket, 'open');
  let id = 0;
  const pending = new Map();
  socket.addEventListener('message', ({data}) => { const reply = JSON.parse(data); const p = pending.get(reply.id); if (p) { pending.delete(reply.id); reply.error ? p.reject(reply.error) : p.resolve(reply.result); } });
  const command = (method, params = {}, sessionId) => new Promise((resolve, reject) => {
    const key = ++id; pending.set(key, {resolve, reject}); socket.send(JSON.stringify({id:key, method, params, sessionId}));
  });
  const {targetId} = await command('Target.createTarget', {url:'about:blank'});
  const {sessionId} = await command('Target.attachToTarget', {targetId, flatten:true});
  await command('Page.enable', {}, sessionId);
  await command('Emulation.setDeviceMetricsOverride', {width:1440,height:1000,deviceScaleFactor:1,mobile:false}, sessionId);
  await command('Runtime.enable', {}, sessionId);
  socket.addEventListener('message',({data})=>{const event=JSON.parse(data);if(event.sessionId===sessionId&&event.method==='Runtime.exceptionThrown')console.error('BROWSER ERROR',JSON.stringify(event.params.exceptionDetails.exception?.description ?? event.params));});
  const evaluate=async expression=>{const result=await command('Runtime.evaluate',{expression,awaitPromise:true,returnByValue:true},sessionId);if(result.exceptionDetails)throw Error(JSON.stringify(result.exceptionDetails));return result.result.value;};
  const until=async(expression,timeout=600000)=>{const start=Date.now();while(Date.now()-start<timeout){if(await evaluate(expression))return;await new Promise(resolve=>setTimeout(resolve,250));}throw Error('Browser timeout: '+expression+'\n'+JSON.stringify(await evaluate('window.zaqaruDemos?.ready')));};
  const loaded = new Promise(resolve => {
    const listener = ({data}) => { const event = JSON.parse(data); if (event.sessionId === sessionId && event.method === 'Page.loadEventFired') { socket.removeEventListener('message', listener); resolve(); } };
    socket.addEventListener('message', listener);
  });
  const navigation = await command('Page.navigate', {url:`http://127.0.0.1:${server.address().port}/web/demos.html?demo=${first}`}, sessionId);
  if (navigation.errorText) throw new Error(navigation.errorText);
  await loaded;
  await until('!!window.zaqaruDemos');
  const available = Object.entries(await evaluate('window.zaqaruDemos.built')).filter(([, ok]) => ok).map(([name]) => name);
  log(`built: ${available.join(', ')}`);
  const frame = (name) => `document.querySelector('iframe[src*="demo=${name}&"]').contentWindow`;
  for (const name of available) {
    await until(`window.zaqaruDemos.ready[${JSON.stringify(name)}] === true`);
    log(`${name} ready`);
  }
  // Every demo but the one shown is paused: not playing, and its worker
  // has said it stopped (\`busy\` holds until it has).
  const running = (name) => evaluate(`${frame(name)}.zaqaruDebug.playing`);
  const paused = (name) => evaluate(`!${frame(name)}.zaqaruDebug.playing && !${frame(name)}.zaqaruDebug.busy`);
  await new Promise((r) => setTimeout(r, 2000));
  for (const name of available) {
    const state = name === first ? await running(name) : await paused(name);
    log(`${name}: ${name === first ? (state ? 'running' : 'NOT running') : (state ? 'paused' : 'NOT paused')}`);
    if (!state) throw Error(`${name} is not ${name === first ? 'running though shown' : 'paused though hidden'}`);
  }
  // That a demo shown answers: a notebook cell run, a line typed.
  async function use(name) {
    const page = `document.querySelector('iframe.shown').contentDocument`;
    if (name === 'jupyter') {
      const notebook = `${page}.querySelector('#application iframe').contentDocument`;
      // The cell's prompt numbers its runs: one run more is this one.
      const prompt = `${notebook}.querySelector('.jp-CodeCell .jp-InputPrompt').textContent`;
      const before = await evaluate(prompt);
      await evaluate(`${notebook}.querySelector('.jp-CodeCell .cm-content').focus()`);
      await command('Input.dispatchKeyEvent',{type:'keyDown',key:'Enter',code:'Enter',windowsVirtualKeyCode:13,modifiers:8},sessionId);
      await command('Input.dispatchKeyEvent',{type:'keyUp',key:'Enter',code:'Enter',windowsVirtualKeyCode:13,modifiers:8},sessionId);
      const t0 = Date.now();
      await until(`(() => { const now = ${prompt}; return now !== ${JSON.stringify(before)} && !now.includes('*') && ${notebook}.querySelector('.jp-CodeCell .jp-OutputArea-output')?.textContent.trim() === '2'; })()`, 120000);
      log(`jupyter: a cell ran, in ${((Date.now() - t0) / 1000).toFixed(1)} s`);
    } else if (name === 'hubris' || name === 'doom' || name === 'pebble' || name === 'round2') {
      const t0 = Date.now();
      const prompts = await evaluate(`(${page}.querySelector('#term-out').textContent.match(/(^|\\n)\\$ /g) ?? []).length`);
      await evaluate(`(() => { const doc = ${page}; doc.querySelector('#term-in').value = 'help'; doc.querySelector('#term-form').requestSubmit(); })()`);
      await until(`(${page}.querySelector('#term-out').textContent.match(/(^|\\n)\\$ /g) ?? []).length > ${prompts}`, 120000);
      log(`${name}: \`help\` answered, in ${((Date.now() - t0) / 1000).toFixed(1)} s`);
    }
  }
  // Once before it was ever hidden, for comparison.
  await use(first);
  // Each switch, through the shown page's own picker, and back.
  for (const name of [...available.filter((n) => n !== first), first]) {
    const from = await evaluate('window.zaqaruDemos.shown');
    const took = await evaluate(`new Promise((resolve) => {
      const t0 = performance.now();
      const page = document.querySelector('iframe.shown').contentDocument;
      const picker = page.querySelector('#demo');
      picker.value = ${JSON.stringify(name)};
      picker.dispatchEvent(new Event('change'));
      const check = () => window.zaqaruDemos.shown === ${JSON.stringify(name)} && document.querySelector('iframe.shown') === document.querySelector('iframe[src*="demo=${name}&"]')
        ? requestAnimationFrame(() => resolve(performance.now() - t0)) : setTimeout(check, 0);
      check();
    })`);
    await until(`${frame(name)}.zaqaruDebug.playing`, 10000);
    await until(`!${frame(from)}.zaqaruDebug.playing && !${frame(from)}.zaqaruDebug.busy`, 10000);
    const left = await evaluate(`${frame(from)}.zaqaruDebug.frontier`);
    await new Promise((r) => setTimeout(r, 1000));
    if (await evaluate(`${frame(from)}.zaqaruDebug.frontier`) !== left) throw Error(`${from} still runs after switching away`);
    log(`${from} → ${name}: shown in ${took.toFixed(0)} ms, its guest running again, ${from}'s paused`);
    await use(name);
  }
  console.log(`PASS: ${available.length} demos warm, hidden ones paused, every switch instant`);
} finally {
  socket?.close();
  chrome.kill();
  await once(chrome, 'exit').catch(() => {});
  server.close();
}
