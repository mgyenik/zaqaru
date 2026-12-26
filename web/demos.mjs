// The application is a peer of the debugger's existing container, not a
// second runtime. All HTTP and WebSocket bytes go to that worker's Edge.
// The board demos have no application: their page opens on a terminal, a
// session with the bench's front door on `terminal`, and boot in moments,
// so they need no snapshot.
export const demos={
 django:{name:'Django',module:'./demo/hello-django.wasm',snapshot:'./demo/hello-django.snapshot',port:80,stripPrefix:true,path:''},
 jupyter:{name:'Jupyter Notebook',module:'./demo/jupyter/jupyter.wasm',snapshot:'./demo/jupyter/jupyter.snapshot',port:8888,token:'zaqaru-demo',path:'notebooks/Welcome.ipynb'},
 hubris:{name:'Hubris',module:'./demo/hubris/hubris.wasm',port:80,terminal:80},
 doom:{name:'Doom',module:'./demo/doom/doom.wasm',port:80,terminal:80},
 pebble:{name:'Pebble (emulator board)',module:'./demo/pebble/pebble.wasm',port:80,terminal:80,watch:true},
 round2:{name:'Pebble Round 2',module:'./demo/round2/round2.wasm',port:80,terminal:80,watch:true},
};
// `ready_` is called once the application has drawn what it is for.
export async function mountApplication(worker,name,ready_=()=>{}){
 const demo=demos[name],session=crypto.randomUUID();
 const panel=document.createElement('section');
 panel.id='application';panel.className='panel application';
 const heading=document.createElement('h2');heading.textContent=demo.name+' — browser-local application';
 const notice=document.createElement('p');notice.id='application-state';
 const loading=document.createElement('p');loading.id='application-loading';loading.textContent=`Starting ${demo.name}…`;
 panel.append(heading,notice,loading);document.getElementById('panels').prepend(panel);
 await navigator.serviceWorker.register('./virtual-sw.js',{scope:'./'});
 await navigator.serviceWorker.ready;
 if(!navigator.serviceWorker.controller)await new Promise(resolve=>navigator.serviceWorker.addEventListener('controllerchange',resolve,{once:true}));
 const httpPort=port=>worker.postMessage({type:'http-port',port},[port]);
 navigator.serviceWorker.addEventListener('message',event=>{
  if(event.data.type==='virtual-restore'&&event.data.session===session)httpPort(event.ports[0]);
 });
 const channel=new MessageChannel();httpPort(channel.port1);
 await new Promise(resolve=>{
  const registered=event=>{if(event.data.type==='virtual-registered'&&event.data.session===session){navigator.serviceWorker.removeEventListener('message',registered);resolve();}};
  navigator.serviceWorker.addEventListener('message',registered);
  navigator.serviceWorker.controller.postMessage({type:'virtual-register',session,demo:name},[channel.port2]);
 });
 const frame=document.createElement('iframe');frame.title=demo.name;
 frame.setAttribute('sandbox','allow-scripts allow-same-origin allow-forms allow-downloads');
 window.addEventListener('message',event=>{
  if(event.source!==frame.contentWindow||event.origin!==location.origin||event.data?.type!=='zaqaru-socket'||!event.ports[0])return;
  worker.postMessage({type:'socket',url:event.data.url,protocols:event.data.protocols,port:event.ports[0]},[event.ports[0]]);
 });
 frame.src=`./virtual/${name}/${demo.path}?zaqaru-session=${session}`;panel.append(frame);
 const started=performance.now();
 const progress=setInterval(()=>{
  const doc=frame.contentDocument,body=doc?.body?.innerText??'';
  const cells=doc?.querySelectorAll('.jp-CodeCell .cm-content').length??0;
  const ready=name==='jupyter'?cells>=3&&body.includes('Python 3 (ipykernel)')&&!/No Kernel|Kernel (Initializing|Starting|Connecting)/.test(body):body.includes('Hello, world!');
  if(ready){loading.remove();clearInterval(progress);ready_();return;}
  const phase=name==='jupyter'?(cells>=3?'Connecting the Python kernel':'Loading the notebook frontend'):'Waiting for the Django response';
  loading.textContent=`${phase}… ${Math.floor((performance.now()-started)/1000)} s elapsed. Initial startup can take several minutes with debugger recording enabled.`;
 },1000);
 window.addEventListener('pagehide',()=>clearInterval(progress));
 window.addEventListener('pagehide',()=>navigator.serviceWorker.controller?.postMessage({type:'virtual-unregister',session}));
}
