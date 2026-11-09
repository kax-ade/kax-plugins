import {test} from 'node:test';
import assert from 'node:assert/strict';
import {JSDOM} from 'jsdom';
import {setTimeout as delay} from 'node:timers/promises';
import {ModelActions} from './model-actions.ts';
const dom=new JSDOM('<body></body>');globalThis.document=dom.window.document;
const info={gameId:'game',path:'assets/crate.glb',version:'a'.repeat(64),thingsVersion:'b'.repeat(64),bones:[],clips:[],things:[{id:'crate',name:'Crate',file:'assets/crate.glb',final:false}],history:[]};
const editor={id:'11111111-1111-4111-8111-111111111111',gameId:'game',thing:'crate',sourcePath:info.path,sourceVersion:info.version,savedVersion:'c'.repeat(64),savedAt:1700000000,revision:2,watchUntil:1700043200,available:true};
const result={id:'22222222-2222-4222-8222-222222222222',size:100,sha256:'d'.repeat(64),sourceVersion:info.version,report:{editor}};
const ok=value=>({ok:true,value});
function setup(t,reply){const calls=[],shown=[];const panel=new ModelActions({async call(method,params){if(method==='blender.program.discover')return {ok:true,value:{selected:null,revision:null,candidates:[]}};calls.push({method,params});if(method==='model.read')return ok({...info,path:params.path});return reply(method,params);}},async path=>shown.push(path));document.body.replaceChildren(panel.host);t.after(()=>panel.dispose());return {panel,calls,shown};}
const button=(f,name)=>[...f.panel.host.querySelectorAll('button')].find(b=>b.textContent===name);
async function click(f,name){assert.ok(button(f,name),name);button(f,name).click();await delay(15);}
test('saved cards observe bytes without automatically opening, exporting or binding',async t=>{
 const f=setup(t,async()=>ok({editors:[editor]}));await f.panel.select(info.path);await delay(0);assert.match(f.panel.host.textContent,/Blender saved revision 2/);assert.ok(button(f,'Export saved Blender edits for review'));assert.equal(f.calls.some(c=>['blender.editor.open','blender.editor.export','blender.putBack'].includes(c.method)),false);
});
test('open retains exact thing/model identity and exporting remains a separate action',async t=>{
 const f=setup(t,async method=>method==='blender.editor.history'?ok({editors:[editor]}):method==='blender.editor.export'?ok(result):ok(editor));await f.panel.select(info.path);await click(f,'Open retained model in Blender');const open=f.calls.find(c=>c.method==='blender.editor.open').params;assert.deepEqual(open,{path:info.path,expectedGameId:info.gameId,expectedVersion:info.version,thing:'crate',executable:'/Applications/Blender.app/Contents/MacOS/Blender'});assert.equal(f.calls.some(c=>c.method==='blender.editor.export'),false);await click(f,'Export saved Blender edits for review');const exported=f.calls.find(c=>c.method==='blender.editor.export').params;assert.equal(exported.expectedSavedVersion,editor.savedVersion);assert.equal(exported.thing,'crate');assert.ok(button(f,'Put saved Blender edits back into game'));assert.equal(f.calls.some(c=>c.method==='blender.putBack'),false);
});
test('put back confirms exact save/result/catalogue and preserves an imported binding conflict',async t=>{
 const f=setup(t,async method=>method==='blender.editor.history'?ok({editors:[editor]}):method==='blender.editor.export'?ok(result):ok({path:'assets/imported/kept.glb',bound:false,bindError:'things changed'}));await f.panel.select(info.path);await delay(0);await click(f,'Export saved Blender edits for review');await click(f,'Put saved Blender edits back into game');const put=f.calls.find(c=>c.method==='blender.putBack').params;assert.deepEqual(put.review,{thing:'crate',sourcePath:info.path,sourceVersion:info.version,savedVersion:editor.savedVersion,resultSha256:result.sha256});assert.equal(put.expectedThingsVersion,info.thingsVersion);assert.match(f.panel.host.textContent,/Imported asset kept; game binding needs inspection: things changed/);assert.deepEqual(f.shown,[]);assert.equal(button(f,'Put saved Blender edits back into game'),undefined);
});
test('source conflicts keep the saved card but remove export authority',async t=>{
 const f=setup(t,async()=>ok({editors:[{...editor,sourceVersion:'e'.repeat(64)}]}));await f.panel.select(info.path);await delay(0);assert.match(f.panel.host.textContent,/Retained edits are kept/);assert.equal(button(f,'Export saved Blender edits for review'),undefined);assert.ok(button(f,'Forget private Blender editor'));
});
test('a late saved-card reply cannot populate a different model selection',async t=>{
 let finish;const f=setup(t,method=>method==='blender.editor.history'?new Promise(resolve=>finish=resolve):Promise.resolve(ok({})));await f.panel.select(info.path);const first=finish;await f.panel.select('assets/other.glb');first(ok({editors:[editor]}));await delay(0);assert.equal(f.panel.host.querySelector('[aria-label="Blender saved editor crate"]'),null);
});
test('saved-card polling preserves focused model controls instead of rebuilding the panel',async t=>{
 let revision=1;const f=setup(t,async()=>ok({editors:[{...editor,revision}]}));await f.panel.select(info.path);await delay(0);const input=f.panel.host.querySelector('[aria-label="Blender executable path"]');input.focus();input.value='/Applications/Custom Blender.app/Contents/MacOS/Blender';input.dispatchEvent(new dom.window.Event('input'));revision=2;await f.panel.refreshEditors();assert.equal(f.panel.host.querySelector('[aria-label="Blender executable path"]'),input);assert.equal(document.activeElement,input);assert.match(f.panel.host.textContent,/Blender saved revision 2/);
});
test('overlapping model inspections install just one saved-card polling interval',async t=>{
 const originalSet=globalThis.setInterval,originalClear=globalThis.clearInterval;const timers=[];globalThis.setInterval=(...args)=>{const timer=originalSet(...args);timers.push(timer);return timer;};t.after(()=>{for(const timer of timers)originalClear(timer);globalThis.setInterval=originalSet;});let first;const panel=new ModelActions({call:async(method,params)=>method==='model.read'?(params.path==='assets/first.glb'?new Promise(done=>first=done):ok({...info,path:params.path})):ok({editors:[]})},async()=>{});t.after(()=>panel.dispose());const pending=panel.select('assets/first.glb');await delay(0);await panel.select('assets/second.glb');first(ok({...info,path:'assets/first.glb'}));await pending;assert.equal(timers.length,1);
});
test('automatic saved-card reads serialize while an earlier reply is pending',async t=>{
 const pending=[];const f=setup(t,method=>method==='blender.editor.history'?new Promise(done=>pending.push(done)):Promise.resolve(ok({})));t.after(()=>{for(const done of pending)done(ok({editors:[]}));});await f.panel.select(info.path);const second=f.panel.refreshEditors();await delay(0);assert.equal(pending.length,1);pending[0](ok({editors:[editor]}));await second;
});

