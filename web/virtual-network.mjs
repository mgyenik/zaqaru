// HTTP and WebSocket peers for a virtual Edge. No host networking is used.
const encode = value => new TextEncoder().encode(value);
const decode = value => new TextDecoder().decode(value);
const limit = 64 * 1024 * 1024;
function join(a, b) {
  if (a.length + b.length > limit) throw new Error('virtual response exceeds 64 MiB');
  const result = new Uint8Array(a.length + b.length); result.set(a); result.set(b, a.length); return result;
}
function headers(bytes) {
  const end = bytes.findIndex((b, i) => b === 13 && bytes[i+1] === 10 && bytes[i+2] === 13 && bytes[i+3] === 10);
  if (end < 0) return null;
  const lines = decode(bytes.subarray(0, end)).split('\r\n');
  const match = /^HTTP\/1\.[01] (\d{3})(?: (.*))?$/.exec(lines.shift());
  if (!match) throw new Error('invalid virtual HTTP response');
  return {status: Number(match[1]), statusText: match[2] ?? '', headers: lines.map(line => {
    const at = line.indexOf(':'); if (at < 1) throw new Error('invalid HTTP header');
    return [line.slice(0, at).toLowerCase(), line.slice(at+1).trim()];
  }), end: end + 4};
}
function unchunk(bytes) {
  const parts = []; let at = 0, total = 0;
  for (;;) {
    const end = bytes.indexOf(10, at); if (end < 0) return null;
    const sizeText = decode(bytes.subarray(at,end)).trim().split(';')[0];
    if (!/^[0-9a-f]+$/i.test(sizeText)) throw new Error('invalid HTTP chunk size');
    const size = parseInt(sizeText,16); at = end + 1;
    if (size > limit) throw new Error('HTTP chunk too large');
    if (!size) {
      const trailer = decode(bytes.subarray(at));
      if (!trailer.startsWith('\r\n') && !trailer.includes('\r\n\r\n')) return null;
      const result = new Uint8Array(total); let cursor=0;
      for (const part of parts) {result.set(part,cursor);cursor+=part.length;} return result;
    }
    if (bytes.length < at+size+2) return null;
    if (bytes[at+size]!==13 || bytes[at+size+1]!==10) throw new Error('invalid chunk terminator');
    parts.push(bytes.subarray(at,at+size)); total+=size; at+=size+2;
  }
}
export function httpRequest(edge, port, {method='GET', path='/', authority='localhost', headers: supplied=[], body=new Uint8Array(), token}, timeout=120000) {
  return new Promise((resolve,reject)=>{
    let bytes=new Uint8Array(), done=false, socket;
    const finish=(error,result)=>{if(done)return;done=true;clearTimeout(timer);socket?.close();error?reject(error):resolve(result);};
    const timer=setTimeout(()=>finish(new Error('virtual HTTP request timed out')),timeout);
    const receive=(closed=false)=>{
      try {
        const head=headers(bytes); if(!head) {if(closed)throw new Error('incomplete HTTP headers');return;}
        const get=name=>head.headers.find(([key])=>key===name)?.[1];
        let body=bytes.subarray(head.end);
        if(method==='HEAD'||head.status===204||head.status===304) body=new Uint8Array();
        else if(get('transfer-encoding')?.toLowerCase()==='chunked') {body=unchunk(body);if(!body){if(closed)throw new Error('incomplete chunked response');return;}}
        else if(get('content-length')!==undefined) {
          const length=Number(get('content-length'));if(!Number.isSafeInteger(length)||length<0||length>limit)throw new Error('invalid content length');
          if(body.length<length){if(closed)throw new Error('incomplete HTTP body');return;} body=body.slice(0,length);
        } else if(!closed)return;
        finish(null,{status:head.status,statusText:head.statusText,headers:head.headers.filter(([key])=>!['connection','transfer-encoding','content-length','set-cookie'].includes(key)),body:body.slice()});
      } catch(error){finish(error);}
    };
    try {
      if(/[\r\n]/.test(path+authority+method))throw new Error('invalid HTTP request line');
      socket=edge.open(port,{onData:data=>{try{bytes=join(bytes,data);receive();}catch(error){finish(error);}},onClose:()=>receive(true)});
      const filtered=supplied.filter(([key,value])=>!['host','connection','content-length','accept-encoding','authorization','cookie','origin','referer','transfer-encoding'].includes(key.toLowerCase())&&!/[\r\n]/.test(key+value));
      const lines=[`${method} ${path} HTTP/1.1`,`Host: ${authority}`,'Connection: close','Accept-Encoding: identity',`Content-Length: ${body.length}`,...filtered.map(([key,value])=>`${key}: ${value}`)];
      if(token)lines.push(`Authorization: token ${token}`);
      socket.send(join(encode(lines.join('\r\n')+'\r\n\r\n'),body));
    } catch(error){finish(error);}
  });
}
function frame(opcode, payload) {
  const extra=payload.length<126?0:payload.length<65536?2:8;
  const result=new Uint8Array(6+extra+payload.length), view=new DataView(result.buffer);
  result[0]=0x80|opcode; result[1]=0x80|(extra===0?payload.length:extra===2?126:127);
  if(extra===2)view.setUint16(2,payload.length); if(extra===8)view.setBigUint64(2,BigInt(payload.length));
  const mask=crypto.getRandomValues(new Uint8Array(4)); result.set(mask,2+extra);
  for(let i=0;i<payload.length;i++)result[6+extra+i]=payload[i]^mask[i%4]; return result;
}
export function websocket(edge, port, {path, authority='localhost', protocols=[], token, onOpen=()=>{}, onMessage=()=>{}, onClose=()=>{}, onError=()=>{}}) {
  let bytes=new Uint8Array(), opened=false, ended=false, fragments=new Uint8Array(), fragmentType=0, socket;
  const key=btoa(String.fromCharCode(...crypto.getRandomValues(new Uint8Array(16))));
  const expected=crypto.subtle.digest('SHA-1',encode(key+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11')).then(hash=>btoa(String.fromCharCode(...new Uint8Array(hash))));
  const finish=(code=1006,reason='',error)=>{if(ended)return;ended=true;clearTimeout(timer);socket?.close();if(error!==undefined)onError(String(error));onClose(code,reason);};
  const fail=error=>finish(1006,'',error);
  const timer=setTimeout(()=>fail('virtual WebSocket handshake timed out'),120000);
  let chain=Promise.resolve();
  const consume=async()=>{
    if(ended)return;
    if(!opened) {
      const head=headers(bytes);if(!head)return;
      const get=name=>head.headers.find(([key])=>key===name)?.[1];
      if(head.status!==101||get('sec-websocket-accept')!==await expected)throw new Error(`WebSocket upgrade rejected (${head.status})`);
      const selected=get('sec-websocket-protocol')??'';
      if(selected&&!protocols.includes(selected))throw new Error('unexpected WebSocket protocol');
      bytes=bytes.slice(head.end);opened=true;clearTimeout(timer);onOpen(selected);
    }
    while(bytes.length>=2&&!ended){
      const opcode=bytes[0]&15, final=Boolean(bytes[0]&128);let length=bytes[1]&127, offset=2;
      if((bytes[0]&112)||(bytes[1]&128))throw new Error('unsupported WebSocket frame flags');
      if(length===126){if(bytes.length<4)return;length=new DataView(bytes.buffer,bytes.byteOffset).getUint16(2);offset=4;}
      else if(length===127){if(bytes.length<10)return;length=Number(new DataView(bytes.buffer,bytes.byteOffset).getBigUint64(2));offset=10;}
      if(!Number.isSafeInteger(length)||length>limit)throw new Error('WebSocket frame too large');
      if(opcode>=8&&(!final||length>125))throw new Error('invalid WebSocket control frame');
      if(bytes.length<offset+length)return;
      const payload=bytes.slice(offset,offset+length);bytes=bytes.slice(offset+length);
      if(opcode===8){try{socket.send(frame(8,payload));}catch{}finish(payload.length>=2?new DataView(payload.buffer).getUint16(0):1000,decode(payload.subarray(2)));return;}
      if(opcode===9){socket.send(frame(10,payload));continue;}if(opcode===10)continue;
      if(opcode===1||opcode===2){if(fragmentType)throw new Error('overlapping WebSocket messages');fragmentType=opcode;}
      else if(opcode!==0||!fragmentType)throw new Error('invalid WebSocket opcode');
      fragments=join(fragments,payload);
      if(final){onMessage(fragmentType===1?decode(fragments):fragments.buffer);fragments=new Uint8Array();fragmentType=0;}
    }
  };
  try {
    if(/[\r\n]/.test(path+authority+protocols.join('')))throw new Error('invalid WebSocket handshake');
    socket=edge.open(port,{onData:data=>{try{bytes=join(bytes,data);chain=chain.then(consume).catch(fail);}catch(error){fail(error);}},onClose:()=>{chain.finally(()=>finish());}});
    socket.send(encode([`GET ${path} HTTP/1.1`,`Host: ${authority}`,`Origin: http://${authority}`,'Upgrade: websocket','Connection: Upgrade',`Sec-WebSocket-Key: ${key}`,'Sec-WebSocket-Version: 13',...(protocols.length?[`Sec-WebSocket-Protocol: ${protocols.join(', ')}`]:[]),...(token?[`Authorization: token ${token}`]:[]),'',''].join('\r\n')));
  }catch(error){queueMicrotask(()=>fail(error));}
  return {send(data){if(!opened||ended)throw new Error('WebSocket is not open');socket.send(frame(typeof data==='string'?1:2,typeof data==='string'?encode(data):new Uint8Array(data)));},close(code=1000,reason=''){if(ended)return;if(opened){const reasonBytes=encode(reason),payload=new Uint8Array(2+reasonBytes.length);new DataView(payload.buffer).setUint16(0,code);payload.set(reasonBytes,2);try{socket.send(frame(8,payload));}catch{}}finish(code,reason);}};
}
