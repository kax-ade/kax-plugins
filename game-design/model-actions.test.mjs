import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, symlinkSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { ModelActionsStore } from './model-actions.mjs';
import { encodeModel, parseModel, inspectModel, transferActions } from './model-glb.mjs';
import { fixtureModel } from './model-test-fixture.mjs';

function change(bytes,fn){const model=parseModel(bytes);fn(model.document,model.bin);return encodeModel(model.document,model.bin);}
test('adding a linear action preserves a valid existing cubic animation',()=>{
 const {document,bin}=parseModel(fixtureModel(true)),expanded=Buffer.alloc(104);bin.copy(expanded,0,0,8);
 // Two cubic keyframes, each with input tangent, quaternion value, output tangent.
 expanded.writeFloatLE(1,8+7*4);expanded.writeFloatLE(1,8+19*4);
 document.bufferViews[1].byteLength=96;document.accessors[1].count=6;
 document.animations[0].name='Retained cubic';document.animations[0].samplers[0].interpolation='CUBICSPLINE';
 const target=encodeModel(document,expanded),result=parseModel(transferActions(target,fixtureModel(true),[0],{0:0,1:1}));
 assert.deepEqual(result.document.animations[0],document.animations[0]);assert.equal(result.document.animations.length,2);
});
test('preserved times support long animations and implicit zero accessors within the model budget',()=>{
 for(const count of [1,20001]){
  const {document}=parseModel(fixtureModel(true)),bin=Buffer.alloc(count*20);
  for(let index=0;index<count;index++){bin.writeFloatLE(index/30,index*4);bin.writeFloatLE(1,count*4+index*16+12);}
  document.animations[0].name='Retained animation';document.accessors[0].count=count;document.accessors[1].count=count;
  document.bufferViews=[{buffer:0,byteOffset:0,byteLength:count*4},{buffer:0,byteOffset:count*4,byteLength:count*16}];
  if(count===1){delete document.accessors[0].bufferView;document.accessors[0].max=[0];}
  const target=encodeModel(document,bin),result=parseModel(transferActions(target,fixtureModel(true),[0],{0:0,1:1}));
  assert.equal(result.document.animations.length,2);assert.equal(result.document.accessors[0].count,count);
 }
});
test('matrix columns may omit unused trailing padding in the last element',()=>{
 const {document}=parseModel(fixtureModel());document.bufferViews=[{buffer:0,byteOffset:0,byteLength:11}];document.accessors=[{bufferView:0,componentType:5121,type:'MAT3',count:1}];
 assert.doesNotThrow(()=>parseModel(encodeModel(document,Buffer.alloc(11))));
 document.bufferViews[0].byteLength=10;assert.throws(()=>parseModel(encodeModel(document,Buffer.alloc(11))),/escapes/);
});
test('duplicate empty BIN chunks are refused',()=>{const first=encodeModel({asset:{version:'2.0'},nodes:[],buffers:[{byteLength:0}]},Buffer.alloc(0)),second=Buffer.alloc(8);second.writeUInt32LE(0x004e4942,4);const bytes=Buffer.concat([first,second]);bytes.writeUInt32LE(bytes.length,8);assert.throws(()=>parseModel(bytes),/duplicate GLB/);});
function project(t){const root=mkdtempSync(join(tmpdir(),'cadre-model-actions-'));t.after(()=>rmSync(root,{recursive:true,force:true}));mkdirSync(join(root,'assets'));mkdirSync(join(root,'data'));writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({version:1,id:'game',title:'Game',engine:'web',notes:'NOTES.md',references:[]}));writeFileSync(join(root,'assets/hero.glb'),fixtureModel());writeFileSync(join(root,'assets/actions.glb'),fixtureModel(true));writeFileSync(join(root,'data/things.json'),JSON.stringify({version:1,custom:42,things:[{id:'hero',kind:'model',look:{file:'assets/hero.glb',rig:'keep'},unknown:7}]}));return {root,store:new ModelActionsStore(root)};}
function proposal(store){const read=store.readModel({path:'assets/hero.glb',source:'assets/actions.glb'});return {expectedGameId:read.gameId,path:read.path,expectedVersion:read.version,source:read.source.path,expectedSourceVersion:read.source.version,expectedThingsVersion:read.thingsVersion,thing:'hero',clips:[0],mapping:read.suggestedMapping};}
test('history byte quota refuses before publishing an output or changing a thing',t=>{const {root,store}=project(t),request=proposal(store);mkdirSync(join(root,'.cadre'));const history=JSON.stringify({version:1,entries:[],unknown:'x'.repeat(261900)});writeFileSync(join(root,'.cadre/model-action-versions.json'),history);assert.throws(()=>store.applyModel(request,true),/history exceeds/);assert.equal(readFileSync(join(root,'.cadre/model-action-versions.json'),'utf8'),history);assert.equal(existsSync(join(root,'assets/imported')),false);assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look.file,'assets/hero.glb');});
test('an unmapped source joint parent cannot become an unrelated target root',()=>{const source=change(fixtureModel(true),doc=>{doc.nodes[0].translation=[10,0,0];}),target=change(fixtureModel(),doc=>{doc.nodes[0].children=[];});assert.throws(()=>transferActions(target,source,[0],{1:1}),/hierarchy differs/);});
test('conflicting model fields are refused during apply and rollback without losing either',t=>{const {root,store}=project(t),path=join(root,'data/things.json'),data=JSON.parse(readFileSync(path));data.things[0].file='assets/hero.glb';data.things[0].look.file='assets/actions.glb';writeFileSync(path,JSON.stringify(data));const before=readFileSync(path);assert.throws(()=>store.applyModel(proposal(store),true),/Conflicting file bindings/);assert.deepEqual(readFileSync(path),before);data.things[0].look.file='assets/hero.glb';writeFileSync(path,JSON.stringify(data));const result=store.applyModel(proposal(store),true),bound=JSON.parse(readFileSync(path));bound.things[0].look.file='assets/actions.glb';writeFileSync(path,JSON.stringify(bound));const changed=readFileSync(path);assert.throws(()=>store.rollbackModel({expectedGameId:'game',id:result.id,expectedThingsVersion:store.source(root,'things').file.version},true),/Conflicting file bindings/);assert.deepEqual(readFileSync(path),changed);});
test('receipt finalization cannot accept an intervening external history edit as its CAS baseline',t=>{const {root,store}=project(t),request=proposal(store),replace=store.replace.bind(store),path=join(root,'.cadre/model-action-versions.json');store.replace=(root,before,bytes)=>{replace(root,before,bytes);if(before.path==='data/things.json'){const data=JSON.parse(readFileSync(path));data.external='keep';writeFileSync(path,JSON.stringify(data));}};assert.throws(()=>store.applyModel(request,true),/changed on disk/);const history=JSON.parse(readFileSync(path));assert.equal(history.external,'keep');assert.equal(history.entries[0].status,'prepared');assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look.file,history.entries[0].after);});
test('same-rest action transfer rewrites node/accessor references while preserving target bytes/material metadata',()=>{
 const target=fixtureModel(),source=fixtureModel(true),out=transferActions(target,source,[0],{0:0,1:1}),parsed=parseModel(out);assert.deepEqual(parsed.document.asset.extras,{keep:true});assert.equal(parsed.document.animations[0].name,'Wave');assert.equal(parsed.document.animations[0].channels[0].target.node,1);assert.ok(parsed.document.animations[0].samplers[0].input>=2);assert.deepEqual(parsed.bin.subarray(0,40),parseModel(target).bin.subarray(0,40));const output=parsed.document.accessors[parsed.document.animations[0].samplers[0].output],view=parsed.document.bufferViews[output.bufferView];assert.ok(Math.abs(parsed.bin.readFloatLE(view.byteOffset+20)-Math.SQRT1_2)<1e-6);assert.deepEqual(inspectModel(out).clips.map(c=>c.name),['Wave']);
});
test('mapping supports different node indices and names when explicit rest/hierarchy match',()=>{
 const source=change(fixtureModel(true),doc=>{doc.nodes[0].name='OtherHips';doc.nodes[1].name='OtherHand';});assert.equal(inspectModel(transferActions(fixtureModel(),source,[0],{0:0,1:1})).clips.length,1);
});
for(const [name,mutate,pattern] of [
 ['different rest',doc=>{doc.nodes[1].translation=[1,1,0];},/rest transforms/],
 ['non-finite output',(_doc,bin)=>bin.writeFloatLE(Infinity,8),/finite/],
 ['sparse animation',doc=>{doc.accessors[1].sparse={count:1};},/non-sparse/],
 ['accessor escape',doc=>{doc.accessors[1].byteOffset=40;},/escapes/],
 ['cubic interpolation',doc=>{doc.animations[0].samplers[0].interpolation='CUBICSPLINE';},/preserved animation sampler shape/],
 ['duplicate time',(_doc,bin)=>bin.writeFloatLE(0,4),/times/],
 ['non-unit rotation',(_doc,bin)=>bin.writeFloatLE(8,8),/unit/],
 ['non-unit rest rotation',doc=>{doc.nodes[0].rotation=[0,0,0,2];},/finite TRS/],
 ['duplicate channel',doc=>{doc.animations[0].channels.push({...doc.animations[0].channels[0]});},/Duplicate animation/],
 ['external image',doc=>{doc.images=[{uri:'https://example.invalid/a.png'}];},/External/],
 ['required decoder',doc=>{doc.extensionsRequired=['KHR_draco_mesh_compression'];},/decoder/],
 ['cyclic hierarchy',doc=>{doc.nodes[1].children=[0];},/Cyclic/],
])test(`refuses ${name} without modifying target`,()=>{const target=fixtureModel(),copy=Buffer.from(target),source=change(fixtureModel(true),mutate);assert.throws(()=>transferActions(target,source,[0],{0:0,1:1}),pattern);assert.deepEqual(target,copy);});
test('unmapped channels, duplicate clip names and duplicate destinations are refused',()=>{assert.throws(()=>transferActions(fixtureModel(),fixtureModel(true),[0],{0:0}),/mapping/);assert.throws(()=>transferActions(fixtureModel(true),fixtureModel(true),[0],{0:0,1:1}),/already exists/);assert.throws(()=>transferActions(fixtureModel(),fixtureModel(true),[0],{0:0,1:0}),/unique/);});
test('immutable model version binds exact thing; rollback preserves both files and unknown fields',t=>{
 const {root,store}=project(t),request=proposal(store),source=readFileSync(join(root,request.path)),result=store.applyModel(request,true);assert.equal(result.status,'applied');assert.deepEqual(readFileSync(join(root,request.path)),source);let things=JSON.parse(readFileSync(join(root,'data/things.json')));assert.equal(things.custom,42);assert.equal(things.things[0].unknown,7);assert.equal(things.things[0].look.rig,'keep');assert.equal(things.things[0].look.file,result.path);const latest=store.readModel({path:result.path});assert.equal(latest.history[0].id,result.id);store.rollbackModel({expectedGameId:'game',id:result.id,expectedThingsVersion:latest.thingsVersion},true);things=JSON.parse(readFileSync(join(root,'data/things.json')));assert.equal(things.things[0].look.file,'assets/hero.glb');assert.equal(inspectModel(readFileSync(join(root,result.path))).clips.length,1);
});
test('stale source, target, thing catalogue, game and read-only calls leave thing unchanged',t=>{
 const {root,store}=project(t),request=proposal(store),before=readFileSync(join(root,'data/things.json'));
 for(const patch of [{expectedSourceVersion:'old'},{expectedVersion:'old'},{expectedThingsVersion:'old'},{expectedGameId:'another'}])assert.throws(()=>store.applyModel({...request,...patch},true),/changed|identity/);
 assert.throws(()=>store.applyModel(request,false),/read-only/);assert.deepEqual(readFileSync(join(root,'data/things.json')),before);
});
test('Final and rebound things cannot be changed or rolled back',t=>{
 const {root,store}=project(t),p=join(root,'data/things.json'),data=JSON.parse(readFileSync(p));data.things[0].final=true;writeFileSync(p,JSON.stringify(data));assert.throws(()=>store.applyModel(proposal(store),true),/non-Final/);data.things[0].final=false;writeFileSync(p,JSON.stringify(data));const result=store.applyModel(proposal(store),true);data.things[0].look.file='assets/actions.glb';writeFileSync(p,JSON.stringify(data));assert.throws(()=>store.rollbackModel({expectedGameId:'game',id:result.id,expectedThingsVersion:store.source(root,'things').file.version},true),/no longer/);
});
test('a prepared receipt survives failure publishing thing custody and is never auto-applied',t=>{
 const {root,store}=project(t),request=proposal(store),original=store.replace.bind(store);store.replace=(root,before,bytes)=>{if(before.path==='data/things.json')throw new Error('simulated CAS conflict');return original(root,before,bytes);};assert.throws(()=>store.applyModel(request,true),/CAS/);const history=store.readModel({path:'assets/hero.glb'}).history;assert.equal(history[0].status,'prepared');assert.ok(readFileSync(join(root,history[0].after)).length);assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look.file,'assets/hero.glb');assert.throws(()=>store.rollbackModel({expectedGameId:'game',id:history[0].id},true),/Prepared/);
});
test('explicit rollback retry reconciles a receipt after its binding was already restored',t=>{const {root,store}=project(t),result=store.applyModel(proposal(store),true),replace=store.replace.bind(store);store.replace=(root,before,bytes)=>{if(before.path==='.cadre/model-action-versions.json')throw new Error('simulated receipt failure');return replace(root,before,bytes);};assert.throws(()=>store.rollbackModel({expectedGameId:'game',id:result.id,expectedThingsVersion:store.source(root,'things').file.version},true),/receipt failure/);assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look.file,'assets/hero.glb');assert.equal(store.readModel({path:'assets/hero.glb'}).history[0].status,'applied');store.replace=replace;store.rollbackModel({expectedGameId:'game',id:result.id,expectedThingsVersion:store.source(root,'things').file.version},true);assert.equal(store.readModel({path:'assets/hero.glb'}).history[0].status,'rolled-back');assert.ok(readFileSync(join(root,result.path)).length);});
test('linked and outside paths are rejected before file reads',t=>{const {root,store}=project(t);symlinkSync(join(root,'assets/actions.glb'),join(root,'assets/link.glb'));for(const path of ['../hero.glb','references/hero.glb','assets/link.glb'])assert.throws(()=>store.readModel({path}),/Choose|Linked/);});
function replacement(store,root){const request=proposal(store);mkdirSync(join(root,'assets/imported'),{recursive:true});writeFileSync(join(root,'assets/imported/edited.glb'),fixtureModel(true));const imported=store.model(root,'assets/imported/edited.glb');return {...request,source:imported.path,expectedSourceVersion:imported.version};}
test('saved Blender replacement retains immutable before/after and supports checked rollback',t=>{
 const {root,store}=project(t),request=replacement(store,root),before=readFileSync(join(root,request.path)),out=store.replaceModel(request,true);assert.equal(out.status,'applied');assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look.file,out.path);assert.deepEqual(readFileSync(join(root,request.path)),before);assert.deepEqual(readFileSync(join(root,out.path)),readFileSync(join(root,request.source)));const history=store.history(root).data.entries[0];assert.equal(history.operation,'blender-edit');assert.equal(history.source,request.source);assert.equal(store.readModel({path:request.path}).history[0].originalPath,request.path);store.rollbackModel({expectedGameId:'game',id:out.id,expectedThingsVersion:store.source(root,'things').file.version},true);assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look.file,history.before);assert.deepEqual(readFileSync(join(root,history.before)),before);
});
test('saved replacement rejects stale catalogue/source/target, another game, read-only and Final',t=>{
 const {root,store}=project(t),request=replacement(store,root),path=join(root,'data/things.json'),before=readFileSync(path);for(const key of ['expectedGameId','expectedVersion','expectedSourceVersion','expectedThingsVersion'])assert.throws(()=>store.replaceModel({...request,[key]:'changed'},true),/changed|identity/);assert.throws(()=>store.replaceModel(request,false),/read-only/);assert.deepEqual(readFileSync(path),before);const data=JSON.parse(before);data.things[0].final=true;writeFileSync(path,JSON.stringify(data));assert.throws(()=>store.replaceModel({...request,expectedThingsVersion:store.source(root,'things').file.version},true),/non-Final/);assert.equal(JSON.parse(readFileSync(path)).things[0].look.file,request.path);assert.ok(existsSync(join(root,request.source)));
});
test('replacement failure after immutable output leaves prepared evidence and never retries binding',t=>{
 const {root,store}=project(t),request=replacement(store,root),replace=store.replace.bind(store);store.replace=(root,before,bytes)=>{if(before.path==='data/things.json')throw new Error('concurrent catalogue edit');return replace(root,before,bytes);};assert.throws(()=>store.replaceModel(request,true),/concurrent/);const history=store.history(root).data.entries[0];assert.equal(history.status,'prepared');assert.equal(history.source,request.source);assert.ok(existsSync(join(root,history.after)));assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look.file,request.path);
});
test('replacement rollback retains original bytes even if the original public file is later removed',t=>{
 const {root,store}=project(t),request=replacement(store,root),original=readFileSync(join(root,request.path)),out=store.replaceModel(request,true);rmSync(join(root,request.path));const restored=store.rollbackModel({expectedGameId:'game',id:out.id,expectedThingsVersion:store.source(root,'things').file.version},true);assert.deepEqual(readFileSync(join(root,restored.path)),original);assert.ok(existsSync(join(root,out.path)));
});

test('an unchanged replacement retains one content-addressed version and remains reversible',t=>{
 const {root,store}=project(t),request=replacement(store,root);writeFileSync(join(root,request.source),readFileSync(join(root,request.path)));request.expectedSourceVersion=store.model(root,request.source).version;const out=store.replaceModel(request,true);const history=store.history(root).data.entries[0];assert.equal(history.before,history.after);store.rollbackModel({expectedGameId:'game',id:out.id,expectedThingsVersion:store.source(root,'things').file.version},true);assert.equal(store.history(root).data.entries[0].status,'rolled-back');
});
test('Blender replacement durably records the exact native export and binding intent',t=>{
 const {root,store}=project(t),request=replacement(store,root),blenderResultId='11111111-1111-4111-8111-111111111111',blenderIntentId='22222222-2222-4222-8222-222222222222';
 assert.throws(()=>store.replaceModel({...request,blenderResultId},true),/supplied together/);assert.equal(store.history(root).data.entries.length,0);
 store.replaceModel({...request,blenderResultId,blenderIntentId},true);const entry=store.history(root).data.entries[0];assert.equal(entry.blenderResultId,blenderResultId);assert.equal(entry.blenderIntentId,blenderIntentId);assert.equal(entry.status,'applied');
});
