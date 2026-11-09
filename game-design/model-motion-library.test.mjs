import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { motionLibrary, readMotionLibrary, libraryRig, libraryMapping, listLibrary, applyLibrary } from './model-motion-library.mjs';
import { encodeModel, parseModel, floats } from './model-glb.mjs';
import { multiplyTurns } from './model-retarget.mjs';
import { ModelActionsStore } from './model-actions.mjs';
const asBytes=rig=>encodeModel(rig.document,rig.bin);
const root=()=>{const rig=libraryRig();return {rig,bytes:asBytes(rig),mapping:libraryMapping(rig),version:motionLibrary().version};};
function rotation(bytes,node){const model=parseModel(bytes),animation=model.document.animations.at(-1),channel=animation.channels.find(c=>c.target.node===node&&c.target.path==='rotation');return channel?floats(model,animation.samplers[channel.sampler].output,'VEC4').values:null;}
function project(t){const directory=mkdtempSync(join(tmpdir(),'cadre-offline-actions-'));t.after(()=>rmSync(directory,{recursive:true,force:true}));mkdirSync(join(directory,'assets'));mkdirSync(join(directory,'data'));writeFileSync(join(directory,'.cadre-game.json'),JSON.stringify({version:1,id:'model-game',title:'Models',engine:'web',notes:'NOTES.md',references:[]}));const source=root();writeFileSync(join(directory,'assets/hero.glb'),source.bytes);writeFileSync(join(directory,'data/things.json'),JSON.stringify({version:1,things:[{id:'hero',kind:'model',look:{file:'assets/hero.glb'},unknown:'keep'}]}));const store=new ModelActionsStore(directory),info=store.readModel({path:'assets/hero.glb'});return {directory,store,request:{mode:'library',path:info.path,expectedGameId:info.gameId,expectedVersion:info.version,expectedThingsVersion:info.thingsVersion,thing:'hero',expectedLibraryVersion:source.version,actions:['ual1-back-flip'],mapping:source.mapping,rootMotionScale:1}};}

