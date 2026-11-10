import { fixtureModel } from './model-test-fixture.mjs';
import { mkdirSync } from 'node:fs';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { mkdtempSync,writeFileSync,readFileSync,rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { encodeFrame } from './cadre-ipc.mjs';
function fixture(t){const root=mkdtempSync(join(tmpdir(),'cadre-design-service-'));t.after(()=>rmSync(root,{recursive:true,force:true}));writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({version:1,id:'test',title:'Garden',engine:'web',notes:'NOTES.md',references:[],origin:{kind:'adopted'}}));writeFileSync(join(root,'NOTES.md'),'## Overview\nActual project notes.\n');return root;}
function child(t){const process=spawn(globalThis.process.execPath,[globalThis.process.env.CADRE_GAME_DESIGN_TEST_SERVICE??new URL('./service.mjs',import.meta.url).pathname],{stdio:['pipe','pipe','pipe']});t.after(()=>process.kill());let bytes=Buffer.alloc(0),id=0;const pending=new Map();process.stdout.on('data',chunk=>{bytes=Buffer.concat([bytes,chunk]);while(bytes.length>=8){const length=8+bytes.readUInt32BE(0)+bytes.readUInt32BE(4);if(bytes.length<length)return;const result=JSON.parse(bytes.subarray(8,8+bytes.readUInt32BE(0)));pending.get(result.id)(result);pending.delete(result.id);bytes=bytes.subarray(length);}});return request=>new Promise((resolve,reject)=>{const requestId=String(++id);pending.set(requestId,resolve);process.stdin.write(encodeFrame({id:requestId,...request}));setTimeout(()=>{if(pending.has(requestId)){pending.delete(requestId);reject(new Error('IPC response timed out'));}},3000).unref();});}
test('actual service IPC reads project files, refuses absent workspace and cannot use caller workspace params',async t=>{const root=fixture(t),call=child(t);const result=await call({op:'design.read',workspace:root,can_write:false,body:{params:{}}});assert.equal(result.ok.value.manifest.title,'Garden');assert.match(result.ok.value.notes.text,/Actual project/);const denied=await call({op:'design.read',body:{params:{workspace:root}}});assert.match(denied.err.message,/daemon|workspace/i);});
test('actual service IPC checks trusted write authority, persists files and exposes the same edits to read_design',async t=>{const root=fixture(t),call=child(t);const before=(await call({op:'design.read',workspace:root,can_write:true,body:{params:{}}})).ok.value;const params={expectedVersion:before.manifestVersion,patch:{title:'Updated garden'},can_write:true};const refused=await call({op:'metadata.save',workspace:root,can_write:false,body:{params}});assert.match(refused.err.message,/permission|read.only/i);assert.equal(JSON.parse(readFileSync(join(root,'.cadre-game.json'))).title,'Garden');const saved=await call({op:'metadata.save',workspace:root,can_write:true,body:{params}});assert.equal(saved.ok.value.manifest.title,'Updated garden');const after=await call({op:'design.read',workspace:root,can_write:false,body:{params:{}}});assert.equal(after.ok.value.manifest.title,'Updated garden');assert.ok((await call({op:'toString',workspace:root})).err);});
test('actual catalogue IPC persists only with daemon write authority and returns immutable pages/tools',async t=>{const root=fixture(t),call=child(t);const read=await call({op:'catalogue.read',workspace:root,can_write:false,body:{params:{}}});assert.equal(read.ok.value.gameId,'test');assert.equal(read.ok.value.rowCount,0);const params={expectedGameId:'test',source:'needs',id:'hero',expectedVersion:null,create:true,patch:{name:'Hero',description:'Playable'}};const refused=await call({op:'catalogue.edit',workspace:root,can_write:false,body:{params:{...params,can_write:true}}});assert.match(refused.err.message,/permission|read.only/i);const saved=await call({op:'catalogue.edit',workspace:root,can_write:true,body:{params}});assert.equal(saved.ok.value.saved,true);const after=await call({op:'catalogue.read',workspace:root,can_write:false,body:{params:{}}});assert.equal(after.ok.value.rows[0].name,'Hero');const page=await call({op:'catalogue.page',workspace:root,body:{params:{token:after.ok.value.token,offset:0}}});assert.equal(page.ok.value.rows[0].name,'Hero');});

