import {test} from 'node:test';
import assert from 'node:assert/strict';
import {JSDOM} from 'jsdom';
import {TripoView} from './view.js';
const id='11111111-1111-4111-8111-111111111111';
function fixture({session=true,connected=true,jobs=[] as Record<string,unknown>[] }={}){
 const dom=new JSDOM('<!doctype html><body></body>');Object.assign(globalThis,{document:dom.window.document});
 const calls:{method:string;params:Record<string,unknown>}[]=[];
 const account={ready:true,connected,email:'owner@example.test',accountId:'original-account',membership:'basic',credits:100};
 const bridge={call:async(method:string,params:unknown={})=>{const p=params as Record<string,unknown>;calls.push({method,params:p});let value:unknown;
 if(method==='host.context')value={hasSession:session};else if(method==='readiness')value=account;else if(method==='jobs.list')value={jobs,next:p.historyOffset===0?8:null};else if(method==='host.generate'||method==='host.approve')value={id};else if(method==='auth.logout'){account.connected=false;value={connected:false};}else if(method==='jobs.candidates')value={candidates:[{operator:'external-output',project:'external-project',at:Date.now()}]};else value={};return {ok:true,value};}};
 const view=new TripoView(dom.window.document.body,bridge);
 const button=(name:string)=>{const b=[...dom.window.document.querySelectorAll('button')].find(b=>b.textContent===name);assert.ok(b,name);return b;};
 const click=async(name:string)=>{button(name).click();await new Promise(r=>setTimeout(r,0));};
 const fill=(label:string,value:string)=>{const l=[...dom.window.document.querySelectorAll('label')].find(l=>l.textContent===label);assert.ok(l,label);const input=l.querySelector('input,textarea') as HTMLInputElement;assert.ok(input);input.value=value;input.dispatchEvent(new dom.window.Event('input'));};
 return {dom,view,calls,account,button,click,fill,body:()=>dom.window.document.body.textContent??'',close:()=>{view.dispose();dom.window.close();}};
}
test('real view shows own-credit/public policy and routes generation only through host review',async()=>{
 const f=fixture();await f.view.start();assert.match(f.body(),/100 Tripo credits/);assert.match(f.body(),/Basic-plan output is PUBLIC/);f.fill('Model prompt','a wooden bird');f.fill('Faces (1000–100000)','8000');await f.click('Review and generate');assert.deepEqual(f.calls.find(c=>c.method==='host.generate')?.params,{tool:'text-model',prompt:'a wooden bird',faces:8000,keepPrivate:true});assert.ok(!f.calls.some(c=>c.method==='generation.submit'));assert.match(f.body(),/Original task retained/);f.close();
});
test('model edit operations expose the retained source project and exact owner review',async()=>{
 const f=fixture();await f.view.start();
 const select=f.dom.window.document.querySelector('select') as HTMLSelectElement;assert.ok(select);
 select.value='simplify';select.dispatchEvent(new f.dom.window.Event('change'));
 f.fill('Original Tripo project id','project-1');f.fill('Faces (1000–100000)','1500');
 await f.click('Review and generate');
 assert.deepEqual(f.calls.find(c=>c.method==='host.generate')?.params,{tool:'simplify',prompt:'',faces:1500,keepPrivate:true,modelProject:'project-1'});
 select.value='retexture';select.dispatchEvent(new f.dom.window.Event('change'));
 f.fill('Original Tripo project id','project-1');await f.click('Review and generate');
 assert.deepEqual(f.calls.find(c=>c.method==='host.generate'&&c.params.tool==='retexture')?.params,{tool:'retexture',prompt:'',faces:1500,keepPrivate:true,modelProject:'project-1'});f.close();
});
test('machine view can connect accounts but cannot approve or read chat-bound jobs',async()=>{
 const f=fixture({session:false,connected:false});await f.view.start();assert.equal(f.button('Review and generate').disabled,true);assert.equal(f.button('Review approval for model tool').disabled,true);assert.ok(!f.calls.some(c=>c.method==='jobs.list'));f.fill('Tripo email','person@example.test');await f.click('Review and send email code');assert.deepEqual(f.calls.at(-1),{method:'host.auth.start',params:{email:'person@example.test'}});f.close();
});
test('uncertain output candidates stay explicitly unverified and require host adoption review',async()=>{
 const f=fixture({jobs:[{id,prompt:'original model',status:'uncertain',uncertainCharge:true}]});await f.view.start();assert.match(f.body(),/original charge remains uncertain/);await f.click('Read recovery candidates');assert.match(f.body(),/Unverified candidate: external-output/);await f.click('Review this exact recovery candidate');assert.deepEqual(f.calls.find(c=>c.method==='host.adopt')?.params,{id,operator:'external-output',project:'external-project'});assert.ok(!f.calls.some(c=>c.method==='generation.submit'));f.close();
});
test('export interruption offers original retrieval and never another generation',async()=>{
 const f=fixture({jobs:[{id,prompt:'a model',status:'export_uncertain',progress:100}]});await f.view.start();await f.click('Retrieve original without another export');assert.deepEqual(f.calls.find(c=>c.method==='jobs.refresh')?.params,{id,original:true});assert.ok(!f.calls.some(c=>c.method==='host.generate'));f.close();
});
test('pagination and sign-out use native account methods without preserving old candidates',async()=>{
 const f=fixture();await f.view.start();await f.click('Next jobs');assert.equal(f.calls.filter(c=>c.method==='jobs.list').at(-1)?.params.historyOffset,8);await f.click('Previous jobs');assert.equal(f.calls.filter(c=>c.method==='jobs.list').at(-1)?.params.historyOffset,0);await f.click('Sign out');assert.equal(f.account.connected,false);assert.match(f.body(),/local session was forgotten/);assert.equal(f.button('Review and generate').disabled,true);f.close();
});
test('completed original keeps ambiguous export charge visible',async()=>{
 const f=fixture({jobs:[{id,prompt:'a model',status:'completed',original:true,uncertainExportCharge:true,result:{bytes:24}}]});await f.view.start();assert.match(f.body(),/export charge remains uncertain/);assert.match(f.body(),/new generation on this account stays blocked/);assert.match(f.body(),/Original model retained/);assert.ok(f.button('Download original GLB'));f.close();
});
