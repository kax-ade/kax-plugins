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

let render=async element=>{element.append(dom.window.document.createElement('canvas'));};
dom.window.__ModuleLoader__.load({id:'pbr-render',factory:()=>({renderFence:(...args)=>render(...args)})});
function renderingViewer(){globalThis.document=dom.window.document;globalThis.CustomEvent=dom.window.CustomEvent;const stage=document.createElement('main'),status=document.createElement('div');document.body.append(stage);stage.append(status);return Object.assign(Object.create(Viewer.prototype),{stage,status,root:{dataset:{}},frames:new Map(),sceneBrowser:{host:{hidden:true}},loadCounter:0,disposed:false});}
const model=token=>({token,file:{relative:'assets/hero.glb',kind:'glb'},modelPath:`/__cadre_pbr/${token}/preview.glb`,modelBytes:new Uint8Array([1,2,3]),resources:new Map(),cache:new Map(),totalBytes:3,preview:true});
test('a late renderer stays in its own disposed container and cannot overwrite a newer model',async()=>{
 const value=renderingViewer(),waiting=new Map(),cleaned=[];render=async(element,spec)=>{element._pbrCleanup=()=>cleaned.push(spec.model);await new Promise(resolve=>waiting.set(spec.model,resolve));element.append(document.createElement('canvas'));};let current=true;
 const old=value.renderModel(model('old'),()=>current);await Promise.resolve();current=false;const next=value.renderModel(model('next'),()=>true);await Promise.resolve();waiting.get('/__cadre_pbr/next/preview.glb')();await next;waiting.get('/__cadre_pbr/old/preview.glb')();assert.equal(await old,false);assert.equal(value.active.token,'next');assert.equal(value.stage.querySelectorAll('canvas').length,1);assert.ok(cleaned.includes('/__cadre_pbr/old/preview.glb'));value.clearStage();assert.equal(value.frames.size,0);
});
test('in-memory frames expose only their exact bytes and never authorize workspace resource fetches',async()=>{
 const value=renderingViewer(),asset=model('preview');value.frames.set(asset.token,{model:asset,current:()=>true});const answer=await value.fetch(asset.modelPath);assert.deepEqual(new Uint8Array(await answer.arrayBuffer()),asset.modelBytes);await assert.rejects(value.fetch('/__cadre_pbr/preview/hidden.png'),/cannot read workspace/);await assert.rejects(value.fetch('/__cadre_pbr/other/preview.glb'),/refused/);value.frames.get(asset.token).current=()=>false;await assert.rejects(value.fetch(asset.modelPath),/refused/);
});
test('clear/dispose while rendering removes pending ownership and late canvas resources',async()=>{
 const value=renderingViewer();let release,cleaned=0,current=true;render=async element=>{await new Promise(resolve=>{release=resolve;});element._pbrCleanup=()=>{cleaned++;};element.append(document.createElement('canvas'));};const pending=value.renderModel(model('late'),()=>current);await Promise.resolve();current=false;value.clearStage();release();await pending;assert.equal(value.stage.querySelector('canvas'),null);assert.equal(cleaned,1);assert.equal(value.frames.size,0);
});

test('only the committed renderer owns scene selection, thumbnails and nonbubbling pointer events',async()=>{
 const value=renderingViewer(),selected=[],events=[],elements=[];
 value.stage.addEventListener('pbr-object-select',event=>events.push(event.detail));
 render=async(element,spec)=>{elements.push(element);element._pbrSelect=(paths,isolate)=>selected.push([spec.model,paths,isolate]);element._pbrThumbnail=paths=>spec.model+paths.join();element.append(document.createElement('canvas'));};
 let current=true;await value.renderModel(model('first'),()=>current);
 value.stage._pbrSelect(['Tree'],true);assert.deepEqual(selected,[['/__cadre_pbr/first/preview.glb',['Tree'],true]]);assert.equal(value.stage._pbrThumbnail(['Tree']),'/__cadre_pbr/first/preview.glbTree');
 elements[0].dispatchEvent(new CustomEvent('pbr-object-select',{detail:{path:'Tree',additive:false}}));assert.equal(events.length,1);
 current=false;await value.renderModel(model('second'),()=>true);
 elements[0].dispatchEvent(new CustomEvent('pbr-object-select',{detail:{path:'stale'}}));assert.equal(events.length,1);
 elements[1].dispatchEvent(new CustomEvent('pbr-object-select',{detail:{path:'current'}}));assert.equal(events.length,2);
 value.stage._pbrSelect(['Rock'],false);assert.equal(selected.at(-1)[0],'/__cadre_pbr/second/preview.glb');
 value.clearStage();assert.equal(value.stage._pbrSelect,undefined);assert.equal(value.stage._pbrThumbnail,undefined);
 elements[1].dispatchEvent(new CustomEvent('pbr-object-select',{detail:{path:'disposed'}}));assert.equal(events.length,2);
});

test('an empty refresh invalidates an actual outstanding model read and deactivates its action panel',async()=>{
 const {fixtureModel}=await import('../game-design/model-test-fixture.mjs');const value=renderingViewer();let resolve,deactivated=0;
 Object.assign(value,{reloadCounter:0,refresh:{},modelActions:{select(){},deactivate(){deactivated++;}},strings:{loading:'Loading'},markSelected(){},applyStrings(){},renderList(){},root:{dataset:{},classList:{toggle(){}}},note:{},files:[],bridge:{async call(method){if(method==='pbr.read')return new Promise(done=>{resolve=done;});return {files:[],strings:{}};}}});
 const pending=value.select({relative:'assets/hero.glb',kind:'glb'});await Promise.resolve();await value.reload();assert.equal(value.selected,undefined);assert.equal(deactivated,1);const bytes=fixtureModel();resolve({bytes:bytes.buffer.slice(bytes.byteOffset,bytes.byteOffset+bytes.byteLength)});assert.equal(await pending,false);assert.equal(value.frames.size,0);assert.equal(value.stage.querySelector('canvas'),null);
});

test('selecting FBX only opens intake and never sends raw source bytes to the main-thread renderer',async()=>{
 const events=[];const value=Object.assign(Object.create(Viewer.prototype),{reloadCounter:0,refresh:{},sceneBrowser:{host:{hidden:true}},modelActions:{select(path){events.push(['select',path]);}},root:{dataset:{}},bridge:{async call(){events.push(['read']);throw new Error('raw source must not be read');}},loadCounter:0,markSelected(){},clearStage(){},showStatus(text){events.push(['status',text]);},fail(){events.push(['failed']);},report(){}});
 assert.equal(await value.select({relative:'assets/person.fbx',kind:'fbx'}),true);
 assert.deepEqual(events.map(event=>event[0]),['select','status']);assert.match(events[1][1],/Convert and preview FBX/);
});
