import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync,mkdirSync,readFileSync,writeFileSync,rmSync,existsSync,symlinkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createHash } from 'node:crypto';
import { FbxModelStore } from './model-fbx.mjs';
import { parseModel, encodeModel } from './model-glb.mjs';
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const fixture = name => readFileSync(new URL(`./fixtures/fbx/${name}`,import.meta.url));
function project(t, name = 'humanoid-embedded.fbx') {
  const root = mkdtempSync(join(tmpdir(),'cadre-fbx-')); t.after(() => rmSync(root,{recursive:true,force:true}));
  mkdirSync(join(root,'assets')); mkdirSync(join(root,'data'));
  writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({version:1,id:'game',title:'Game',engine:'web',notes:'NOTES.md',references:[]}));
  writeFileSync(join(root,'assets/person.fbx'),fixture(name)); writeFileSync(join(root,'assets/checker.png'),fixture('checker.png'));
  writeFileSync(join(root,'data/things.json'),'original catalogue bytes');
  return {root,store:new FbxModelStore(root)};
}
function proposal(store) {
  const source = store.sourceFbx({path:'assets/person.fbx'}), bytes = fixture('humanoid-converted.glb');
  return {path:source.path,expectedGameId:source.gameId,expectedSourceVersion:source.sourceVersion,expectedResources:source.resources.map(({path,version})=>({path,version})),converterVersion:'cadre-three-0.185.1-v1',base64:bytes.toString('base64'),size:bytes.length,sha256:hash(bytes)};
}
test('explicit conversion import creates a separate immutable rig and deterministic receipt without changing source/catalogue',t => {
  const {root,store}=project(t), input=proposal(store), before=readFileSync(join(root,input.path));
  assert.equal(existsSync(join(root,'assets/imported')),false);
  const first=store.importFbx(input,true), again=store.importFbx(input,true);
  assert.equal(first.path,`assets/imported/models/${input.sha256}.glb`); assert.equal(first.version,input.sha256); assert.equal(again.path,first.path);
  assert.deepEqual(readFileSync(join(root,input.path)),before); assert.equal(readFileSync(join(root,'data/things.json'),'utf8'),'original catalogue bytes');
  assert.deepEqual(readFileSync(join(root,first.path)),fixture('humanoid-converted.glb'));
});
test('stale game/source/sidecars and read-only authority refuse before creating imports',t => {
  const {root,store}=project(t,'humanoid-sidecar.fbx'), input=proposal(store);
  assert.equal(input.expectedResources.length,1);
  for (const patch of [{expectedGameId:'other'},{expectedSourceVersion:'old'},{expectedResources:[]},{expectedResources:[{...input.expectedResources[0],version:'old'}]}]) assert.throws(()=>store.importFbx({...input,...patch},true),/changed|identity|resource/);
  assert.throws(()=>store.importFbx(input,false),/read-only/);
  writeFileSync(join(root,'assets/checker.png'),Buffer.from('replaced texture'));
  assert.throws(()=>store.importFbx(input,true),/texture|PNG|changed/);
  assert.equal(existsSync(join(root,'assets/imported')),false);
});
test('source replacement, linked paths, conflicting outputs and false hashes refuse',t => {
  const {root,store}=project(t), input=proposal(store);
  assert.throws(()=>store.importFbx({...input,sha256:'0'.repeat(64)},true),/fingerprint/);
  mkdirSync(join(root,'assets/imported/models'),{recursive:true}); writeFileSync(join(root,`assets/imported/models/${input.sha256}.glb`),'collision');
  assert.throws(()=>store.importFbx(input,true),/conflict/);
  symlinkSync(join(root,'assets/person.fbx'),join(root,'assets/link.fbx'));
  assert.throws(()=>store.sourceFbx({path:'assets/link.fbx'}),/Linked/);
  writeFileSync(join(root,'assets/person.fbx'),fixture('humanoid-sidecar.fbx'));
  assert.throws(()=>store.importFbx(input,true),/changed/);
});
test('small GLBs cannot publish implicit integer allocations or repeated primitive expansion beyond the decoded budget',t => {
  const {root,store} = project(t), input = proposal(store);
  for (const kind of ['implicit','repeated']) {
    const model = parseModel(fixture('humanoid-converted.glb'));
    if (kind === 'implicit') for (let i=0;i<3;i++) model.document.accessors.push({componentType:5125,type:'VEC4',count:1048576});
    else model.document.meshes[0].primitives = Array.from({length:400},() => structuredClone(model.document.meshes[0].primitives[0]));
    const bytes = encodeModel(model.document,model.bin);
    assert.throws(() => store.importFbx({...input,base64:bytes.toString('base64'),size:bytes.length,sha256:hash(bytes)},true),/decoded-data budget/);
  }
  assert.equal(existsSync(join(root,'assets/imported')),false);
});
test('import receipts remain discoverable after navigation/restart and changed receipt/output bytes never become actionable',t => {
  const {root,store} = project(t), result = store.importFbx(proposal(store),true);
  const restored = new FbxModelStore(root), inventory = restored.historyFbx({path:'assets/person.fbx'});
  assert.deepEqual(inventory.imports,[{path:result.path,version:result.version,sourceVersion:result.sourceVersion}]);
  const original = readFileSync(join(root,result.receipt));
  assert.match(JSON.parse(original).derivation,/unverified source association/);
  writeFileSync(join(root,result.receipt),Buffer.from('changed'));
  assert.throws(() => restored.historyFbx({path:'assets/person.fbx'}),/receipt changed/);
  writeFileSync(join(root,result.receipt),original); writeFileSync(join(root,result.path),'changed model');
  assert.throws(() => restored.historyFbx({path:'assets/person.fbx'}),/GLB changed/);
});

test('a full receipt directory refuses a new import before publishing an asset, while existing imports remain idempotent',t => {
  const {root,store} = project(t), input = proposal(store);
  mkdirSync(join(root,'.cadre/fbx-imports'),{recursive:true});
  for(let i=0;i<128;i++) writeFileSync(join(root,'.cadre/fbx-imports',`retained-${i}`),'retained');
  assert.throws(() => store.importFbx(input,true),/128-entry limit/);
  assert.equal(existsSync(join(root,'assets/imported')),false);
  rmSync(join(root,'.cadre/fbx-imports/retained-0'));
  const first = store.importFbx(input,true);
  assert.deepEqual(store.importFbx(input,true),first);
});
