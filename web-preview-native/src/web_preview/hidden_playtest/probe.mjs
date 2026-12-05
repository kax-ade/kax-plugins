export function installProbe(){
  const original=requestAnimationFrame.bind(window);let count=0,last=null,longest=0,lost=0;
  window.requestAnimationFrame=fn=>original(at=>{if(at!==last){if(last!==null)longest=Math.max(longest,at-last);last=at;count++;}return fn(at);});
  document.addEventListener('webglcontextlost',()=>lost++,true);
  const wasm=[],audio=[],seenWasm=new WeakSet(),seenAudio=new WeakSet();
  let wasmTruncated=false,audioTruncated=false;
  const track=(list,seen,value,kind)=>{
    if(seen.has(value))return;
    seen.add(value);
    if(list.length>=4096){for(let i=list.length-1;i>=0;i--)if(!list[i].deref())list.splice(i,1);}
    if(list.length>=4096){if(kind==='wasm')wasmTruncated=true;else audioTruncated=true;return;}
    list.push(new WeakRef(value));
  };
  // Tracked allocation estimates are page instrumentation, never process/GPU memory.
  const Memory=WebAssembly.Memory;
  WebAssembly.Memory=new Proxy(Memory,{construct(target,args){const value=Reflect.construct(target,args);track(wasm,seenWasm,value,'wasm');return value;}});
  for(const name of ['instantiate','instantiateStreaming']){const fn=WebAssembly[name];if(typeof fn==='function')WebAssembly[name]=async(...args)=>{const value=await fn(...args);const instance=value.instance??value;for(const item of Object.values(instance.exports??{}))if(item instanceof Memory)track(wasm,seenWasm,item,'wasm');return value;};}
  const AC=window.BaseAudioContext;
  if(AC){const create=AC.prototype.createBuffer;AC.prototype.createBuffer=function(...args){const buffer=create.apply(this,args);track(audio,seenAudio,buffer,'audio');return buffer;};}
  const allocation=list=>{let total=0;for(let i=list.length-1;i>=0;i--){const value=list[i].deref();if(!value){list.splice(i,1);continue;}total+=value instanceof Memory?value.buffer.byteLength:value.length*value.numberOfChannels*4;}return total;};
  for(const name of ['RTCPeerConnection','webkitRTCPeerConnection','WebTransport','open'])Object.defineProperty(window,name,{value:undefined,writable:false,configurable:false});
  Object.defineProperty(window,'__cadreHiddenRead',{value:()=>{const out={frames:last===null?null:count,longestMs:last===null?null:Math.max(longest,performance.now()-last),contextLost:lost,trackedWasmBytes:wasmTruncated?null:allocation(wasm),trackedAudioBytes:audioTruncated?null:allocation(audio),trackedAllocationLedgerTruncated:wasmTruncated||audioTruncated,canvasBufferEstimateBytes:[...document.querySelectorAll('canvas')].slice(0,64).reduce((n,c)=>n+c.width*c.height*4,0),gpuBytes:null};count=0;longest=0;return out;},writable:false,configurable:false});
}
