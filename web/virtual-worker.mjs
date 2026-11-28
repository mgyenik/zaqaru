import {virtualPort} from './virtual-ports.mjs';
import {VirtualRuntime} from './virtual-runtime.mjs';
let runtime;
onmessage=async({data})=>{
 try {
  if(data.type==='load'){
   runtime=new VirtualRuntime();await runtime.load(data.module,data.snapshot,data.demo,message=>postMessage(message));
   postMessage({type:'ready',...runtime.inspect()});
  }else if(data.type==='http-port'||data.type==='socket'){
   virtualPort(runtime,data);
  }else if(data.type==='inspect')postMessage({type:'inspection',...runtime.inspect()});
 }catch(error){postMessage({error:String(error)});}
};