test('actual model service IPC transfers a clip and binds the exact thing only with trusted write authority',async t=>{
 const root=fixture(t),call=child(t);mkdirSync(join(root,'assets'));mkdirSync(join(root,'data'));writeFileSync(join(root,'assets/hero.glb'),fixtureModel());writeFileSync(join(root,'assets/actions.glb'),fixtureModel(true));writeFileSync(join(root,'data/things.json'),JSON.stringify({things:[{id:'hero',kind:'model',file:'assets/hero.glb'}]}));
 const read=(await call({op:'model.read',workspace:root,can_write:false,body:{params:{path:'assets/hero.glb',source:'assets/actions.glb'}}})).ok.value;
 const params={expectedGameId:read.gameId,path:read.path,expectedVersion:read.version,source:read.source.path,expectedSourceVersion:read.source.version,expectedThingsVersion:read.thingsVersion,thing:'hero',clips:[0],mapping:read.suggestedMapping,can_write:true};
 const refused=await call({op:'model.apply',workspace:root,can_write:false,body:{params}});assert.match(refused.err.message,/read-only/);
 const result=await call({op:'model.apply',workspace:root,can_write:true,body:{params}});assert.equal(result.ok.value.status,'applied');const after=(await call({op:'model.read',workspace:root,can_write:false,body:{params:{path:result.ok.value.path}}})).ok.value;assert.equal(after.clips[0].name,'Wave');assert.equal(after.things[0].file,result.ok.value.path);
});

test('actual replacement IPC binds imported edits only with daemon authority and exact catalogue CAS',async t=>{
 const root=fixture(t),call=child(t);mkdirSync(join(root,'assets/imported'),{recursive:true});mkdirSync(join(root,'data'));writeFileSync(join(root,'assets/hero.glb'),fixtureModel());writeFileSync(join(root,'assets/imported/edited.glb'),fixtureModel(true));writeFileSync(join(root,'data/things.json'),JSON.stringify({things:[{id:'hero',kind:'model',file:'assets/hero.glb'}]}));
 const read=(await call({op:'model.read',workspace:root,can_write:false,body:{params:{path:'assets/hero.glb',source:'assets/imported/edited.glb'}}})).ok.value;
 const params={expectedGameId:read.gameId,path:read.path,expectedVersion:read.version,source:read.source.path,expectedSourceVersion:read.source.version,expectedThingsVersion:read.thingsVersion,thing:'hero',can_write:true};
 const denied=await call({op:'model.replace',workspace:root,can_write:false,body:{params}});assert.match(denied.err.message,/read-only/);const stale=await call({op:'model.replace',workspace:root,can_write:true,body:{params:{...params,expectedThingsVersion:'old'}}});assert.match(stale.err.message,/catalogue changed/);
 const result=await call({op:'model.replace',workspace:root,can_write:true,body:{params}});assert.equal(result.ok.value.status,'applied');assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].file,result.ok.value.path);const duplicate=await call({op:'model.replace',workspace:root,can_write:true,body:{params}});assert.ok(duplicate.err);assert.ok(readFileSync(join(root,'assets/imported/edited.glb')).length);
});

test('actual offline library IPC previews skinned bytes read-only, applies exact thing and rolls back',async t=>{
 const {fixtureHumanoid}=await import('./model-test-fixture.mjs'),{createHash}=await import('node:crypto'),{parseModel}=await import('./model-glb.mjs');
 const root=fixture(t),call=child(t);mkdirSync(join(root,'assets'));mkdirSync(join(root,'data'));const original=await fixtureHumanoid();writeFileSync(join(root,'assets/hero.glb'),original);const things=JSON.stringify({things:[{id:'hero',kind:'model',file:'assets/hero.glb'}]});writeFileSync(join(root,'data/things.json'),things);
 const read=(await call({op:'model.read',workspace:root,body:{params:{path:'assets/hero.glb'}}})).ok.value;
 const query={path:read.path,expectedGameId:read.gameId,expectedVersion:read.version,query:'walk'};
 const library=(await call({op:'model.library',workspace:root,can_write:false,body:{params:query}})).ok.value;assert.equal(library.total,252);assert.equal(library.bones.length,52);assert.equal(Object.keys(library.suggestedMapping).length,52);assert.ok(library.actions.length>1);
 const params={...query,mode:'library',expectedThingsVersion:read.thingsVersion,expectedLibraryVersion:library.version,actions:[library.actions[0].id],mapping:library.suggestedMapping,rootMotionScale:library.suggestedRootMotionScale,thing:'hero'};
 const preview=(await call({op:'model.preview',workspace:root,can_write:false,body:{params}})).ok.value,bytes=Buffer.from(preview.base64,'base64');assert.equal(bytes.length,preview.size);assert.equal(createHash('sha256').update(bytes).digest('hex'),preview.sha256);assert.equal(parseModel(bytes).document.animations[0].channels.length,53);assert.deepEqual(readFileSync(join(root,'assets/hero.glb')),original);assert.equal(readFileSync(join(root,'data/things.json'),'utf8'),things);
 assert.match((await call({op:'model.apply',workspace:root,can_write:false,body:{params:{...params,can_write:true}}})).err.message,/read-only/);
 assert.match((await call({op:'model.preview',workspace:root,body:{params:{...params,path:'assets/../../outside.glb'}}})).err.message,/path|escape|relative|symlink/i);
 const applied=(await call({op:'model.apply',workspace:root,can_write:true,body:{params}})).ok.value;assert.deepEqual(readFileSync(join(root,applied.path)),bytes);const after=(await call({op:'model.read',workspace:root,body:{params:{path:applied.path}}})).ok.value;
 const rolled=await call({op:'model.rollback',workspace:root,can_write:true,body:{params:{expectedGameId:read.gameId,id:applied.id,expectedThingsVersion:after.thingsVersion}}});assert.equal(rolled.ok.value.path,read.path);assert.equal(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].file,read.path);
});

