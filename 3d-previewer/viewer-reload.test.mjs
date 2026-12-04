import { test } from 'node:test';
import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import { JSDOM } from 'jsdom';
const dom=new JSDOM('<body></body>');
globalThis.window=dom.window;
// Vite loads this stylesheet for the browser. The reload test only needs the viewer logic.
const evidenceStyles = new URL('../game-preview/evidence.css', import.meta.url).href;
const cssHook = registerHooks({
  load(url, context, nextLoad) {
    if (url === evidenceStyles) {
      return { format: 'module', source: '', shortCircuit: true };
    }
    return nextLoad(url, context);
  },
});
const { Viewer } = await import('./browser.ts').finally(() => cssHook.deregister());
// Exercise the actual list-refresh method with controlled transport/render boundaries.
function viewer(){const pending=[],selected=[],errors=[];const value=Object.assign(Object.create(Viewer.prototype),{reloadCounter:0,disposed:false,sceneBrowser:{host:{hidden:true}},refresh:{disabled:false},bridge:{call(){return new Promise((resolve,reject)=>pending.push({resolve,reject}));}},root:{classList:{toggle(){}},dataset:{}},note:{},strings:{},files:[],applyStrings(){},renderList(){},async select(file){selected.push(file.relative);},clearStage(){},fail(error){errors.push(error.message);}});return {value,pending,selected,errors};}
const list=path=>({files:[{relative:path}],strings:{}});
test('a newer action refresh supersedes an older ordinary refresh before selection',async()=>{const f=viewer(),old=f.value.reload(),next=f.value.reload('assets/new.glb',()=>true);f.pending[0].resolve(list('assets/old.glb'));await old;assert.deepEqual(f.selected,[]);assert.equal(f.value.refresh.disabled,true);f.pending[1].resolve(list('assets/new.glb'));await next;assert.deepEqual(f.selected,['assets/new.glb']);assert.equal(f.value.refresh.disabled,false);});
test('stale reload errors cannot affect a newer operation, inactive scene or closed viewer',async()=>{for(const invalidate of [f=>{f.value.reloadCounter++;},f=>{f.value.sceneBrowser.host.hidden=false;},f=>{f.value.disposed=true;}]){const f=viewer(),pending=f.value.reload();invalidate(f);f.pending[0].reject(new Error('obsolete'));await pending;assert.deepEqual(f.errors,[]);}});
test('action refresh checks its source panel generation through response and failure',async()=>{for(const success of [true,false]){const f=viewer();let current=true;const pending=f.value.reload('assets/new.glb',()=>current);current=false;if(success)f.pending[0].resolve(list('assets/new.glb'));else f.pending[0].reject(new Error('obsolete'));await pending;assert.deepEqual(f.selected,[]);assert.deepEqual(f.errors,[]);}});

test('scene preview selection keeps the game model panel inactive',async()=>{const events=[];const value=Object.assign(Object.create(Viewer.prototype),{reloadCounter:0,refresh:{},sceneBrowser:{host:{hidden:false}},modelActions:{select(path){events.push(['select',path]);},deactivate(){events.push(['inactive']);}},root:{dataset:{}},strings:{loading:'Loading'},bridge:{async call(){throw new Error('stop before renderer');}},loadCounter:0,markSelected(){},clearStage(){},showStatus(){},fail(){}});await value.select({relative:'.cadre/scene-assets/preview.glb'});assert.deepEqual(events,[['inactive']]);});
