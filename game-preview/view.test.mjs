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
    'game.controls':()=>ok({status:'unavailable',reason:'This game does not provide cooperative Live controls.'}),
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
test('input tapes stay on the attached run and replay only after an explicit stop',async t=>{
  const recording={schemaVersion:1,durationMs:120,complete:true,events:[{kind:'key',atMs:4,key:'ArrowLeft',pressed:true},{kind:'pointer',atMs:80,phase:'up',x:.4,y:.6,button:0}]};
  const {view,get,calls}=setup(t,{
    'game.record.start':()=>ok({started:true,schemaVersion:1}),
    'game.record.stop':()=>ok({status:'recorded',recording}),
    'game.record.replay':()=>ok({status:'replayed',delivered:2,durationMs:120,timed:false,trusted:false}),
  });
  await view.start();await view.perform('play');
  assert.equal(get('[data-action=record]').disabled,false);
  await view.perform('record');
  assert.match(get('.preview-status').textContent,/Recording/);
  assert.equal(get('[data-action=record-stop]').disabled,false);
  await view.perform('record-stop');
  assert.match(get('.preview-status').textContent,/Input recording ready.*2 events/);
  await view.perform('replay');
  assert.deepEqual(calls.find(call=>call.method==='game.record.replay').params,{runId:'r-1',recording});
  await view.perform('stop');
  assert.equal(get('[data-action=replay]').disabled,true);
});
test('malformed or oversized input tapes never become replayable UI state',async t=>{
  const malformed={schemaVersion:1,durationMs:1,complete:true,events:[{kind:'key',atMs:2,key:'ArrowUp',pressed:true}]};
  const {view,get,calls}=setup(t,{'game.record.start':()=>ok({started:true}),'game.record.stop':()=>ok({status:'recorded',recording:malformed})});
  await view.start();await view.perform('play');await view.perform('record');await view.perform('record-stop');
  assert.match(get('.preview-error').textContent,/Invalid input recording/);assert.equal(get('[data-action=replay]').disabled,true);
  assert.equal(calls.some(call=>call.method==='game.record.replay'),false);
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
const liveDescriptor=()=>({version:1,schemaRevision:'schema-1',lastSequence:0,capabilities:{pause:true,rates:[1,2,4],starts:true,values:true,reset:true,clearRuntimeSaves:true},saveScope:{id:'sample',revision:'v1',label:'Sample saves'},simulation:{paused:false,rate:1,tick:60,timeMs:1000,seed:7,startId:null,faulted:false,droppedMs:0},starts:[{id:'finish',label:'Near finish'}],values:[{id:'speed',label:'Speed',kind:'number',value:2,min:0,max:10,step:0.5},{id:'sound',label:'Sound',kind:'boolean',value:true},{id:'mode',label:'Mode',kind:'enum',value:'easy',options:['easy','hard']}],moments:[{id:'finish',label:'<img src=x onerror=alert(1)>',targetMs:3000,observedMs:null,source:'game-reported'}]});
const settle=()=>new Promise(done=>setImmediate(done));
async function controls(t,overrides={}) {
  let descriptor=liveDescriptor();
  const state=setup(t,{'game.controls':()=>ok({status:'available',descriptor}),
    'game.control':({command})=>{descriptor=structuredClone(descriptor);if(command.kind==='pause')descriptor.simulation.paused=command.paused;if(command.kind==='rate')descriptor.simulation.rate=command.rate;return ok({status:'applied',descriptor})},...overrides});
  await state.view.start();await state.view.perform('play');state.get('[data-live=refresh]').click();await settle();return state;
}
test('Live controls are optional, labelled and never queried before explicit read',async t=>{
  const {view,get,calls}=setup(t);await view.start();await view.perform('play');
  assert.equal(calls.some(c=>c.method==='game.controls'),false);
  get('[data-live=refresh]').click();await settle();
  assert.match(get('.live-status').textContent,/does not provide/);assert.equal(get('[data-live=pause]'),null);
  assert.match(get('.live-boundary').textContent,/Timers, audio, network/);assert.match(get('.live-temporary').textContent,/temporary/);
});
test('pause, rates and typed edits bind the current run/schema and refresh reported state',async t=>{
  const {get,calls}=await controls(t);
  get('[data-live=pause]').click();await settle();assert.equal(get('[data-live=pause]').textContent,'Resume simulation');
  get('[data-live=rate-4]').click();await settle();assert.equal(get('[data-live=rate-4]').getAttribute('aria-pressed'),'true');
  get('[data-value-id=speed]').value='3.5';get('[data-live=value-speed]').click();await settle();
  const command=calls.filter(c=>c.method==='game.control').at(-1).params;
  assert.deepEqual(command,{runId:'r-1',command:{kind:'setValues',schemaRevision:'schema-1',changes:[{id:'speed',value:3.5}]}});
  assert.match(get('.live-moments').textContent,/<img/);assert.equal(get('.live-moments img'),null);
  assert.match(get('.live-status').textContent,/acknowledged.*game-reported/);
});
test('starts and resets require explicit actions and clearing names the exact save scope',async t=>{
  const {get,calls}=await controls(t);
  assert.equal(get('[data-live=clear]').disabled,true);
  assert.match(get('.live-clear').textContent,/Sample saves.*sample, v1.*r-1/);
  get('[data-live=seed]').value='42';get('[data-live=start-finish]').click();await settle();
  assert.deepEqual(calls.filter(c=>c.method==='game.control').at(-1).params.command,{kind:'start',schemaRevision:'schema-1',startId:'finish',seed:42});
  get('[data-live=reset]').click();await settle();
  assert.equal(calls.filter(c=>c.method==='game.control').at(-1).params.command.clearRuntimeSaves,false);
  const check=get('[data-live=confirm]');check.checked=true;check.dispatchEvent(new check.ownerDocument.defaultView.Event('change'));
  assert.equal(get('[data-live=clear]').disabled,false);get('[data-live=clear]').click();await settle();
  const command=calls.filter(c=>c.method==='game.control').at(-1).params.command;
  assert.equal(command.clearRuntimeSaves,true);assert.deepEqual(command.saveScope,{id:'sample',revision:'v1'});
  assert.equal(get('[data-live=confirm]').checked,false);
});
test('a pending command blocks another and a hidden old response cannot restore controls',async t=>{
  const pending=deferred();const {dom,get,calls}=await controls(t,{'game.control':()=>pending.promise});
  get('[data-live=pause]').click();get('[data-live=refresh]').click();assert.equal(get('[data-live=refresh]').disabled,true);
  Object.defineProperty(dom.window.document,'visibilityState',{value:'hidden',configurable:true});dom.window.document.dispatchEvent(new dom.window.Event('visibilitychange'));
  pending.resolve(ok({status:'applied',descriptor:liveDescriptor()}));await settle();
  assert.equal(calls.filter(c=>c.method==='game.control').length,1);assert.equal(get('[data-live=pause]'),null);assert.match(get('.live-status').textContent,/unavailable/);
});
test('scope changes invalidate pending clear confirmation and unsupported features stay disabled',async t=>{
  const {view,get,handlers}=await controls(t);
  const check=get('[data-live=confirm]');check.checked=true;check.dispatchEvent(new check.ownerDocument.defaultView.Event('change'));
  const d=liveDescriptor();d.saveScope={id:'new-scope',revision:'v2',label:'Another scope'};d.capabilities.pause=false;d.capabilities.rates=[1];d.capabilities.values=false;
  handlers['game.controls']=()=>ok({status:'available',descriptor:d});get('[data-live=refresh]').click();await settle();
  assert.equal(get('[data-live=clear]').disabled,true);assert.equal(get('[data-live=confirm]').checked,false);assert.match(get('.live-clear').textContent,/new-scope, v2/);
  assert.equal(get('[data-live=pause]').disabled,true);assert.equal(get('[data-live=rate-4]').disabled,true);assert.equal(get('[data-live=value-speed]').disabled,true);
  await view.perform('reload');assert.equal(get('[data-live=confirm]'),null);
});
test('ambiguous command failure is never retried and requires reading controls again',async t=>{
  const {get,calls}=await controls(t,{'game.control':()=>{throw Error('Native command timed out')}});
  get('[data-live=pause]').click();await settle();assert.match(get('.live-status').textContent,/completion is unknown/);assert.equal(get('[data-live=pause]'),null);assert.equal(calls.filter(c=>c.method==='game.control').length,1);
});
const sourceDescriptor=()=>({...liveDescriptor(),sourceValues:{path:'data/values.json',version:'a'.repeat(64)}});
const sourcePreview=()=>({status:'prepared',path:'data/values.json',version:'a'.repeat(64),token:'12345678-1234-1234-1234-123456789abc',changes:[{id:'motion.grid',before:true,after:false}]});
test('source persistence requires explicit preview and save and never reloads the captured game',async t=>{
  const {get,calls}=await controls(t,{'game.controls':()=>ok({status:'available',descriptor:sourceDescriptor()}),'game.source.prepare':()=>ok(sourcePreview()),'game.source.save':()=>ok({status:'saved',path:'data/values.json',stale:true,durable:true})});
  assert.equal(calls.some(c=>c.method.startsWith('game.source.')),false);assert.equal(get('[data-live=source-save]'),null);
  get('[data-live=source-prepare]').click();await settle();assert.match(get('.live-source').textContent,/motion.grid: true → false/);
  assert.equal(calls.some(c=>c.method==='game.source.save'),false);
  get('[data-live=source-save]').click();await settle();
  assert.deepEqual(calls.find(c=>c.method==='game.source.save').params,{runId:'r-1',token:sourcePreview().token});
  assert.match(get('.live-source').textContent,/Rebuild and reload/);assert.equal(get('[data-live=source-prepare]').disabled,true);
  assert.equal(calls.filter(c=>c.method==='run.start').length,1);assert.equal(calls.filter(c=>c.method==='run.stop').length,0);
});
test('unchanged source offers no save and reading controls invalidates a preview',async t=>{
  const {get,handlers}=await controls(t,{'game.controls':()=>ok({status:'available',descriptor:sourceDescriptor()}),'game.source.prepare':()=>ok({status:'unchanged',path:'data/values.json'})});
  get('[data-live=source-prepare]').click();await settle();assert.match(get('.live-source').textContent,/already match/);assert.equal(get('[data-live=source-save]'),null);
  handlers['game.source.prepare']=()=>ok(sourcePreview());get('[data-live=source-prepare]').click();await settle();assert.ok(get('[data-live=source-save]'));
  get('[data-live=refresh]').click();await settle();assert.equal(get('[data-live=source-save]'),null);
});
test('ambiguous source save consumes its preview without automatic retry',async t=>{
  const {get,calls}=await controls(t,{'game.controls':()=>ok({status:'available',descriptor:sourceDescriptor()}),'game.source.prepare':()=>ok(sourcePreview()),'game.source.save':()=>{throw Error('timeout')}});
  get('[data-live=source-prepare]').click();await settle();get('[data-live=source-save]').click();await settle();
  assert.match(get('.live-source').textContent,/completion may be unknown/);assert.equal(get('[data-live=source-save]'),null);assert.equal(calls.filter(c=>c.method==='game.source.save').length,1);
});
test('late source previews cannot publish after the document becomes hidden',async t=>{
  const pending=deferred();const {dom,get}=await controls(t,{'game.controls':()=>ok({status:'available',descriptor:sourceDescriptor()}),'game.source.prepare':()=>pending.promise});
  get('[data-live=source-prepare]').click();await settle();
  const prepared=sourcePreview();prepared.changes[0].after='<img src=x onerror=alert(1)>';
  Object.defineProperty(dom.window.document,'visibilityState',{value:'hidden',configurable:true});dom.window.document.dispatchEvent(new dom.window.Event('visibilitychange'));
  pending.resolve(ok(prepared));await settle();assert.equal(get('[data-live=source-save]'),null);
});

test('source change values render as text',async t=>{
 const prepared=sourcePreview();prepared.changes[0].after='<img src=x onerror=alert(1)>';
 const {get}=await controls(t,{'game.controls':()=>ok({status:'available',descriptor:sourceDescriptor()}),'game.source.prepare':()=>ok(prepared)});
 get('[data-live=source-prepare]').click();await settle();assert.match(get('.live-source').textContent,/<img/);assert.equal(get('.live-source img'),null);
});
test('pacing reads targets without starting a bot, reports profiles and cancels an independent measurement',async t=>{
  const authored={capture:{...capture,directory:'.',entry:'project.godot'},targets:{file:'data/pace.json',moments:[{id:'first',name:'<img src=x onerror=alert(1)>',seconds:2,from:'start'}]}};
  let state='measuring';
  const {view,get,calls}=setup(t,{'pace.inspect':()=>ok(authored),'pace.start':()=>ok({measurement:{id:'pace-1',state}}),'pace.poll':()=>ok({measurement:{id:'pace-1',state}}),'pace.cancel':()=>{state='cancelled';return ok({measurement:{id:'pace-1',state}})}});
  await view.start();get('[data-pace=inspect]').click();await new Promise(done=>setImmediate(done));
  assert.equal(calls.some(c=>c.method==='pace.start'),false);assert.equal(get('.pacing-results img'),null);assert.match(get('.pacing-results').textContent,/<img src=x/);
  get('[data-pace=measure]').click();await new Promise(done=>setImmediate(done));
  assert.deepEqual(calls.find(c=>c.method==='pace.start').params,{directory:'.',revision:capture.revision});
  assert.equal(calls.some(c=>c.method==='run.start'),false);assert.match(get('.pacing-status').textContent,/Measuring/);
  get('[data-pace=cancel]').click();await new Promise(done=>setImmediate(done));assert.ok(calls.some(c=>c.method==='pace.cancel'));assert.match(get('.pacing-status').textContent,/cancelled/);
});
test('pacing invalidates targets on a folder edit and cancels a start delivered after disposal',async t=>{
  const pending=deferred();const {view,dom,get,calls}=setup(t,{'pace.inspect':()=>ok({capture:{...capture,directory:'.'},targets:{file:'data/pace.json',moments:[]}}),'pace.start':()=>pending.promise,'pace.cancel':()=>ok({})});
  await view.start();get('[data-pace=inspect]').click();await new Promise(done=>setImmediate(done));
  get('input[name=pacing-directory]').dispatchEvent(new dom.window.Event('input'));assert.equal(get('[data-pace=measure]').disabled,true);
  get('[data-pace=inspect]').click();await new Promise(done=>setImmediate(done));get('[data-pace=measure]').click();await Promise.resolve();view.dispose();pending.resolve(ok({measurement:{id:'late-pace',state:'measuring'}}));await new Promise(done=>setImmediate(done));assert.ok(calls.some(c=>c.method==='pace.cancel'&&c.params.measurementId==='late-pace'));
});
test('pacing permission loss clears measuring UI before an asynchronous cancel returns',async t=>{
  const cancel=deferred();const {view,get}=setup(t,{'pace.inspect':()=>ok({capture:{...capture,directory:'.'},targets:{file:'data/pace.json',moments:[]}}),'pace.start':()=>ok({measurement:{id:'pace-1',state:'measuring'}}),'pace.cancel':()=>cancel.promise});
  await view.start();await view.pacing.inspect();await view.pacing.measure();view.pacing.setAllowed(false);view.pacing.setAllowed(true);
  assert.match(get('.pacing-status').textContent,/cancelled/);assert.equal(get('[data-pace=measure]').disabled,false);assert.equal(get('[data-pace=cancel]').disabled,true);
  cancel.resolve(ok({measurement:{id:'pace-1',state:'cancelled'}}));await new Promise(done=>setImmediate(done));assert.match(get('.pacing-status').textContent,/cancelled/);
});
test('abandoned failed pacing poll sends cancellation and leaves restart available',async t=>{
  const {view,get,calls}=setup(t,{'pace.inspect':()=>ok({capture:{...capture,directory:'.'},targets:{file:'data/pace.json',moments:[]}}),'pace.start':()=>ok({measurement:{id:'pace-1',state:'measuring'}}),'pace.poll':()=>({ok:false,error:{message:'Busy'}}),'pace.cancel':()=>ok({})});
  await view.start();await view.pacing.inspect();await view.pacing.measure();await view.pacing.poll();assert.ok(calls.some(c=>c.method==='pace.cancel'));assert.equal(get('[data-pace=measure]').disabled,false);assert.match(get('.pacing-error').textContent,/Busy/);
});
test('an obsolete pacing poll failure cannot replace the next measurement',async t=>{
  const pending=deferred();let started=0,polls=0;
  const {view,get}=setup(t,{'pace.inspect':()=>ok({capture:{...capture,directory:'.'},targets:{file:'data/pace.json',moments:[]}}),'pace.start':()=>ok({measurement:{id:`pace-${++started}`,state:'measuring'}}),'pace.poll':()=>++polls===1?pending.promise:ok({measurement:{id:'pace-1',state:'completed'}}),'pace.cancel':()=>ok({})});
  await view.start();await view.pacing.inspect();await view.pacing.measure();const older=view.pacing.poll();await view.pacing.poll();await view.pacing.measure();
  pending.resolve({ok:false,error:{message:'Old poll failed'}});await older;
  assert.equal(view.pacing.measurement.id,'pace-2');assert.equal(view.pacing.measurement.state,'measuring');assert.match(get('.pacing-status').textContent,/Measuring/);assert.equal(get('.pacing-error').hidden,true);
});
test('an obsolete pacing poll failure preserves an already completed report',async t=>{
  const pending=deferred();let polls=0;
  const result={revision:capture.revision,engineVersion:'4.7.2',seed:123,profiles:[]};
  const {view,get}=setup(t,{'pace.inspect':()=>ok({capture:{...capture,directory:'.'},targets:{file:'data/pace.json',moments:[]}}),'pace.start':()=>ok({measurement:{id:'pace-1',state:'measuring'}}),'pace.poll':()=>++polls===1?pending.promise:ok({measurement:{id:'pace-1',state:'completed',result}}),'pace.cancel':()=>ok({})});
  await view.start();await view.pacing.inspect();await view.pacing.measure();const older=view.pacing.poll();await view.pacing.poll();pending.resolve({ok:false,error:{message:'Old poll failed'}});await older;
  assert.equal(view.pacing.measurement.state,'completed');assert.deepEqual(view.pacing.measurement.result,result);assert.match(get('.pacing-status').textContent,/Completed/);assert.equal(get('.pacing-error').hidden,true);
});
