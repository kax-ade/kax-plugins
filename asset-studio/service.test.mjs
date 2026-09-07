import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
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
 const call=(op,params={},can_write=true)=>new Promise((resolve,reject)=>{const n=++id,timer=setTimeout(()=>reject(new Error('service timed out')),10000);pending.set(n,result=>{clearTimeout(timer);resolve(result)});const body=Buffer.from(JSON.stringify({id:n,op,workspace,can_write,body:{params,config:{provider:'deterministic'}}}));const header=Buffer.alloc(8);header.writeUInt32BE(body.length);child.stdin.write(Buffer.concat([header,body]));});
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
