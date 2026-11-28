// Test harness only. The page and Worker use browser APIs exclusively.
import { createServer } from 'node:http';
import { readFile, writeFile, mkdtemp, rm } from 'node:fs/promises';
import { spawn } from 'node:child_process';
import { resolve, extname, sep } from 'node:path';
import { tmpdir } from 'node:os';
import { once } from 'node:events';
const root = resolve('.');
const demo = process.argv[2] ?? 'django';
const backendRequests=[];
let offline=false;
const server = createServer(async (req, res) => {
  try {
    if(offline){
      // Chrome may check the service-worker script for updates after a
      // navigation. Deny that too: cell execution must survive its failure.
      // It is browser maintenance, not guest application traffic.
      if(!(req.url==='/web/virtual-sw.js'&&req.headers['service-worker']==='script'))backendRequests.push({url:req.url,headers:req.headers});
      res.writeHead(503);res.end('Static server disabled for offline execution test');return;
    }
    if(req.url.startsWith('/web/virtual/'))backendRequests.push(req.url);
    const pathname = new URL(req.url, 'http://localhost').pathname;
    const path = resolve(root, '.' + pathname + (pathname.endsWith('/') ? 'index.html' : ''));
    if (!path.startsWith(root + sep)) throw new Error('outside root');
    const data = await readFile(path);
    res.setHeader('Content-Type', ({'.html':'text/html', '.mjs':'text/javascript', '.js':'text/javascript', '.wasm':'application/wasm'})[extname(path)] ?? 'application/octet-stream');
    res.end(data);
  } catch { res.writeHead(404); res.end(); }
});
server.on('upgrade',(req,socket)=>{backendRequests.push(req.url);socket.destroy();});
server.listen(0, '127.0.0.1');
await once(server, 'listening');
const profile = await mkdtemp(resolve(tmpdir(), 'zaqaru-browser-'));
const chrome = spawn(process.env.CHROME ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  ['--headless=new', '--no-first-run', '--no-default-browser-check', '--disable-background-timer-throttling', '--disable-renderer-backgrounding', '--remote-debugging-port=0', `--user-data-dir=${profile}`, 'about:blank'],
  {stdio: ['ignore', 'ignore', 'pipe']});
