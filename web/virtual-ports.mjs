export function virtualPort(runtime,data){
  if(data.type==='http-port'){
   const port=data.port;
   port.onmessage=async({data:request})=>{
    try{const result=await runtime.request(request);port.postMessage({id:request.id,...result,body:result.body.buffer},[result.body.buffer]);}
    catch(error){port.postMessage({id:request.id,error:String(error)});}
   };
  }else if(data.type==='socket'){
   const port=data.port;
   const socket=runtime.socket(data.url,data.protocols,{
    onOpen:protocol=>port.postMessage({type:'open',protocol}),
    onMessage:value=>port.postMessage({type:'message',data:value},typeof value==='string'?[]:[value]),
    onError:error=>port.postMessage({type:'error',error}),
    onClose:(code,reason)=>{port.postMessage({type:'close',code,reason});port.close();},
   });
   port.onmessage=({data})=>{try{if(data.type==='send')socket.send(data.data);else if(data.type==='close')socket.close(data.code,data.reason);}catch(error){port.postMessage({type:'error',error:String(error)});}};

  }
}