test('actual FBX intake IPC never accepts a payload write bit and exposes verified retained imports read-only',async t=>{
 const {createHash}=await import('node:crypto');const root=fixture(t),call=child(t);mkdirSync(join(root,'assets'));
 const source=readFileSync(new URL('./fixtures/fbx/humanoid-sidecar.fbx',import.meta.url)),output=readFileSync(new URL('./fixtures/fbx/humanoid-converted.glb',import.meta.url));
 writeFileSync(join(root,'assets/person.fbx'),source);writeFileSync(join(root,'assets/checker.png'),readFileSync(new URL('./fixtures/fbx/checker.png',import.meta.url)));
 const snapshot=(await call({op:'model.fbx.source',workspace:root,can_write:false,body:{params:{path:'assets/person.fbx'}}})).ok.value;assert.equal(snapshot.resources.length,1);
 const params={path:snapshot.path,expectedGameId:snapshot.gameId,expectedSourceVersion:snapshot.sourceVersion,expectedResources:snapshot.resources.map(({path,version})=>({path,version})),converterVersion:'cadre-three-0.185.1-v1',base64:output.toString('base64'),size:output.length,sha256:createHash('sha256').update(output).digest('hex'),can_write:true};
 assert.match((await call({op:'model.fbx.import',workspace:root,can_write:false,body:{params}})).err.message,/read-only/);
 const before=(await call({op:'model.fbx.history',workspace:root,can_write:false,body:{params:{path:snapshot.path}}})).ok.value;assert.deepEqual(before.imports,[]);
 const imported=(await call({op:'model.fbx.import',workspace:root,can_write:true,body:{params}})).ok.value;assert.deepEqual(readFileSync(join(root,imported.path)),output);
 const retained=(await call({op:'model.fbx.history',workspace:root,can_write:false,body:{params:{path:snapshot.path}}})).ok.value;assert.equal(retained.imports[0].path,imported.path);assert.deepEqual(readFileSync(join(root,snapshot.path)),source);
});


// Procedural CC0 fixture; this exercises the real child IPC authority and source files.
test('assembled rig IPC previews exact picture bytes, refuses forged write bit, saves a checked dial and rejects stale context',async t=>{
 const {writeRobot}=await import('./rig-test-fixture.mjs');const root=fixture(t);writeRobot(root);const call=child(t);
 const read=await call({op:'rig.read',workspace:root,can_write:false,body:{params:{thing:'robot',expectedGameId:'robot-game'}}});assert.equal(read.ok.value.rigId,'robot');
 const p={thing:'robot',expectedGameId:'robot-game',expectedSnapshot:read.ok.value.token,changes:{'robot_wave.swing':1.5}},image=read.ok.value.resources[0];
 const chunk=await call({op:'rig.image',workspace:root,can_write:false,body:{params:{...p,path:image.path,offset:0}}});assert.deepEqual(Buffer.from(chunk.ok.value.base64,'base64'),readFileSync(join(root,image.path)));
 const denied=await call({op:'rig.save',workspace:root,can_write:false,body:{params:{...p,can_write:true}}});assert.match(denied.err.message,/read-only/);
 const saved=await call({op:'rig.save',workspace:root,can_write:true,body:{params:p}});assert.equal(saved.ok.value.slots['robot_wave.swing'].value,1.5);assert.equal(JSON.parse(readFileSync(join(root,'data/values.json'))).robot_wave.values.swing.value,1.5);
 assert.match((await call({op:'rig.request',workspace:root,body:{params:{...p,start:'robot-wave',frame:15,note:'Fix the arm'}}})).err.message,/changed/);
});
