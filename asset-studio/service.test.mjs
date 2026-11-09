import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtemp, mkdir, writeFile, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import sharp from 'sharp';
import { newSprite, drawBrush } from './pixel/editor.js';
import { serializeAseprite } from './pixel/ase-codec.js';
async function setup(t) {
 const workspace=await mkdtemp(join(tmpdir(),'cadre-2d-service-'));const child=spawn(process.execPath,['service.mjs'],{cwd:import.meta.dirname,stdio:['pipe','pipe','pipe']});let incoming=Buffer.alloc(0),id=0;const pending=new Map();
 child.stdout.on('data',chunk=>{incoming=Buffer.concat([incoming,chunk]);while(incoming.length>=8){const json=incoming.readUInt32BE(0),blob=incoming.readUInt32BE(4),total=8+json+blob;if(incoming.length<total)return;const head=JSON.parse(incoming.subarray(8,8+json));const bytes=incoming.subarray(8+json,total);incoming=incoming.subarray(total);pending.get(head.id)?.({head,bytes});pending.delete(head.id);}});
 t.after(async()=>{child.kill();await rm(workspace,{recursive:true,force:true});});
 const call=(op,params={},can_write=true,config={provider:'deterministic'})=>new Promise((resolve,reject)=>{const n=++id,timer=setTimeout(()=>reject(new Error('service timed out')),10000);pending.set(n,result=>{clearTimeout(timer);resolve(result)});const body=Buffer.from(JSON.stringify({id:n,op,workspace,can_write,body:{params,config}}));const header=Buffer.alloc(8);header.writeUInt32BE(body.length);child.stdin.write(Buffer.concat([header,body]));});
 const stage=async(bytes,name)=>{const dir=join(workspace,'.cadre/asset-studio/.import-tmp');await mkdir(dir,{recursive:true});const path=join(dir,name);await writeFile(path,bytes);return path;};
 return {workspace,call,stage};
}
test('real service imports, revisions and saves PNG; readonly and mismatched-format calls preserve the file',async t=>{
 const {workspace,call,stage}=await setup(t);const png=await sharp({create:{width:8,height:8,channels:4,background:'#abcdef'}}).png().toBuffer();await writeFile(join(workspace,'hero.png'),png);
 const state=(await call('resource.state',{path:'hero.png'},false)).head.ok.value;
 const catalogue=(await call('resource.list',{},false)).head.ok.value;assert.equal(catalogue.files[0].path,'hero.png');assert.equal(catalogue.canWrite,false);
 const doc=newSprite(8,8);drawBrush(doc,0,0,0,0,{r:10,g:20,b:30,a:255},1);
 const revision=(await call('document.save',{path:'hero.png',stagedPath:await stage(serializeAseprite(doc),'doc'),sourceFingerprint:state.fingerprint})).head.ok.value;
 const output=await sharp({create:{width:8,height:8,channels:4,background:'#223344'}}).png().toBuffer();
 const params={path:'hero.png',revisionId:revision.id,expectedFingerprint:state.fingerprint,stagedPath:await stage(output,'png')};
 assert.equal((await call('resource.save',params,false)).head.err.code,'FORBIDDEN');assert.deepEqual(await readFile(join(workspace,'hero.png')),png);
 assert.equal((await call('resource.save',params)).head.ok.value.saved,true);assert.deepEqual(await readFile(join(workspace,'hero.png')),output);
 const updated=(await call('resource.state',{path:'hero.png'})).head.ok.value;
 const forged={...params,expectedFingerprint:updated.fingerprint,stagedPath:await stage(Buffer.from('not a PNG'),'forged')};assert.ok((await call('resource.save',forged)).head.err);assert.deepEqual(await readFile(join(workspace,'hero.png')),output);
});
test('multipart staging reconstructs complete bytes and removes consumed segments',async t=>{const {call,stage}=await setup(t);const parts=await Promise.all([stage(Buffer.from('one'),'one'),stage(Buffer.from('two'),'two')]);const result=(await call('transfer.assemble',{parts})).head.ok.value;assert.equal((await readFile(result.stagedPath)).toString(),'onetwo');for(const path of parts)await assert.rejects(readFile(path),{code:'ENOENT'});});

