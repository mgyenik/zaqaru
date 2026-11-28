// Only /web/virtual/ is intercepted. Its responses always come from a Wasm Worker.
const prefix = new URL('./virtual/', self.location).pathname;
const sessions = new Map();
const routing = () => caches.open('zaqaru-virtual-routing-v1');
const key = name => new URL('./__virtual-routing/' + name, self.location).href;
async function save(name, value) { await (await routing()).put(key(name), new Response(JSON.stringify(value))); }
async function read(name) { const value=await (await routing()).match(key(name));return value?value.json():null; }
function attach(session, port) {
  const pending=new Map();let next=0;
  port.onmessage=({data})=>{const held=pending.get(data.id);if(!held)return;pending.delete(data.id);clearTimeout(held.timer);data.error?held.reject(new Error(data.error)):held.resolve(data);};
  const call=request=>new Promise((resolve,reject)=>{const id=next++;const timer=setTimeout(()=>{pending.delete(id);reject(new Error('Virtual request timed out'));},125000);pending.set(id,{resolve,reject,timer});port.postMessage({id,...request},request.body?[request.body]:[]);});
  sessions.set(session,call);return call;
}
self.addEventListener('install',event=>event.waitUntil(self.skipWaiting()));
self.addEventListener('activate',event=>event.waitUntil(self.clients.claim()));
self.addEventListener('message',event=>{
  if(event.data?.type==='virtual-register')event.waitUntil((async()=>{
    const {session,demo}=event.data;
    if(!/^[a-z0-9-]+$/i.test(session)||!['django','jupyter'].includes(demo))return;
    await save('session/'+session,{owner:event.source.id,demo});
    attach(session,event.ports[0]);event.source.postMessage({type:'virtual-registered',session});
  })());
  if(event.data?.type==='virtual-unregister'){
    sessions.delete(event.data.session);
    event.waitUntil(routing().then(cache=>cache.delete(key('session/'+event.data.session))));
  }
});
async function connection(session, record) {
  if(sessions.has(session))return sessions.get(session);
  const owner=await self.clients.get(record.owner);
  if(!owner)throw new Error('The demo tab is closed; reload the demo selector');
  const channel=new MessageChannel();
  const call=attach(session,channel.port1);
  owner.postMessage({type:'virtual-restore',session},[channel.port2]);
  return call;
}
self.addEventListener('fetch',event=>{
  const url=new URL(event.request.url);
  if(url.origin!==self.location.origin||!url.pathname.startsWith(prefix))return;
  event.respondWith((async()=>{
    try {
      const explicit=event.request.mode==='navigate'?url.searchParams.get('zaqaru-session'):null;
      const session=explicit??await read('client/'+event.clientId);
      if(!session)throw new Error('No virtual session owns this request; open the demo selector');
      const record=await read('session/'+session);
      if(!record||!url.pathname.startsWith(prefix+record.demo+'/'))throw new Error('Virtual session does not own this application');
      if(event.resultingClientId)await save('client/'+event.resultingClientId,session);
      const call=await connection(session,record);
      const result=await call({url:url.href,method:event.request.method,headers:[...event.request.headers],body:await event.request.arrayBuffer()});
      const headers=new Headers(result.headers);let body=result.body;
      const encoding=headers.get('content-encoding');
      if(encoding){body=await new Response(new Blob([body]).stream().pipeThrough(new DecompressionStream(encoding))).arrayBuffer();headers.delete('content-encoding');}
      headers.delete('content-length');headers.set('Cache-Control','no-store');
      if(headers.get('content-type')?.includes('text/html')){
        const source=new TextDecoder().decode(body);
        const script='<script src="'+new URL('./virtual-socket.js',self.location).pathname+'"></script>';
        body=source.replace(/<head\b[^>]*>/i,head=>head+script);
        // All application network activity is restricted to this virtual namespace.
        headers.set('Content-Security-Policy',`default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; style-src 'self' 'unsafe-inline'; connect-src ${self.location.origin}${prefix+record.demo+'/'}; frame-src 'self' blob:; frame-ancestors 'self'`);
      }
      return new Response([204,205,304].includes(result.status)||event.request.method==='HEAD'?null:body,{status:result.status,statusText:result.statusText,headers});
    }catch(error){return new Response('Virtual application unavailable: '+String(error),{status:502,headers:{'Content-Type':'text/plain','Cache-Control':'no-store'}});}
  })());
});
