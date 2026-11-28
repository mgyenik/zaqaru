import test from 'node:test';
import assert from 'node:assert/strict';
import {Edge} from './zaqaru.js';
import {httpRequest,websocket} from './virtual-network.mjs';
const bytes=value=>new TextEncoder().encode(value), text=value=>new TextDecoder().decode(value);
const path=(id,leaf)=>['iso','net','conn',String(id),leaf].map(bytes);
const tick=()=>new Promise(resolve=>setTimeout(resolve,0));
function fixture(){const edge=new Edge([8888]);edge.listening.add(8888);return edge;}

test('streaming peer sends successive writes and receives bytes before close',async()=>{
 const edge=fixture(),received=[];let closed=false;
 const socket=edge.open(8888,{onData:data=>received.push(text(data)),onClose:()=>closed=true});
 socket.send(bytes('one'));socket.send(bytes('two'));assert.equal(text(edge.connections[0].incoming),'onetwo');
 edge.write(path(0,'tx'),bytes('reply'));await tick();assert.deepEqual(received,['reply']);assert.equal(closed,false);
 socket.close();assert.throws(()=>socket.send(bytes('late')));
 edge.write(path(0,'ctl'),bytes('close'));await tick();assert.equal(closed,true);
});
test('binary chunked HTTP response split across writes',async()=>{
 const edge=fixture();const pending=httpRequest(edge,8888,{path:'/api'});
 edge.write(path(0,'tx'),bytes('HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/octet-stream\r\n\r\n3\r\n'));
 edge.write(path(0,'tx'),new Uint8Array([0,128,255,13,10]));
 edge.write(path(0,'tx'),bytes('0\r\nX-Trailer: yes\r\n\r\n'));
 const response=await pending;assert.deepEqual([...response.body],[0,128,255]);assert.equal(response.status,200);
});
test('Content-Length completes without waiting for connection close',async()=>{
 const edge=fixture(),pending=httpRequest(edge,8888,{token:'demo',method:'POST',body:bytes('x')});
 assert.match(text(edge.connections[0].incoming),/Authorization: token demo/);
 edge.write(path(0,'tx'),bytes('HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok'));
 assert.equal(text((await pending).body),'ok');
});
test('truncated responses reject instead of returning partial success',async()=>{
 const edge=fixture(),pending=httpRequest(edge,8888,{});const rejected=assert.rejects(pending,/incomplete/);
 edge.write(path(0,'tx'),bytes('HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nx'));edge.write(path(0,'ctl'),bytes('close'));await rejected;
});
test('unpublished virtual port rejects',async()=>{
 await assert.rejects(httpRequest(new Edge(),8888,{}),/not reachable/);
});
test('HTTP timeout closes input',async()=>{
 const edge=fixture();await assert.rejects(httpRequest(edge,8888,{},5),/timed out/);assert.equal(edge.connections[0].ended,true);
});
test('WebSocket handshake, masking, fragments, binary data and ping',async()=>{
 const edge=fixture();let opened=false;const messages=[];let error;
 const socket=websocket(edge,8888,{path:'/channels',protocols:['test'],onOpen:p=>{assert.equal(p,'test');opened=true;},onMessage:data=>messages.push(data),onError:e=>error=e});
 const request=text(edge.connections[0].incoming),key=/Sec-WebSocket-Key: (.*)\r/.exec(request)[1];edge.connections[0].incoming=new Uint8Array();
 const hash=await crypto.subtle.digest('SHA-1',bytes(key+'258EAFA5-E914-47DA-95CA-C5AB0DC85B11'));
 const accept=Buffer.from(hash).toString('base64');
 edge.write(path(0,'tx'),bytes(`HTTP/1.1 101 Switching Protocols\r\nSec-WebSocket-Accept: ${accept}\r\nSec-WebSocket-Protocol: test\r\n\r\n`));
 for(let i=0;i<20&&!opened&&!error;i++)await tick();assert.equal(error,undefined);assert.equal(opened,true);
 socket.send('hello');const sent=edge.connections[0].incoming;assert.equal(sent[1]&128,128);
 assert.equal(text(sent.subarray(6).map((b,i)=>b^sent[2+i%4])),'hello');edge.connections[0].incoming=new Uint8Array();
 edge.write(path(0,'tx'),new Uint8Array([1,2,104,105,128,1,33,130,2,0,255,137,1,7]));
 await tick();await tick();assert.equal(messages[0],'hi!');assert.deepEqual([...new Uint8Array(messages[1])],[0,255]);assert.equal(edge.connections[0].incoming[0],138);
 socket.close();
});
test('WebSocket failure permits reentrant close from an error handler',async()=>{
 const edge=fixture();let error;
 const socket=websocket(edge,8888,{path:'/channels',onError:value=>{error=value;socket.close();}});
 edge.write(path(0,'tx'),bytes('HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n'));
 edge.write(path(0,'ctl'),bytes('close'));
 for(let i=0;i<20&&!error;i++)await tick();
 assert.match(error,/upgrade rejected/);
 assert.doesNotThrow(()=>socket.close());
});

test('historical replay cannot write to or close live browser sockets',async()=>{
 const edge=fixture(),received=[];let closed=false;
 const socket=edge.open(8888,{onData:data=>received.push(text(data)),onClose:()=>closed=true});
 const replay=edge.snapshot();
 replay.write(path(0,'tx'),bytes('historical response'));
 replay.write(path(0,'ctl'),bytes('close'));
 await tick();assert.deepEqual(received,[]);assert.equal(closed,false);
 socket.send(bytes('still live'));
 edge.write(path(0,'tx'),bytes('live response'));await tick();
 assert.deepEqual(received,['live response']);
});