let socket;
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
  socket.addEventListener('message',({data})=>{const event=JSON.parse(data);if(event.sessionId===sessionId&&event.method==='Runtime.consoleAPICalled'&&event.params.type==='error')console.error('BROWSER CONSOLE',event.params.args.map(arg=>arg.value??arg.description).join(' '));});
  socket.addEventListener('message',({data})=>{const event=JSON.parse(data);if(event.sessionId===sessionId&&event.method==='Runtime.exceptionThrown')console.error('BROWSER ERROR',JSON.stringify(event.params));});
  const evaluate=async expression=>{const result=await command('Runtime.evaluate',{expression,awaitPromise:true,returnByValue:true},sessionId);if(result.exceptionDetails)throw Error(JSON.stringify(result.exceptionDetails));return result.result.value;};
  const until=async(expression,timeout=180000)=>{const start=Date.now();while(Date.now()-start<timeout){if(await evaluate(expression))return;await new Promise(resolve=>setTimeout(resolve,500));}throw Error('Browser timeout: '+await evaluate('document.body.innerText + \"\\nFRAME: \" + document.querySelector(\"iframe\")?.contentDocument?.body?.innerText'));};
  // Attach before navigating, then wait for the new document. Evaluating in
  // the initial about:blank context races its destruction during navigation.
  const loaded = new Promise(resolve => {
    const listener = ({data}) => {
      const event = JSON.parse(data);
      if (event.sessionId === sessionId && event.method === 'Page.loadEventFired') {
        socket.removeEventListener('message', listener);
        resolve();
      }
    };
    socket.addEventListener('message', listener);
  });
  const navigation = await command('Page.navigate', {url:`http://127.0.0.1:${server.address().port}/web/?demo=${demo}`}, sessionId);
  if (navigation.errorText) throw new Error(navigation.errorText);
  await command('Page.bringToFront', {}, sessionId);
  await loaded;
  await until(`document.querySelector('iframe')?.contentDocument?.body?.textContent.includes(${JSON.stringify(demo==='django'?'Hello, world!':'Welcome')})`);
  await until(`!!document.querySelector('#panels > #application iframe') && !!window.zaqaruDebug`);
  if(demo==='jupyter'){
    await until(`!!document.querySelector('iframe').contentDocument.querySelector('.jp-CodeCell .cm-content')`);
    offline=true;
    // Depending on restored notebook metadata, Jupyter either starts Python
    // directly or presents a kernel selector.
    await until(`(() => { const doc=document.querySelector('iframe').contentDocument; return doc.querySelector('.jp-Dialog')?.textContent.includes('Select Kernel') || (doc.body.innerText.includes('Python 3 (ipykernel)') && !doc.body.innerText.includes('No Kernel')); })()`);
    await evaluate(`(() => {
      const doc=document.querySelector('iframe').contentDocument;
      const dialog=doc.querySelector('.jp-Dialog');
      if(dialog?.textContent.includes('Select Kernel')) {
        const select=dialog.querySelector('select');
        select.value=JSON.stringify({name:'python3'});
        select.dispatchEvent(new Event('change',{bubbles:true}));
        dialog.querySelector('.jp-mod-accept').click();
      }
    })()`);
    await until(`!document.querySelector('iframe').contentDocument.querySelector('.jp-Dialog')`);
    await until(`(() => { const body=document.querySelector('iframe').contentDocument.body.innerText; return body.includes('Python 3 (ipykernel)') && !/Kernel (Initializing|Starting|Connecting)/.test(body); })()`);
    await evaluate(`document.querySelector('iframe').contentDocument.querySelector('.jp-CodeCell .cm-content').focus()`);
    await command('Input.dispatchKeyEvent',{type:'keyDown',key:'Enter',code:'Enter',windowsVirtualKeyCode:13,modifiers:8},sessionId);
    await command('Input.dispatchKeyEvent',{type:'keyUp',key:'Enter',code:'Enter',windowsVirtualKeyCode:13,modifiers:8},sessionId);
    await until(`Array.from(document.querySelector('iframe').contentDocument.querySelectorAll('.jp-OutputArea-output')).some(element=>element.textContent.trim()==='2')`);
    for (const [index, output] of [[1, 'Hello from the container!'], [2, 'Saved inside the container']]) {
      await evaluate(`document.querySelector('iframe').contentDocument.querySelectorAll('.jp-CodeCell .cm-content')[${index}].focus()`);
      await command('Input.dispatchKeyEvent',{type:'keyDown',key:'Enter',code:'Enter',windowsVirtualKeyCode:13,modifiers:8},sessionId);
      await command('Input.dispatchKeyEvent',{type:'keyUp',key:'Enter',code:'Enter',windowsVirtualKeyCode:13,modifiers:8},sessionId);
      await until(`!!document.querySelector('iframe').contentDocument.querySelectorAll('.jp-CodeCell')[${index}].querySelector('.jp-OutputArea-output')`);
      const actual=await evaluate(`document.querySelector('iframe').contentDocument.querySelectorAll('.jp-CodeCell')[${index}].querySelector('.jp-OutputArea-output').textContent.trim()`);
      const expected=index===2?`'${output}'`:output;
      if(actual!==expected)throw Error(`Cell ${index} failed: ${actual}`);
    }
  }
  // A notebook write must be visible through the existing debugger worker.
  await evaluate(`document.querySelector('#play').click()`);
  await until(`!window.zaqaruDebug.busy`);
  const paused=await evaluate(`window.zaqaruDebug.frontier`);
  await new Promise(resolve=>setTimeout(resolve,300));
  if(await evaluate(`window.zaqaruDebug.frontier`)!==paused)throw Error('Pause did not stop the shared guest');
  if(demo==='jupyter'){
    const file=await evaluate(`(async()=>{const {processes}=await window.zaqaruDebug.read('processes');for(const process of processes){try{const file=await window.zaqaruDebug.read('processes/'+process.pid+'/files/notebooks/hello.txt');if(file.text==='Saved inside the container')return file;}catch{}}return null;})()`);
    if(file?.text!=='Saved inside the container')throw Error('Notebook file missing from debugger: '+JSON.stringify(file));
  }
  await evaluate(`document.querySelector('#play').click()`);
  await until(`window.zaqaruDebug.frontier > ${paused}`);
  console.log('PASS: application pane shares debugger state; pause/resume works');
  const screenshot=await command('Page.captureScreenshot',{format:'png'},sessionId);
  await writeFile(`benchmark-results/${demo}-demo.png`,Buffer.from(screenshot.data,'base64'));
  if(demo==='jupyter'){
    offline=false;
    await evaluate(`document.querySelector('#demo').value='django';document.querySelector('#demo').dispatchEvent(new Event('change'))`);
    await until(`document.querySelector('iframe')?.contentDocument?.body?.textContent.includes('Hello, world!')`);
  }
  await evaluate(`window.__beforeReset=true;document.querySelector('#reset').click()`);
  await until(`!window.__beforeReset && document.querySelector('iframe')?.contentDocument?.body?.textContent.includes('Hello, world!')`);
  if(backendRequests.length)throw Error('Virtual traffic reached HTTP server: '+JSON.stringify(backendRequests));
  console.log(`PASS: ${demo} rendered${demo==='jupyter'?' and executed arithmetic, stdout and file I/O with the static server disabled':''}; switch/reset worked; no virtual application requests reached the HTTP server`);
} finally {
  socket?.close();
  chrome.kill();
  await once(chrome, 'exit').catch(() => {});
  server.close();
  await rm(profile, {recursive:true, force:true});
}
