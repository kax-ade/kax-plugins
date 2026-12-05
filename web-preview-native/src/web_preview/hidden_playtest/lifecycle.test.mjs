import test from 'node:test';
import assert from 'node:assert/strict';
import {browserCustody} from './lifecycle.mjs';
test('EOF cleanup waits for in-progress launch and all callers await Chrome shutdown',async()=>{
 let launched,closed,closeCount=0,cleaned=false;
 const spawn=new Promise(r=>{launched=r}),shutdown=new Promise(r=>{closed=r});
 const custody=browserCustody(()=>spawn,async()=>{cleaned=true;});
 const stopping=custody.close();assert.equal(custody.close(),stopping);
 let finished=false;stopping.then(()=>{finished=true;});await Promise.resolve();assert.equal(finished,false);
 launched({close:async()=>{closeCount++;await shutdown;}});await custody.ready;await Promise.resolve();
 assert.equal(closeCount,1);assert.equal(finished,false);assert.equal(cleaned,false);
 closed();await stopping;assert.equal(cleaned,true);assert.equal(finished,true);
});