test('real conversion/download/save uses a scoped token, preserves SVG source and saves complete GIF animation', async t => {
 const { workspace, call, stage } = await setup(t);
 const svg = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8"><rect width="16" height="8" fill="red"/></svg>');
 await writeFile(join(workspace, 'icon.svg'), svg);
 const facts = (await call('resource.inspect', { path: 'icon.svg' }, false)).head.ok.value;
 assert.equal(facts.copyRequired, true);
 const converted = (await call('resource.download', { path: 'icon.svg', fingerprint: facts.fingerprint, rendition: 'document', size: { width: 32, height: 16 } }, false)).head.ok.value;
 const doc = (await call('readDownload', { target: converted.target, offset: 0, length: converted.byteLength }, false)).bytes;
 assert.equal(doc.readUInt16LE(8), 32); assert.deepEqual(await readFile(join(workspace, 'icon.svg')), svg);
 assert.equal((await call('resource.download', { path: 'icon.svg', fingerprint: 'old', rendition: 'document' })).head.err.code, 'CONFLICT');
 const preview = (await call('resource.download', { path: 'icon.svg', fingerprint: facts.fingerprint, rendition: 'preview' }, false)).head.ok.value;
 assert.equal(preview.mime, 'image/png');
 const animation = newSprite(8, 8, 2, 120); drawBrush(animation, 0, 0, 0, 0, {r:255,g:0,b:0,a:255},1); drawBrush(animation,1,0,1,1,{r:0,g:255,b:0,a:255},1);
 const revision = (await call('document.save', { path: 'animation.gif', stagedPath: await stage(serializeAseprite(animation),'animated-doc') })).head.ok.value;
 const exported = (await call('document.download', { path: 'animation.gif', revisionId: revision.id, format: 'image/gif' })).head.ok.value;
 const gif = (await call('readDownload', { target: exported.target, offset: 0, length: exported.byteLength })).bytes;
 const output = { path: 'animation.gif', revisionId: revision.id, expectedFingerprint: null, stagedPath: await stage(gif, 'animated-gif') };
 assert.equal((await call('resource.save', output, false)).head.err.code, 'FORBIDDEN');
 assert.equal((await call('resource.save', output)).head.ok.value.saved, true);
 const result = await sharp(await readFile(join(workspace, 'animation.gif')), { animated: true }).metadata();
 assert.equal(result.pages, 2); assert.deepEqual(result.delay, [120,120]);
});

test('real IPC pins imported bytes and exposes the native provider revision', async t => {
 const {workspace,call}=await setup(t);
 const png=await sharp({create:{width:4,height:4,channels:4,background:'#abcdef'}}).png().toBuffer();
 await writeFile(join(workspace,'reviewed.png'),png);
 const project=(await call('createProject',{name:'Reviewed source'})).head.ok.value;
 const before=(await call('getProject',{projectId:project.id},false)).head.ok.value.project;
 const refused=await call('importPath',{projectId:project.id,path:'reviewed.png',expectedFileSha256:'0'.repeat(64)});
 assert.equal(refused.head.err.code,'CONFLICT');
 assert.deepEqual((await call('getProject',{projectId:project.id},false)).head.ok.value.project,before);
 const imported=(await call('importPath',{projectId:project.id,path:'reviewed.png',expectedFileSha256:createHash('sha256').update(png).digest('hex')})).head.ok.value;
 assert.equal(imported.operations.length,1); assert.equal(imported.operations[0].kind,'import');
 assert.deepEqual(await readFile(join(workspace,'reviewed.png')),png);
 const ready=(await call('readiness',{},false,{provider:'deterministic',providerRevision:'native-config-digest'})).head.ok.value;
 assert.equal(ready.providerRevision,'native-config-digest'); assert.equal(ready.ready,true);
});
