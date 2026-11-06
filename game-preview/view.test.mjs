import assert from 'node:assert/strict';
import {test} from 'node:test';
import {JSDOM} from 'jsdom';
import {GamePreviewView} from './view.ts';
const ok=value=>({ok:true,value});
const capture={revision:'a'.repeat(64),directory:'dist',entry:'index.html',files:2,bytes:1024};
const deferred=()=>{let resolve;const promise=new Promise(done=>{resolve=done});return {promise,resolve}};
function setup(t,overrides={}) {
  const dom=new JSDOM('<!doctype html><body></body>',{pretendToBeVisual:true});
  dom.window.ResizeObserver=class{observe(){}disconnect(){}};
  let count=0,run;
  const calls=[];
  const handlers={
    'host.capabilities':()=>({native:true,canWrite:true}),
    inspect:()=>ok({capture}),
    'run.start':()=>{run={id:`r-${++count}`,state:'running',capture,stale:false};return ok({run,native:'attached'})},
    'run.poll':()=>ok({run,native:'attached'}),
    'run.stop':()=>{run={...run,state:'stopped'};return ok({run})},
    'host.viewport':()=>({accepted:true}),
    'game.observe':()=>ok({source:'untrusted-game',observation:{state:'<script>alert(1)</script>'}}),
    'game.capture':()=>({mime:'image/png',width:320,height:240,bytes:Uint8Array.from([137,80,78,71,13,10,26,10]).buffer}),
    ...overrides,
  };
  const bridge={async connect(){},async call(method,params){calls.push({method,params});assert.ok(handlers[method],method);return handlers[method](params)},dispose(){calls.push({method:'dispose'})}};
  const view=new GamePreviewView(dom.window.document.body,bridge);
  const get=selector=>dom.window.document.querySelector(selector);
  get('.preview-stage').getBoundingClientRect=()=>({x:10,y:180,width:600,height:320});
  t.after(()=>{view.dispose();dom.window.close()});
  return {view,dom,get,calls,handlers};
}
test('inspect never starts a game; play binds public revision and bounded stage; reload waits for stop',async t=>{
  const {view,get,calls,handlers}=setup(t);
  await view.start();await view.inspect();
  assert.equal(calls.some(c=>c.method==='run.start'),false);
  assert.match(get('.preview-revision').textContent,/aaaaaaaaaaaa/);
  await view.perform('play');
  assert.equal(get('.preview-status').textContent,'Playing the captured build');
  assert.deepEqual(calls.filter(c=>c.method==='host.viewport').at(-1).params,{runId:'r-1',viewport:{x:10,y:180,width:600,height:320,visible:true}});
  const stop=deferred();handlers['run.stop']=()=>stop.promise;
  const reload=view.perform('reload');
  await Promise.resolve();
  assert.equal(calls.filter(c=>c.method==='run.start').length,1);
  stop.resolve(ok({run:{id:'r-1',state:'stopped',capture,stale:false}}));await reload;
  assert.equal(calls.filter(c=>c.method==='run.start').length,2);
});
test('Enter inspects the public build without submitting a sandboxed form',async t=>{
  const {view,dom,get,calls}=setup(t);await view.start();
  const enter=new dom.window.KeyboardEvent('keydown',{key:'Enter',bubbles:true,cancelable:true});
  get('[name=directory]').dispatchEvent(enter);
  await new Promise(done=>setImmediate(done));
  assert.equal(enter.defaultPrevented,true);
  assert.equal(calls.filter(c=>c.method==='inspect').length,1);
  assert.equal(calls.some(c=>c.method==='run.start'),false);
  assert.match(get('.preview-revision').textContent,/aaaaaaaaaaaa/);
});
test('unsupported and read-only hosts expose a truthful reason and send no start',async t=>{
  const {view,get,calls}=setup(t,{'host.capabilities':()=>({native:false,canWrite:false,reason:'Requires the local Mac desktop'})});
  await view.start();await view.perform('play');
  assert.match(get('.preview-status').textContent,/Requires the local Mac/);
  assert.equal(get('[data-action=play]').disabled,true);
  assert.equal(calls.some(c=>c.method==='run.start'),false);
});
test('late start after hidden document is stopped and cannot publish playing UI',async t=>{
  const start=deferred();const {view,dom,get,calls}=setup(t,{'run.start':()=>start.promise});
  await view.start();const pending=view.perform('play');
  Object.defineProperty(dom.window.document,'visibilityState',{value:'hidden',configurable:true});
  dom.window.document.dispatchEvent(new dom.window.Event('visibilitychange'));
  start.resolve(ok({run:{id:'late',state:'running',capture,stale:false},native:'attached'}));await pending;
  assert.ok(calls.some(c=>c.method==='run.stop'&&c.params.runId==='late'));
  assert.doesNotMatch(get('.preview-status').textContent,/Playing/);
});
test('game observations render as text, captures require validated PNG and attachment is not readiness',async t=>{
  const {view,get,handlers}=setup(t);
  await view.start();await view.perform('play');await view.perform('observe');
  assert.equal(get('details').open,true);assert.match(get('pre').textContent,/<script>/);assert.equal(get('pre script'),null);
  await view.perform('capture');assert.equal(get('img').hidden,false);assert.match(get('img').src,/^data:image\/png;base64,/);
  handlers['game.capture']=()=>ok({mime:'text/html',width:320,height:240,base64:'Zg=='});
  await view.perform('capture');assert.match(get('.preview-error').textContent,/Invalid game snapshot/);
  await view.perform('stop');
  handlers['run.start']=()=>ok({run:{id:'next',state:'running',capture,stale:false},native:'attaching'});
  await view.perform('play');assert.match(get('.preview-status').textContent,/Attaching/);assert.equal(get('[data-action=observe]').disabled,true);
});
test('disposed late starts are stopped, and no raw script/address native bridge is exposed',async t=>{
  const start=deferred();const {view,calls}=setup(t,{'run.start':()=>start.promise});
  await view.start();const pending=view.perform('play');view.dispose();
  start.resolve(ok({run:{id:'late',state:'running',capture,stale:false},native:'attached'}));await pending;
  assert.ok(calls.some(c=>c.method==='run.stop'&&c.params.runId==='late'));
  assert.equal(calls.some(c=>/attach|renew|eval|navigate/.test(c.method)),false);
});
test('hidden-document inspection replies cannot publish an obsolete capture',async t=>{
  const pending=deferred();const {view,dom,get}=setup(t,{inspect:()=>pending.promise});
  await view.start();const inspecting=view.inspect();
  Object.defineProperty(dom.window.document,'visibilityState',{value:'hidden',configurable:true});
  dom.window.document.dispatchEvent(new dom.window.Event('visibilitychange'));
  pending.resolve(ok({capture}));await inspecting;
  assert.equal(get('.preview-revision').textContent,'No captured revision');
});