test('conflicted saved cards reopen custody without reading the missing original model',async t=>{
 const f=setup(t,async method=>method==='blender.editor.history'?ok({editors:[{...editor,sourcePath:'assets/deleted.glb'}]}):ok(editor));await f.panel.select(info.path);await delay(0);await click(f,'Reopen retained Blender editor');assert.deepEqual(f.calls.find(c=>c.method==='blender.editor.reopen').params,{id:editor.id,expectedGameId:editor.gameId,executable:'/Applications/Blender.app/Contents/MacOS/Blender'});assert.equal(button(f,'Export saved Blender edits for review'),undefined);
});
test('retained editing recovery is reachable without a selected or readable game model',async t=>{
 const f=setup(t,async method=>method==='blender.editor.history'?ok({editors:[editor]}):ok(editor));assert.ok(f.panel.recoveryHost);document.body.append(f.panel.recoveryHost);await delay(0);const find=name=>[...f.panel.recoveryHost.querySelectorAll('button')].find(b=>b.textContent===name);find('Find retained Blender editors').click();await delay(10);find('Reopen retained Blender editor').click();await delay(10);assert.equal(f.calls.some(c=>c.method==='model.read'),false);assert.deepEqual(f.calls.find(c=>c.method==='blender.editor.history').params,{});assert.equal(f.calls.find(c=>c.method==='blender.editor.reopen').params.id,editor.id);
});
test('forgetting an editor defers polling until its deletion completes',async t=>{
 let deleted;const f=setup(t,async method=>method==='blender.editor.history'?ok({editors:[editor]}):method==='blender.editor.forget'?new Promise(done=>deleted=done):ok({}));await f.panel.select(info.path);await delay(0);button(f,'Forget private Blender editor').click();const before=f.calls.filter(c=>c.method==='blender.editor.history').length;await f.panel.refreshEditors();assert.equal(f.calls.filter(c=>c.method==='blender.editor.history').length,before);deleted(ok({forgotten:true}));await delay(10);assert.equal(f.panel.host.querySelector('[aria-label="Blender saved editor crate"]'),null);
});