test('complete252-motion inventory, all52bones, hash and contiguous numeric frames are present',()=>{
 const library=motionLibrary(),inventory=listLibrary();assert.equal(library.index.actions.length,252);assert.equal(library.index.bones.length,52);assert.equal(inventory.total,252);assert.equal(library.tracks.length,5007600);assert.equal(inventory.license,'CC0-1.0');
 const all=[];for(let offset=0;offset!==null;){const page=listLibrary('',offset);all.push(...page.actions.map(row=>row.id));offset=page.next;}assert.equal(new Set(all).size,252);
 const changed=Buffer.from(library.tracks);changed[0]^=1;assert.throws(()=>readMotionLibrary(readFileSync(new URL('./motions/index.json',import.meta.url)),changed),/incomplete or changed/);
});
test('search recognizes independently authored English/Chinese/Japanese and paginates without dropping actions',()=>{
 assert.ok(listLibrary('walk').matched>10);assert.ok(listLibrary('跑').actions.some(row=>/Jog|Sprint|Run/.test(row.clip)));assert.ok(listLibrary('弓').actions.every(row=>row.clip.startsWith('Bow')));assert.ok(listLibrary('ダンス').actions.some(row=>row.clip==='Dance_Loop'));assert.equal(listLibrary('not-a-motion').matched,0);assert.throws(()=>listLibrary('x'.repeat(161)),/bounded/);
});
test('canonical and exporter aliases map uniquely; ambiguous bone names are left for review',()=>{
 const {rig}=root();assert.equal(Object.keys(libraryMapping(rig)).length,52);
 rig.document.nodes[8].name='mixamorig:LeftForeArm';rig.document.nodes[9].name='J_Bip_L_Hand';rig.document.nodes[14].name='thigh_l';rig.document.nodes[25].name='L_Index1';
 const map=libraryMapping(rig);assert.equal(map[8],8);assert.equal(map[9],9);assert.equal(map[14],14);assert.equal(map[25],25);
 rig.document.nodes[8].name='HandL';assert.equal(libraryMapping(rig)[9],undefined);
});
test('all mapped body/finger rotations are baked while geometry and original target stay intact',()=>{
 const {bytes,mapping,version}=root(),result=applyLibrary(bytes,['ual1-back-flip'],mapping,version),parsed=parseModel(result);
 assert.equal(parsed.document.animations[0].channels.length,53);assert.equal(parsed.document.animations[0].name,'ual1-back-flip');assert.deepEqual(parsed.document.nodes,parseModel(bytes).document.nodes);assert.equal(parseModel(bytes).document.animations,undefined);assert.ok(rotation(result,25).some(value=>Math.abs(value)>.1));
});
test('a palm rotated60degrees keeps finger curl relative to its own palm',()=>{
 const {rig,bytes,mapping,version}=root(),reference=applyLibrary(bytes,['ual1-sword-attack'],mapping,version);
 const turn=[Math.sin(Math.PI/6),0,0,Math.cos(Math.PI/6)];
 for(const hand of [9,13])rig.document.nodes[hand].rotation=multiplyTurns(rig.document.nodes[hand].rotation,turn);
 const result=applyLibrary(asBytes(rig),['ual1-sword-attack'],mapping,version);
 // Geometric anatomical frames cancel the hand rest twist. Compare every local finger frame.
 for(const bone of [25,26,27,28,29,30,40,41,42,43,44,45]){
  const before=rotation(reference,bone),after=rotation(result,bone);assert.equal(after.length,before.length);
  for(let frame=0;frame<before.length;frame+=4){const dot=Math.abs(before.slice(frame,frame+4).reduce((sum,value,i)=>sum+value*after[frame+i],0));assert.ok(Math.abs(1-dot)<.002,`bone${bone} frame${frame/4}: ${dot}`);}
 }
});
test('an incomplete hand keeps all finger joints unanimated, instead of guessing missing fingers',()=>{
 const {bytes,mapping,version}=root();delete mapping[25];const result=applyLibrary(bytes,['ual1-back-flip'],mapping,version);
 for(let bone=22;bone<37;bone++)assert.equal(rotation(result,bone),null);
 assert.ok(rotation(result,40));
});
test('unknown/stale/duplicate library requests and incomplete humanoids refuse before publication',()=>{
 const {bytes,mapping,version}=root();assert.throws(()=>applyLibrary(bytes,['missing'],mapping,version),/current library/);assert.throws(()=>applyLibrary(bytes,['ual1-back-flip'],mapping,'old'),/library changed/);assert.throws(()=>applyLibrary(bytes,['ual1-back-flip','ual1-back-flip'],mapping,version),/different library/);delete mapping[9];assert.throws(()=>applyLibrary(bytes,['ual1-back-flip'],mapping,version),/humanoid library/);
});
test('preview is read-only, exact-source-bound and produces actual GLB animation bytes',t=>{
 const {directory,store,request}=project(t),before=readFileSync(join(directory,'data/things.json')),preview=store.previewModel(request);
 assert.equal(parseModel(Buffer.from(preview.base64,'base64')).document.animations[0].name,'ual1-back-flip');assert.equal(existsSync(join(directory,'assets/imported')),false);assert.equal(existsSync(join(directory,'.cadre')),false);assert.deepEqual(readFileSync(join(directory,'data/things.json')),before);assert.throws(()=>store.previewModel({...request,expectedVersion:'old'}),/changed/);
});
test('library apply retains immutable model and CAS thing, adds more clips and rolls binding back',t=>{
 const {directory,store,request}=project(t),before=readFileSync(join(directory,'assets/hero.glb')),result=store.applyModel(request,true);
 assert.deepEqual(readFileSync(join(directory,'assets/hero.glb')),before);let things=JSON.parse(readFileSync(join(directory,'data/things.json')));assert.equal(things.things[0].look.file,result.path);assert.equal(things.things[0].unknown,'keep');
 const info=store.readModel({path:result.path}),next=store.applyModel({...request,path:info.path,expectedVersion:info.version,expectedThingsVersion:info.thingsVersion,actions:['ual1-celebration']},true);assert.equal(parseModel(readFileSync(join(directory,next.path))).document.animations.length,2);
 store.rollbackModel({expectedGameId:request.expectedGameId,id:next.id,expectedThingsVersion:store.readModel({path:next.path}).thingsVersion},true);things=JSON.parse(readFileSync(join(directory,'data/things.json')));assert.equal(things.things[0].look.file,result.path);
});
test('separate-asset application leaves things unchanged and never offers a false binding rollback',t=>{
 const {directory,store,request}=project(t),before=readFileSync(join(directory,'data/things.json')),result=store.applyModel({...request,thing:'',keepSeparate:true},true);assert.deepEqual(readFileSync(join(directory,'data/things.json')),before);assert.ok(readFileSync(join(directory,result.path)));assert.throws(()=>store.rollbackModel({expectedGameId:request.expectedGameId,id:result.id,expectedThingsVersion:request.expectedThingsVersion},true),/separate asset/);
});
test('read-only, Final, stale and conflicting requests cannot publish a model version',t=>{
 const {directory,store,request}=project(t);assert.throws(()=>store.applyModel(request,false),/read-only/);for(const patch of [{expectedGameId:'wrong'},{expectedVersion:'old'},{expectedLibraryVersion:'old'},{expectedThingsVersion:'old'},{mode:'unknown'},{keepSeparate:true}])assert.throws(()=>store.applyModel({...request,...patch},true));assert.equal(existsSync(join(directory,'assets/imported')),false);
 const data=JSON.parse(readFileSync(join(directory,'data/things.json')));data.things[0].final=true;writeFileSync(join(directory,'data/things.json'),JSON.stringify(data));const info=store.readModel({path:request.path});assert.throws(()=>store.applyModel({...request,expectedThingsVersion:info.thingsVersion},true),/non-Final/);assert.equal(existsSync(join(directory,'assets/imported')),false);
});

