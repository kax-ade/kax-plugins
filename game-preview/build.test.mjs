import assert from 'node:assert/strict';
import {test} from 'node:test';
import {JSDOM} from 'jsdom';
import {BuildPreviewPanel} from './build.ts';
const id='12345678-1234-4234-8234-123456789abc';
const runId='22345678-1234-4234-8234-123456789abc';
const capture={revision:'a'.repeat(64),directory:'dist',entry:'index.html',files:2,bytes:100};
const run={id:runId,state:'running',capture,stale:false};
const status=state=>({id,state,output:{text:'<script>untrusted</script>',truncated:false},error:null,exitCode:state==='ready'?0:null,capture:state==='ready'?capture:null});
const deferred=()=>{let resolve;return {promise:new Promise(done=>resolve=done),resolve:value=>resolve(value)}};
const settle=()=>new Promise(done=>setImmediate(done));
function setup(t,handlers={}) {
 const dom=new JSDOM('<main><div class="preview-controls"></div></main>',{pretendToBeVisual:true});
 let eligible=true,source={directory:'dist',entry:'index.html'};const calls=[],published=[];
 const methods={'host.build':()=>({build:status('running')}),'host.build.poll':()=>({build:status('ready')}),'host.build.finish':()=>({run,native:'attaching'}),'host.build.cancel':()=>({cancelled:true}),'run.stop':()=>({run:{...run,state:'stopped'}}),...handlers};
 const panel=new BuildPreviewPanel(dom.window.document.querySelector('main'),{async call(method,params){calls.push({method,params});assert.ok(methods[method],method);return methods[method](params)},source:()=>source,eligible:()=>eligible,changed(){},publish:value=>published.push(value)});
 panel.setDisabled(false);t.after(()=>{panel.dispose();dom.window.close()});
 return {panel,calls,published,get:s=>panel.root.querySelector(s),disable:()=>{eligible=false},source:value=>{source=value},dom};
}
test('explicit build uses source only, waits for capture, and publishes the finished run once',async t=>{
 const f=setup(t);await f.panel.start();assert.equal(f.panel.busy,true);assert.equal(f.published.length,0);
 assert.deepEqual(f.calls[0],{method:'host.build',params:{directory:'dist',entry:'index.html'}});
 assert.equal(f.get('[data-build=cancel]').disabled,false);
 await new Promise(done=>setTimeout(done,1050));
 assert.equal(f.panel.busy,false);assert.deepEqual(f.published,[{run,native:'attaching'}]);
 assert.deepEqual(f.calls.find(c=>c.method==='host.build.finish').params,{});
 assert.equal(f.calls.filter(c=>c.method==='host.build').length,1);
});
test('cancelled pending approval never polls, publishes or stops an existing player',async t=>{
 const pending=deferred(),f=setup(t,{'host.build':()=>pending.promise});
 const work=f.panel.start();await f.panel.cancel();pending.resolve({build:status('ready')});await work;
 assert.equal(f.published.length,0);assert.equal(f.calls.some(c=>c.method==='host.build.finish'||c.method==='run.stop'),false);
 assert.deepEqual(f.calls.find(c=>c.method==='host.build.cancel').params,{});
});
test('late finish after cancellation stops its returned run and cannot publish playing UI',async t=>{
 const pending=deferred(),f=setup(t,{'host.build':()=>({build:status('ready')}),'host.build.finish':()=>pending.promise});
 const work=f.panel.start();await settle();await f.panel.cancel();pending.resolve({run,native:'attached'});await work;
 assert.equal(f.published.length,0);assert.ok(f.calls.some(c=>c.method==='run.stop'&&c.params.runId===runId));
 assert.match(f.get('.preview-build-message').textContent,/Cancellation requested/);
});
test('source change or lost eligibility cancels polling without automatic retry',async t=>{
 const f=setup(t);await f.panel.start();f.source({directory:'other',entry:'index.html'});
 await new Promise(done=>setTimeout(done,1050));assert.equal(f.panel.busy,false);
 assert.equal(f.calls.some(c=>c.method==='host.build.poll'),false);assert.equal(f.calls.filter(c=>c.method==='host.build').length,1);
});
test('failed diagnostics stay bounded plain text and preserve the current preview',async t=>{
 const build={...status('failed'),error:'Build failed',output:{text:'x'.repeat(70000)+'<img src=x onerror=alert(1)>',truncated:true}};
 const f=setup(t,{'host.build':()=>({build})});await f.panel.start();
 assert.equal(f.panel.busy,false);assert.equal(f.published.length,0);assert.equal(f.calls.some(c=>c.method==='run.stop'),false);
 assert.equal(f.get('.preview-build-output').textContent.length,65536);assert.equal(f.get('.preview-build-output img'),null);
 assert.equal(f.get('.preview-build-truncated').hidden,false);assert.match(f.get('.preview-build-truncated').textContent,/output truncated/);assert.match(f.get('.preview-build-message').textContent,/Build failed/);
});
test('unknown finish failure requests cancellation and never repeats build execution',async t=>{
 const f=setup(t,{'host.build':()=>({build:status('ready')}),'host.build.finish':()=>{throw Error('Completion unknown')}});
 await f.panel.start();assert.equal(f.panel.busy,false);assert.equal(f.published.length,0);
 assert.equal(f.calls.filter(c=>c.method==='host.build').length,1);assert.ok(f.calls.some(c=>c.method==='host.build.cancel'));
 assert.match(f.get('.preview-build-message').textContent,/publication completion is unknown.*previous preview may already have been replaced.*explicitly/);
 assert.doesNotMatch(f.get('.preview-build-message').textContent,/preview was kept/);
});
test('unsupported panel sends no build request',async t=>{
 const f=setup(t);f.panel.setDisabled(true);await f.panel.start();assert.equal(f.calls.length,0);
});

test('late prepare after an unannounced source change clears pending authority',async t=>{
 const pending=deferred(),f=setup(t,{'host.build':()=>pending.promise});
 const work=f.panel.start();f.source({directory:'changed',entry:'index.html'});pending.resolve({build:status('ready')});await work;
 assert.equal(f.panel.busy,false);assert.equal(f.published.length,0);assert.ok(f.calls.some(c=>c.method==='host.build.cancel'));
});
