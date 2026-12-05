import test from 'node:test';
import assert from 'node:assert/strict';
import vm from 'node:vm';
import {installProbe} from './probe.mjs';
test('WASM export/construction identity is counted once and bounded ledgers become unavailable',async()=>{
 class Memory {constructor(){this.buffer={byteLength:65536};}}
 const native=new Memory();
 const context=vm.createContext({WeakRef,WeakSet,Proxy,Reflect,Object,Array,Math,performance:{now:()=>0},document:{addEventListener(){},querySelectorAll:()=>[]},requestAnimationFrame:()=>{},WebAssembly:{Memory,instantiate:async()=>({instance:{exports:{first:native,alias:native}}})}});
 vm.runInContext('window=globalThis',context);
 vm.runInContext(`(${installProbe.toString()})()`,context);
 await context.WebAssembly.instantiate();
 assert.equal(context.__cadreHiddenRead().trackedWasmBytes,65536);
 const retained=[];for(let i=0;i<4097;i++)retained.push(new context.WebAssembly.Memory());
 const read=context.__cadreHiddenRead();assert.equal(read.trackedWasmBytes,null);assert.equal(read.trackedAllocationLedgerTruncated,true);
 assert.equal(retained.length,4097);
});