test('an incomplete mapped hand retains correct wrist motion on the identical rest skeleton',()=>{
 const {bytes,mapping,version}=root(),full=applyLibrary(bytes,['ual1-sword-attack'],mapping,version);delete mapping[25];
 const partial=applyLibrary(bytes,['ual1-sword-attack'],mapping,version),before=rotation(full,9),after=rotation(partial,9);
 for(let i=0;i<before.length;i+=4){const dot=Math.abs(before.slice(i,i+4).reduce((sum,value,j)=>sum+value*after[i+j],0));assert.ok(Math.abs(1-dot)<.0001,`wrist frame ${i/4}: ${dot}`);}
});
test('preserved target mesh and inverse-bind accessors cannot escape their views',()=>{
 const {rig,mapping,version}=root();rig.document.bufferViews=[{buffer:0,byteOffset:0,byteLength:16}];rig.document.accessors=[{bufferView:0,componentType:5126,type:'VEC3',count:2}];
 const invalid=encodeModel(rig.document,Buffer.alloc(16));assert.throws(()=>applyLibrary(invalid,['ual1-back-flip'],mapping,version),/accessor escapes/);
});

test('matrix column alignment includes accessor offsets within a correctly aligned view',()=>{
 const {rig}=root();rig.document.bufferViews=[{buffer:0,byteOffset:0,byteLength:12}];rig.document.accessors=[{bufferView:0,componentType:5121,type:'MAT2',count:1,byteOffset:1}];assert.throws(()=>parseModel(encodeModel(rig.document,Buffer.alloc(12))),/alignment/);
});

test('preserved accessors require valid boolean integer normalization',()=>{
 const {rig,mapping,version}=root();rig.document.bufferViews=[{buffer:0,byteOffset:0,byteLength:16}];
 for(const [componentType,normalized] of [[5126,true],[5125,true],[5121,1],[5123,'true']]){
  rig.document.accessors=[{bufferView:0,componentType,type:'SCALAR',count:1,normalized}];
  assert.throws(()=>applyLibrary(encodeModel(rig.document,Buffer.alloc(16)),['ual1-back-flip'],mapping,version),/normalization/);
 }
 for(const componentType of [5120,5121,5122,5123]){
  rig.document.accessors=[{bufferView:0,componentType,type:'SCALAR',count:1,normalized:true}];
  assert.doesNotThrow(()=>parseModel(encodeModel(rig.document,Buffer.alloc(16))));
 }
});

test('preserved animation references and shapes refuse before asset publication',t=>{
 const {directory,store,request}=project(t),base=parseModel(applyLibrary(root().bytes,['ual1-sword-attack'],request.mapping,request.expectedLibraryVersion));
 const mutations=[doc=>{doc.animations[0].samplers[0].input=9999;},doc=>{doc.animations[0].samplers[0].output=9999;},doc=>{doc.animations[0].channels[0].target.node=9999;},doc=>{doc.animations[0].channels[0].sampler=9999;},doc=>{doc.animations[0].channels[0].target.path='weights';},doc=>{doc.animations[0].samplers[0].interpolation='CUBICSPLINE';}];
 for(const mutate of mutations){
  const doc=structuredClone(base.document);mutate(doc);writeFileSync(join(directory,request.path),encodeModel(doc,base.bin));
  const expectedVersion=store.model(store.root(''),request.path).version;
  assert.throws(()=>store.applyModel({...request,expectedVersion},true),/preserved animation/);assert.equal(existsSync(join(directory,'assets/imported')),false);
 }
});

test('preserved skin, mesh and animation values refuse before asset publication',t=>{
 const {directory,store,request}=project(t),base=parseModel(applyLibrary(root().bytes,['ual1-sword-attack'],request.mapping,request.expectedLibraryVersion));
 const mutations=[
  doc=>{doc.skins[0].inverseBindMatrices=9999;},
  doc=>{doc.skins[0].inverseBindMatrices=0;},
  doc=>{doc.meshes=[{primitives:[{attributes:{POSITION:9999}}]}];},
  doc=>{doc.meshes=[{primitives:[{attributes:{POSITION:1},indices:9999}]}];},
  (doc,bin)=>{const accessor=doc.accessors[doc.animations[0].samplers[0].input],view=doc.bufferViews[accessor.bufferView];bin.writeFloatLE(-1,(view.byteOffset??0)+(accessor.byteOffset??0));},
  (doc,bin)=>{const accessor=doc.accessors[doc.animations[0].samplers[0].input],view=doc.bufferViews[accessor.bufferView];bin.writeFloatLE(0,(view.byteOffset??0)+(accessor.byteOffset??0)+4);},
  (doc,bin)=>{const accessor=doc.accessors[doc.animations[0].samplers[0].output],view=doc.bufferViews[accessor.bufferView];bin.writeFloatLE(NaN,(view.byteOffset??0)+(accessor.byteOffset??0));},
 ];
 for(const mutate of mutations){
  const doc=structuredClone(base.document),bin=Buffer.from(base.bin);mutate(doc,bin);writeFileSync(join(directory,request.path),encodeModel(doc,bin));
  const expectedVersion=store.model(store.root(''),request.path).version;
  assert.throws(()=>store.applyModel({...request,expectedVersion},true),/preserved|must be finite/i);assert.equal(existsSync(join(directory,'assets/imported')),false);
 }
});
