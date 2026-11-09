import { test } from 'node:test';
import assert from 'node:assert/strict';
import { JSDOM } from 'jsdom';
import { ModelActions } from './model-actions.ts';

const settle = () => new Promise(resolve => setTimeout(resolve,0));
const version = 'a'.repeat(64), output = 'b'.repeat(64), path = `assets/imported/models/${output}.glb`;
function fixture(t, converter = async () => new Uint8Array(24)) {
  const dom = new JSDOM('<body></body>'); globalThis.document = dom.window.document;
  const calls = [], previews = [], shown = [], imports = [];
  let handler = async method => method === 'model.fbx.history' ? {ok:true,value:{gameId:'game',imports:[...imports],truncated:false}} : {ok:true,value:{gameId:'game',path:'assets/person.fbx',sourceVersion:version,size:64,resources:[]},bytes:new ArrayBuffer(64)};
  let binary = async () => { imports.push({path,version:output,sourceVersion:version}); return {ok:true,value:{path,version:output,sourceVersion:version}}; };
  const view = new ModelActions({call:async (method,params) => { if (method === 'blender.program.discover') return {ok:true,value:{selected:null,revision:null,candidates:[]}}; calls.push({method,params}); return handler(method,params); },callBinary:async (method,bytes,params) => { calls.push({method,params,bytes}); return binary(method,bytes,params); }},async value => { shown.push(value); },async (bytes,current) => { if (current()) previews.push(bytes); },converter);
  document.body.append(view.host); t.after(() => { view.dispose(); dom.window.close(); });
  const button = text => { const button = [...view.host.querySelectorAll('button')].find(button => button.textContent === text); assert.ok(button,text); return button; };
  return {view,calls,previews,shown,button,set handler(value) { handler = value; },set binary(value) { binary = value; }};
}
test('selecting FBX reads retained receipts only; conversion previews before an explicit separate import',async t => {
  const f = fixture(t); await f.view.select('assets/person.fbx');
  assert.deepEqual(f.calls.map(call => call.method),['model.fbx.history']);
  assert.equal(f.previews.length,0); assert.equal(f.view.host.textContent.includes('Import separate GLB'),false);
  f.button('Convert and preview FBX').click(); await settle();
  assert.equal(f.previews.length,1); assert.equal(f.calls.some(call => call.method === 'model.fbx.import'),false);
  f.button('Import separate GLB').click(); await settle();
  const imported = f.calls.find(call => call.method === 'model.fbx.import');
  assert.equal(imported.bytes.length,24); assert.deepEqual(imported.params,{path:'assets/person.fbx',expectedGameId:'game',expectedSourceVersion:version,expectedResources:[],converterVersion:'cadre-three-0.185.1-v1',size:24});
  assert.deepEqual(f.shown,[]); f.button('Open imported GLB for offline actions').click(); await settle(); assert.deepEqual(f.shown,[path]);
});
test('changing selection cancels conversion and ignores its late bytes',async t => {
  let complete, signal;
  const f = fixture(t,async (_snapshot,_bytes,abort) => { signal = abort; return new Promise(resolve => { complete = resolve; }); });
  await f.view.select('assets/person.fbx'); f.button('Convert and preview FBX').click(); await settle();
  await f.view.select('notes.txt'); assert.equal(signal.aborted,true); complete(new Uint8Array(24)); await settle();
  assert.equal(f.previews.length,0); assert.equal(f.view.host.hidden,true); assert.equal(f.calls.some(call => call.method === 'model.fbx.import'),false);
});
test('a completed import after navigation remains discoverable on returning to the source',async t => {
  const f = fixture(t); let finish;
  f.binary = async () => new Promise(resolve => { finish = resolve; });
  await f.view.select('assets/person.fbx'); f.button('Convert and preview FBX').click(); await settle(); f.button('Import separate GLB').click();
  await f.view.select('notes.txt'); finish({ok:true,value:{path,version:output,sourceVersion:version}}); await settle(); assert.deepEqual(f.shown,[]);
  f.handler = async () => ({ok:true,value:{gameId:'game',imports:[{path,version:output,sourceVersion:version}],truncated:false}});
  await f.view.select('assets/person.fbx'); assert.match(f.view.host.textContent,/Retained import/); f.button('Open retained converted GLB').click(); await settle(); assert.deepEqual(f.shown,[path]);
});
test('failed stale import and failed retained receipt refresh clear old actionable results',async t => {
  const f = fixture(t); await f.view.select('assets/person.fbx'); f.button('Convert and preview FBX').click(); await settle();
  f.binary = async () => ({ok:false,error:{message:'The source changed.'}}); f.button('Import separate GLB').click(); await settle();
  assert.match(f.view.host.textContent,/source changed/); assert.equal(f.view.host.textContent.includes('Import separate GLB'),false);
  f.handler = async () => ({ok:false,error:{message:'Receipt changed.'}}); await f.view.select('assets/person.fbx');
  assert.match(f.view.host.textContent,/Receipt changed/); assert.equal(f.view.host.textContent.includes('Open retained converted GLB'),false);
});
