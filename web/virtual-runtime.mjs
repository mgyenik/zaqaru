import {Container, Edge, KIND, MountTable, standardMounts, text} from './zaqaru.js';
import {decode, inflate, refill} from './snapshot.js';
import {httpRequest, websocket} from './virtual-network.mjs';

export class VirtualRuntime {
  async load(bytes, snapshot, demo, log=()=>{}) {
    this.demo=demo;this.log=log;this.edge=new Edge([demo.port]);
    const module=await WebAssembly.compile(bytes);
    if(snapshot) {
      const saved=decode(await inflate(new Uint8Array(snapshot)));
      this.container=await Container.continueFrom(module,saved,MountTable.load(saved.mounts,{edge:this.edge}));
      if(saved.refill)refill(this.container);
    }else this.container=await Container.instantiate(module,standardMounts({edge:this.edge,seed:null}));
    this.at=this.container.value('statistics').retired;this.stopped=false;
    // Runnable work yields through the task queue. Nested setTimeout(0)
    // calls are throttled by browsers, even though this is a dedicated Worker.
    this.turns=new MessageChannel();
    this.turns.port1.onmessage=()=>this.pump();
    this.pump();
  }
  pump() {
    if(this.stopped)return;
    try {
      const turn=this.container.step(this.at+500000);
      this.at=this.container.value('statistics').retired;
      if(turn.kind===KIND.FINISHED)throw new Error(`Container exited with status ${turn.status}: ${text(this.container.mounts.readback(['iso','log','error'])??new Uint8Array())}`);
      if(turn.kind===KIND.IDLE)this.timer=setTimeout(()=>this.pump(),5);
      else this.turns.port2.postMessage(null);
    }catch(error){this.stop();this.log({error:String(error)});}
  }
  stop(){
    this.stopped=true;clearTimeout(this.timer);
    this.turns?.port1.close();this.turns?.port2.close();
    for(const connection of this.edge?.connections??[]){
      if(!connection.closed){connection.closed=true;if(connection.onClose)queueMicrotask(connection.onClose);}
    }
  }
  route(url) {
    const parsed=new URL(url);
    if(parsed.origin!==this.demo.origin||!parsed.pathname.startsWith(this.demo.prefix))throw new Error('request is outside this virtual application');
    parsed.searchParams.delete('zaqaru-session');
    return {path:(this.demo.stripPrefix?'/'+parsed.pathname.slice(this.demo.prefix.length):parsed.pathname)+parsed.search,authority:parsed.host};
  }
  request(request) {
    if(this.stopped)throw new Error('container is stopped');
    return httpRequest(this.edge,this.demo.port,{...request,...this.route(request.url),token:this.demo.token,body:new Uint8Array(request.body??0)});
  }
  socket(url,protocols,callbacks) {
    const parsed=new URL(url);parsed.protocol=parsed.protocol==='wss:'?'https:':'http:';
    return websocket(this.edge,this.demo.port,{...this.route(parsed.href),protocols,token:this.demo.token,...callbacks});
  }
  inspect(){return {statistics:this.container.value('statistics'),processes:this.container.value('processes'),stderr:text(this.container.mounts.readback(['iso','console','stderr'])??new Uint8Array()).slice(-4000)};}
}
