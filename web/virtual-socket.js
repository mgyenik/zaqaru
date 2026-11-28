// Installed before the notebook's scripts. Every socket goes to the owning Worker.
(() => {
 const CONNECTING=0,OPEN=1,CLOSING=2,CLOSED=3;
 class VirtualWebSocket extends EventTarget {
  static CONNECTING=CONNECTING;static OPEN=OPEN;static CLOSING=CLOSING;static CLOSED=CLOSED;
  CONNECTING=CONNECTING;OPEN=OPEN;CLOSING=CLOSING;CLOSED=CLOSED;
  readyState=CONNECTING;bufferedAmount=0;extensions='';protocol='';binaryType='blob';
  constructor(url,protocols=[]){
   super();const parsed=new URL(url,location.href);
   if(parsed.protocol==='http:')parsed.protocol='ws:';if(parsed.protocol==='https:')parsed.protocol='wss:';
   if(!['ws:','wss:'].includes(parsed.protocol)||parsed.hash)throw new DOMException('Invalid WebSocket URL','SyntaxError');
   this.url=parsed.href;
   protocols=typeof protocols==='string'?[protocols]:[...protocols];
   if(new Set(protocols).size!==protocols.length||protocols.some(p=>!p||!/^[!#$%&'*+\-.^_`|~0-9a-z]+$/i.test(p)))throw new DOMException('Invalid subprotocol','SyntaxError');
   const channel=new MessageChannel();this.port=channel.port1;this.sends=Promise.resolve();
   this.port.onmessage=({data})=>{
    if(data.type==='open'){this.readyState=OPEN;this.protocol=data.protocol;this.emit(new Event('open'));}
    else if(data.type==='message')this.emit(new MessageEvent('message',{data:typeof data.data==='string'?data.data:this.binaryType==='arraybuffer'?data.data:new Blob([data.data])}));
    else if(data.type==='error'){console.error('Virtual WebSocket:',data.error);this.emit(new Event('error'));}
    else if(data.type==='close'){this.readyState=CLOSED;this.emit(new CloseEvent('close',{code:data.code,reason:data.reason,wasClean:data.code===1000}));this.port.close();}
   };
   parent.postMessage({type:'zaqaru-socket',url:this.url,protocols},location.origin,[channel.port2]);
  }
  emit(event){this.dispatchEvent(event);const handler=this['on'+event.type];if(typeof handler==='function')handler.call(this,event);}
  send(data){
   if(this.readyState===CONNECTING)throw new DOMException('WebSocket is connecting','InvalidStateError');
   if(this.readyState!==OPEN)return;
   const bytes=typeof data==='string'?new TextEncoder().encode(data).length:data.size??data.byteLength;
   this.bufferedAmount+=bytes;
   this.sends=this.sends.then(async()=>{
    const value=typeof data==='string'?data:data instanceof Blob?await data.arrayBuffer():ArrayBuffer.isView(data)?data.buffer.slice(data.byteOffset,data.byteOffset+data.byteLength):data.slice(0);
    this.port.postMessage({type:'send',data:value},typeof value==='string'?[]:[value]);this.bufferedAmount-=bytes;
   });
  }
  close(code=1000,reason=''){
   if(code!==1000&&(code<3000||code>4999))throw new DOMException('Invalid close code','InvalidAccessError');
   if(new TextEncoder().encode(reason).length>123)throw new DOMException('Close reason too long','SyntaxError');
   if(this.readyState===CLOSED||this.readyState===CLOSING)return;
   this.readyState=CLOSING;this.sends.then(()=>this.port.postMessage({type:'close',code,reason}));
  }
 }
 window.WebSocket=VirtualWebSocket;
})();
