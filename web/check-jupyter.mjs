// Real guest execution over the same virtual network used by the browser.
import {readFileSync} from 'node:fs';
import {resolve} from 'node:path';
import {pathToFileURL} from 'node:url';
import assert from 'node:assert/strict';
import {text as decodeText} from './zaqaru.js';
import {VirtualRuntime} from './virtual-runtime.mjs';

export const jupyterDemo = {
  origin: 'http://localhost:8000', prefix: '/web/virtual/jupyter/',
  port: 8888, token: 'zaqaru-demo',
};

export async function checkJupyter(runtime, {warm = false} = {}) {
  const url = path => runtime.demo.origin + runtime.demo.prefix + path;
  const request = async (method, path, body) => {
    const response = await runtime.request({method, url: url(path),
      headers: [['Content-Type', 'application/json']],
      body: body ? new TextEncoder().encode(JSON.stringify(body)).buffer : undefined});
    const text = new TextDecoder().decode(response.body);
    if (response.status >= 400) throw Error(`${method} ${path}: ${response.status} ${text}`);
    return {response, text};
  };
  const api = await request('GET', 'api');
  assert.equal(api.response.status, 200);
  const notebook = await request('GET', 'api/contents/Welcome.ipynb');
  assert.equal(JSON.parse(notebook.text).type, 'notebook');
  if (warm) {
    // These frontend endpoints import substantial parts of the Python stack.
    await request('GET', 'api/kernelspecs');
    await request('GET', 'api/nbconvert');
  }
  const sessions = JSON.parse((await request('GET', 'api/sessions')).text);
  let session = sessions.find(item => item.path === 'Welcome.ipynb');
  if (!session) {
    console.log('check-jupyter: creating the Welcome notebook session');
    const created = await request('POST', 'api/sessions', {
      path: 'Welcome.ipynb', name: 'Welcome.ipynb', type: 'notebook', kernel: {name: 'python3'},
    });
    assert.equal(created.response.status, 201);
    session = JSON.parse(created.text);
  }
  const kernel = session.kernel;
  const client = crypto.randomUUID();
  console.log(`check-jupyter: kernel ${kernel.id}; connecting virtual WebSocket`);
  await new Promise((resolve, reject) => {
    const id = crypto.randomUUID(), infoId = crypto.randomUUID();
    let result = false, replied = false, idle = false, completed = false;
    const timer = setTimeout(() => finish(Error('cell execution timed out')), 120000);
    const finish = error => {
      if (completed) return;
      completed = true;
      clearTimeout(timer);
      socket.close();
      error ? reject(error) : resolve();
    };
    const send = (msgId, type, content) => socket.send(JSON.stringify({
      header: {msg_id: msgId, username: 'demo', session: client, date: new Date().toISOString(), msg_type: type, version: '5.3'},
      parent_header: {}, metadata: {}, content, channel: 'shell', buffers: [],
    }));
    const socket = runtime.socket(url(`api/kernels/${kernel.id}/channels?session_id=${client}`).replace(/^http/, 'ws'), [], {
      onError: error => finish(Error(error)),
      onOpen: () => send(infoId, 'kernel_info_request', {}),
      onMessage: raw => {
        try {
          if (typeof raw !== 'string') return;
          const message = JSON.parse(raw);
          if (message.parent_header?.msg_id === infoId && message.header.msg_type === 'kernel_info_reply') {
            send(id, 'execute_request', {code: '1 + 1', silent: false, store_history: !warm,
              user_expressions: {}, allow_stdin: false, stop_on_error: true});
            return;
          }
          if (message.parent_header?.msg_id !== id) return;
          if (message.header.msg_type === 'error') return finish(Error(JSON.stringify(message.content)));
          if (message.header.msg_type === 'execute_result') {
            assert.equal(message.content.data['text/plain'], '2'); result = true;
          }
          if (message.header.msg_type === 'execute_reply') {
            assert.equal(message.content.status, 'ok'); replied = true;
          }
          if (message.header.msg_type === 'status' && message.content.execution_state === 'idle') idle = true;
          if (result && replied && idle) finish();
        } catch (error) { finish(error); }
      },
    });
  });
  if (warm) {
    console.log('check-jupyter: notebook and Python kernel are ready for the snapshot');
    return;
  }
  const saved = await request('PUT', 'api/contents/validation.txt', {
    type: 'file', format: 'text', content: 'written inside Zaqaru',
  });
  assert.ok([200, 201].includes(saved.response.status));
  const loaded = await request('GET', 'api/contents/validation.txt');
  assert.equal(JSON.parse(loaded.text).content, 'written inside Zaqaru');
  await request('DELETE', `api/sessions/${session.id}`);
  console.log('check-jupyter: PASS — kernel_info, 1 + 1 = 2, execute_reply ok, idle, file save/read, session shutdown');
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const [modulePath, snapshotPath] = process.argv.slice(2);
  if (!snapshotPath) throw Error('Usage: node web/check-jupyter.mjs MODULE SNAPSHOT');
  const runtime = new VirtualRuntime();
  try {
    await runtime.load(readFileSync(modulePath), readFileSync(snapshotPath), jupyterDemo, console.error);
    await checkJupyter(runtime);
  } catch (error) {
    console.error(decodeText(runtime.container?.mounts.readback(['iso', 'console', 'stderr']) ?? new Uint8Array()));
    throw error;
  } finally { runtime.stop(); }
}
