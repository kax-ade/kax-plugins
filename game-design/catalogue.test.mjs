import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, existsSync, symlinkSync, linkSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { CatalogueStore } from './catalogue.mjs';
function fixture(t) {
 const root=mkdtempSync(join(tmpdir(),'cadre-catalogue-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
 mkdirSync(join(root,'data'));mkdirSync(join(root,'assets'));
 writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({version:1,id:'garden',title:'Garden',engine:'web',notes:'NOTES.md',references:[],origin:{kind:'adopted'}}));
 const things={version:1,custom:{keep:true},things:[{id:'hero',name:'Hero',group:'Characters',kind:'image',file:'assets/hero.png',custom:42},{id:'code',name:'Code tree',look:{kind:'code'},final:true},{id:'missing',name:'Missing sound',kind:'sound'}]};
 writeFileSync(join(root,'data/things.json'),JSON.stringify(things));writeFileSync(join(root,'assets/hero.png'),'image bytes');
 return {root,store:new CatalogueStore(root),things};
}
function all(store){return store.snapshot('');}
function edit(store,snapshot,input){return store.edit({expectedGameId:'garden',expectedVersion:snapshot.sources[input.source].version,...input},true);}
test('declared status is independent of file presence; code references do not assert runtime integration',t=>{
 const {root,store}=fixture(t);writeFileSync(join(root,'game.js'),'load("assets/hero.png");');
 const s=all(store);assert.equal(s.rows.find(r=>r.id==='hero').state,'made');assert.equal(s.rows.find(r=>r.id==='code').state,'placeholder');assert.equal(s.rows.find(r=>r.id==='code').final,true);assert.equal(s.rows.find(r=>r.id==='missing').state,'missing');assert.equal(s.files[0].usage,'used');assert.deepEqual(s.files[0].code,['game.js']);assert.equal(s.files[0].provenance,'untracked');assert.equal(existsSync(join(root,'.cadre')),false);
});
test('row edits preserve container/row/look/reference unknown fields and require whole-file CAS and identity',t=>{
 const {root,store}=fixture(t);const path=join(root,'data/things.json');const data=JSON.parse(readFileSync(path));data.things[0].look={file:'assets/hero.png',rig:{keep:true}};delete data.things[0].file;data.things[0].references=[{path:'references/hero.png',caption:'Keep caption',custom:true}];writeFileSync(path,JSON.stringify(data));
 const s=all(store);edit(store,s,{source:'things',id:'hero',patch:{description:'Playable gardener',file:'assets/new.png',references:['references/hero.png'],final:true}});
 const now=JSON.parse(readFileSync(path));assert.deepEqual(now.custom,{keep:true});assert.equal(now.things[0].custom,42);assert.deepEqual(now.things[0].look,{file:'assets/new.png',rig:{keep:true}});assert.deepEqual(now.things[0].references,[{path:'references/hero.png',caption:'Keep caption',custom:true}]);assert.equal(now.things[0].final,true);
 const unchanged=readFileSync(path,'utf8');assert.throws(()=>edit(store,s,{source:'things',id:'hero',patch:{description:'Stale'}}),/changed/i);assert.equal(readFileSync(path,'utf8'),unchanged);
 const latest=all(store);assert.throws(()=>store.edit({expectedGameId:'other',expectedVersion:latest.sources.things.version,source:'things',id:'hero',patch:{description:'Wrong game'}},true),/identity/i);assert.equal(readFileSync(path,'utf8'),unchanged);
});
test('array documents keep their shape; unknown, duplicate, unsafe and future documents remain untouched',t=>{
 const {root,store}=fixture(t);const path=join(root,'data/needs.json');writeFileSync(path,'[{"id":"music","kind":"music","custom":4}]');let s=all(store);edit(store,s,{source:'needs',id:'music',patch:{name:'Menu music'}});assert.equal(Array.isArray(JSON.parse(readFileSync(path))),true);assert.equal(JSON.parse(readFileSync(path))[0].custom,4);
 for(const text of ['{"version":99,"needs":[]}','{"needs":[{"id":"x"},{"id":"x"}]}','{"needs":[],"unsafe":9007199254740993}','{"strange":{"keep":true}}']){writeFileSync(path,text);s=all(store);assert.ok(s.sources.needs.error);assert.throws(()=>edit(store,s,{source:'needs',id:'new',create:true,patch:{name:'No'}}));assert.equal(readFileSync(path,'utf8'),text);}
});
test('read never creates absent data; explicit Add and descriptions preserve adopted unknown data',t=>{
 const {root,store}=fixture(t);let s=all(store);assert.equal(existsSync(join(root,'data/needs.json')),false);edit(store,s,{source:'needs',id:'rain',create:true,patch:{name:'Rain effect',kind:'image'}});assert.equal(JSON.parse(readFileSync(join(root,'data/needs.json'))).needs[0].id,'rain');
 writeFileSync(join(root,'assets.json'),JSON.stringify({version:1,custom:true,assets:[{path:'assets/hero.png',description:'Old',license:'Keep'}]}));s=all(store);edit(store,s,{source:'assets',id:'assets/hero.png',patch:{description:'New role'}});const manifest=JSON.parse(readFileSync(join(root,'assets.json')));assert.equal(manifest.custom,true);assert.equal(manifest.assets[0].license,'Keep');assert.equal(all(store).files[0].description,'New role');
});
test('incomplete scans never certify unused, and literal path segments do not falsely match prefixes',t=>{
 const {root,store}=fixture(t);writeFileSync(join(root,'game.js'),'load("assets/hero.png.backup");');let s=all(store);assert.equal(s.files[0].usage,'unused');writeFileSync(join(root,'big.js'),'x'.repeat(129*1024));s=all(store);assert.equal(s.files[0].usage,'unknown');assert.ok(s.warnings.length);
});
test('explicit durable baseline distinguishes new and changed without inventing chat provenance',t=>{
 const {root,store}=fixture(t);let s=all(store);store.baseline({expectedGameId:'garden',expectedVersion:s.baselineVersion,expectedFiles:s.fileVersion},true);s=all(store);assert.equal(s.files[0].provenance,'unchanged');writeFileSync(join(root,'assets/hero.png'),'new image');writeFileSync(join(root,'assets/new.wav'),'sound');s=all(store);assert.equal(s.files.find(f=>f.path==='assets/hero.png').provenance,'changed');assert.equal(s.files.find(f=>f.path==='assets/new.wav').provenance,'new');assert.equal(s.files[0].changedIn,undefined);
 const restarted=new CatalogueStore(root);assert.equal(all(restarted).files.find(f=>f.path==='assets/hero.png').provenance,'changed');assert.throws(()=>store.baseline({expectedGameId:'garden',expectedVersion:null,expectedFiles:s.fileVersion},true),/changed/i);
});
test('path escapes, symlinks, hardlinked source edits and read-only operations cannot write',t=>{
 const {root,store}=fixture(t),s=all(store);for(const path of ['../secret','/etc/passwd','C:/file','assets/../bad','assets/a\\b'])assert.throws(()=>edit(store,s,{source:'things',id:'hero',patch:{file:path}}));assert.throws(()=>store.edit({source:'things',id:'hero'},false),/write|read.only/i);
 const source=join(root,'data/things.json'),text=readFileSync(source);rmSync(source);const outside=join(root,'outside.json');writeFileSync(outside,text);symlinkSync(outside,source);assert.ok(all(store).sources.things.error);rmSync(source);linkSync(outside,source);const linked=all(store);assert.throws(()=>edit(store,linked,{source:'things',id:'hero',patch:{name:'Denied'}}),/link/i);assert.deepEqual(readFileSync(outside),text);
});
test('imports stage ordered bounded chunks and publish exclusively without assigning or integrating a row',t=>{
 const {root,store}=fixture(t),before=readFileSync(join(root,'data/things.json'),'utf8');const bytes=Buffer.from('a new model');const upload=store.importBegin({expectedGameId:'garden',name:'garden.glb',size:bytes.length},true);assert.equal(existsSync(join(root,'assets/imported')),false);assert.throws(()=>store.importChunk({expectedGameId:'garden',id:upload.id,offset:2,base64:bytes.toString('base64')},true),/order|offset/i);
 store.importChunk({expectedGameId:'garden',id:upload.id,offset:0,base64:bytes.toString('base64')},true);const result=store.importFinish({expectedGameId:'garden',id:upload.id},true);assert.ok(result.path.startsWith('assets/imported/'));assert.deepEqual(readFileSync(join(root,result.path)),bytes);assert.equal(readFileSync(join(root,'data/things.json'),'utf8'),before);assert.throws(()=>store.importFinish({expectedGameId:'garden',id:upload.id},true),/import|receipt|missing/i);
});
test('oversized, invalid and unapproved imports are refused; staged cancellation retains project files',t=>{
 const {store}=fixture(t);for(const input of [{name:'x.exe',size:1},{name:'../x.png',size:1},{name:'x.png',size:4*1024*1024+1}])assert.throws(()=>store.importBegin({expectedGameId:'garden',...input},true));assert.throws(()=>store.importBegin({expectedGameId:'garden',name:'x.png',size:1},false),/write|read.only/i);
 const upload=store.importBegin({expectedGameId:'garden',name:'x.png',size:3},true);assert.throws(()=>store.importChunk({expectedGameId:'garden',id:upload.id,offset:0,base64:'!!!!'},true),/base64/i);assert.throws(()=>store.importFinish({expectedGameId:'garden',id:upload.id},true),/incomplete/i);assert.equal(store.importDiscard({expectedGameId:'garden',id:upload.id},true).discarded,true);
});
test('only imported files trash by fingerprint and restore refuses an occupied path',t=>{
 const {root,store}=fixture(t);assert.throws(()=>store.trash({expectedGameId:'garden',path:'assets/hero.png',expectedVersion:'any'},true),/imported/i);
 const upload=store.importBegin({expectedGameId:'garden',name:'new.png',size:3},true);store.importChunk({expectedGameId:'garden',id:upload.id,offset:0,base64:Buffer.from('png').toString('base64')},true);const file=store.importFinish({expectedGameId:'garden',id:upload.id},true);
 assert.throws(()=>store.trash({expectedGameId:'garden',path:file.path,expectedVersion:'stale'},true),/changed/i);const trashed=store.trash({expectedGameId:'garden',path:file.path,expectedVersion:file.version},true);assert.equal(existsSync(join(root,file.path)),false);writeFileSync(join(root,file.path),'occupied');assert.throws(()=>store.restore({expectedGameId:'garden',id:trashed.id},true),/exist|occupied/i);assert.equal(readFileSync(join(root,file.path),'utf8'),'occupied');rmSync(join(root,file.path));store.restore({expectedGameId:'garden',id:trashed.id},true);assert.equal(readFileSync(join(root,file.path),'utf8'),'png');
});
test('snapshot pagination remains immutable, scoped and bounded',t=>{
 const {root,store}=fixture(t);const first=store.catalogue({});assert.ok(first.token);writeFileSync(join(root,'data/needs.json'),'[{"id":"late"}]');const page=store.page({token:first.token,offset:0});assert.deepEqual(page.rows,first.rows);assert.throws(()=>store.page({token:'missing',offset:0}),/snapshot|expired/i);const before=JSON.parse(readFileSync(join(root,'.cadre-game.json')));writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({...before,id:'new-game'}));assert.throws(()=>store.page({token:first.token,offset:0}),/identity|snapshot/i);
});
test('description entry presence differs from fallback text and empty explicit entries',t=>{
 const {root,store,things}=fixture(t);things.things[0].description='From the requirement';writeFileSync(join(root,'data/things.json'),JSON.stringify(things));let s=all(store);assert.equal(s.files[0].description,'From the requirement');assert.equal(s.files[0].assetDescriptionPresent,false);
 edit(store,s,{source:'assets',id:'assets/hero.png',create:true,patch:{description:''}});s=all(store);assert.equal(s.files[0].assetDescriptionPresent,true);assert.equal(s.files[0].description,'');edit(store,s,{source:'assets',id:'assets/hero.png',patch:{description:'Explicit'}});assert.equal(all(store).files[0].description,'Explicit');
});
test('clearing direct and look bindings preserves unrelated look fields',t=>{
 const {root,store,things}=fixture(t);let s=all(store);edit(store,s,{source:'things',id:'hero',patch:{file:null}});assert.equal(all(store).rows[0].file,null);
 things.things[0].look={file:'assets/hero.png',rig:{keep:true}};delete things.things[0].file;writeFileSync(join(root,'data/things.json'),JSON.stringify(things));s=all(store);edit(store,s,{source:'things',id:'hero',patch:{file:null}});assert.deepEqual(JSON.parse(readFileSync(join(root,'data/things.json'))).things[0].look,{rig:{keep:true}});
});
test('public source code counts but ambiguous declarations remain read-only',t=>{
 const {root,store,things}=fixture(t);mkdirSync(join(root,'public'));writeFileSync(join(root,'public/game.js'),'load("assets/hero.png")');assert.deepEqual(all(store).files[0].code,['public/game.js']);
 for(const patch of [{state:'final',final:false},{look:{file:'assets/other.png'}},{state:'unsupported'}]){writeFileSync(join(root,'data/things.json'),JSON.stringify({...things,things:[{...things.things[0],...patch}]}));assert.ok(all(store).sources.things.error);}
});
test('make excludes only explicitly Final requirements; preparing revalidates source and files',t=>{
 const {root,store}=fixture(t);const s=store.catalogue({});const input={expectedGameId:'garden',token:s.token,keys:['thing:hero','thing:code'],mode:'make'};const request=store.request(input);assert.deepEqual(request.excludedFinal,['thing:code']);assert.match(request.text,/hero/);assert.doesNotMatch(request.text,/"id": "code"/);assert.throws(()=>store.request({...input,keys:['file:assets/hero.png']}),/requirements/i);
 writeFileSync(join(root,'data/things.json'),'[]');assert.throws(()=>store.request(input),/changed/i);writeFileSync(join(root,'assets/hero.png'),'changed');assert.throws(()=>store.request({...input,mode:'quote',keys:['file:assets/hero.png']}),/changed/i);
});
test('staging admission, ordered receipt validation and retained unknown files fail closed',t=>{
 const {root,store}=fixture(t);const a=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true),b=store.importBegin({expectedGameId:'garden',name:'b.png',size:1},true);assert.throws(()=>store.importBegin({expectedGameId:'garden',name:'c.png',size:1},true),/retained imports/i);
 const path=join(root,'.cadre/catalogue-imports',a.id,'receipt.json'),receipt=JSON.parse(readFileSync(path));receipt.parts=['part-000','part-000'];writeFileSync(path,JSON.stringify(receipt));assert.throws(()=>store.importFinish({expectedGameId:'garden',id:a.id},true),/invalid/i);
 writeFileSync(join(root,'.cadre/catalogue-imports',b.id,'unexpected'),'keep');assert.throws(()=>store.importBegin({expectedGameId:'garden',name:'c.png',size:1},true),/unexpected/i);assert.equal(readFileSync(join(root,'.cadre/catalogue-imports',b.id,'unexpected'),'utf8'),'keep');
});
test('import destination collision and tampered trash payload never overwrite content',t=>{
 const {root,store}=fixture(t);const publish=()=>{const u=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true);store.importChunk({expectedGameId:'garden',id:u.id,offset:0,base64:'eA=='},true);return u;};const a=publish(),file=store.importFinish({expectedGameId:'garden',id:a.id},true),b=publish();assert.throws(()=>store.importFinish({expectedGameId:'garden',id:b.id},true),/already exists/i);assert.equal(readFileSync(join(root,file.path),'utf8'),'x');const trashed=store.trash({expectedGameId:'garden',path:file.path,expectedVersion:file.version},true);writeFileSync(join(root,'.cadre/asset-trash',trashed.id,'payload'),'tampered');assert.throws(()=>store.restore({expectedGameId:'garden',id:trashed.id},true),/changed/i);assert.equal(existsSync(join(root,file.path)),false);
});
test('shared and requirement reference selections carry fingerprints and refuse changed sources',t=>{const {root,store,things}=fixture(t);mkdirSync(join(root,'references'));writeFileSync(join(root,'references/mood.png'),'reference');things.things[0].references=['references/mood.png'];writeFileSync(join(root,'data/things.json'),JSON.stringify(things));const page=store.catalogue({});assert.equal(page.references[0].path,'references/mood.png');const input={expectedGameId:'garden',token:page.token,keys:['reference:references/mood.png'],mode:'quote'};assert.match(store.request(input).text,/fingerprint/);writeFileSync(join(root,'references/mood.png'),'new');assert.throws(()=>store.request(input),/changed/i);});
test('interrupted unrecorded parts and hardlinked chunks cannot be overwritten or published',t=>{const {root,store}=fixture(t);let u=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true),dir=join(root,'.cadre/catalogue-imports',u.id);writeFileSync(join(dir,'part-000'),'preserve');assert.throws(()=>store.importChunk({expectedGameId:'garden',id:u.id,offset:0,base64:'eA=='},true),/unrecorded/i);assert.equal(readFileSync(join(dir,'part-000'),'utf8'),'preserve');u=store.importBegin({expectedGameId:'garden',name:'b.png',size:1},true);store.importChunk({expectedGameId:'garden',id:u.id,offset:0,base64:'eA=='},true);dir=join(root,'.cadre/catalogue-imports',u.id);linkSync(join(dir,'part-000'),join(root,'linked-part'));assert.throws(()=>store.importFinish({expectedGameId:'garden',id:u.id},true),/link/i);assert.equal(existsSync(join(root,'assets/imported')),false);});
test('a requirement draft refuses a bound file that changed after the snapshot',t=>{const {root,store}=fixture(t);const page=store.catalogue({});assert.ok(page.rows[0].fileVersion);writeFileSync(join(root,'assets/hero.png'),'external update');assert.throws(()=>store.request({expectedGameId:'garden',token:page.token,keys:['thing:hero'],mode:'quote'}),/requirement file changed/i);});
test('review: imports require full ordered chunks and persist accepted content fingerprints',t=>{const {root,store}=fixture(t);const small=store.importBegin({expectedGameId:'garden',name:'small.png',size:257},true);assert.throws(()=>store.importChunk({expectedGameId:'garden',id:small.id,offset:0,base64:'eA=='},true),/declared size/i);store.importDiscard({expectedGameId:'garden',id:small.id},true);const u=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true);store.importChunk({expectedGameId:'garden',id:u.id,offset:0,base64:'eA=='},true);writeFileSync(join(root,'.cadre/catalogue-imports',u.id,'part-000'),'y');assert.throws(()=>store.importFinish({expectedGameId:'garden',id:u.id},true),/accepted import part changed/i);store.importDiscard({expectedGameId:'garden',id:u.id},true);});
test('review: dual equivalent file declarations update together',t=>{const {root,store,things}=fixture(t);things.things[0].look={file:'assets/hero.png',rig:7};writeFileSync(join(root,'data/things.json'),JSON.stringify(things));edit(store,all(store),{source:'things',id:'hero',patch:{file:'assets/new.png'}});const row=JSON.parse(readFileSync(join(root,'data/things.json'))).things[0];assert.equal(row.file,'assets/new.png');assert.deepEqual(row.look,{file:'assets/new.png',rig:7});});
test('review: literal dot and parent-relative code and glTF resource references count',t=>{const {root,store}=fixture(t);mkdirSync(join(root,'src'));writeFileSync(join(root,'src/main.ts'),'import sprite from "../assets/hero.png"');assert.equal(all(store).files[0].usage,'used');rmSync(join(root,'src/main.ts'));writeFileSync(join(root,'game.js'),'load("./assets/hero.png")');assert.equal(all(store).files[0].usage,'used');rmSync(join(root,'game.js'));writeFileSync(join(root,'assets/scene.gltf'),' {"images":[{"uri":"hero.png"}]}');assert.equal(all(store).files.find(file=>file.path==='assets/hero.png').usage,'used');});
test('review: requirement reference freshness applies beyond the reference shelf',t=>{const {root,store}=fixture(t);const rows=Array.from({length:5},(_,i)=>({id:'row'+i,references:Array.from({length:8},(_,j)=>'references/r'+(i*8+j)+'.png')}));writeFileSync(join(root,'data/needs.json'),JSON.stringify(rows));const page=store.catalogue({});assert.equal(page.references.length,32);mkdirSync(join(root,'references'));writeFileSync(join(root,'references/r39.png'),'new');assert.throws(()=>store.request({expectedGameId:'garden',token:page.token,keys:['need:row4'],mode:'quote'}),/requirement reference changed/i);});
test('review: maximum-size imports keep every accepted chunk and receipt inside their bounds',t=>{const {root,store}=fixture(t),bytes=Buffer.alloc(4*1024*1024,120),u=store.importBegin({expectedGameId:'garden',name:'maximum.bin',size:bytes.length},true);for(let offset=0;offset<bytes.length;offset+=24576)store.importChunk({expectedGameId:'garden',id:u.id,offset,base64:bytes.subarray(offset,offset+24576).toString('base64')},true);const file=store.importFinish({expectedGameId:'garden',id:u.id},true);assert.equal(file.size,bytes.length);assert.deepEqual(readFileSync(join(root,file.path)),bytes);});
test('public asset URL literals recognize root and dot-relative browser paths',t=>{const {root,store}=fixture(t);mkdirSync(join(root,'public/assets'),{recursive:true});writeFileSync(join(root,'public/assets/world.png'),'world');for(const url of ['assets/world.png','./assets/world.png','/assets/world.png']){writeFileSync(join(root,'game.js'),`load(${JSON.stringify(url)})`);assert.equal(all(store).files.find(file=>file.path==='public/assets/world.png').usage,'used',url);}});
test('clearing adopted Final or Placeholder declarations never invents a made state',t=>{const {root,store}=fixture(t),path=join(root,'data/things.json');for(const [state,field] of [['final','final'],['placeholder','placeholder']]){writeFileSync(path,JSON.stringify([{id:'absent',state,custom:true}]));edit(store,all(store),{source:'things',id:'absent',patch:{[field]:false}});const saved=JSON.parse(readFileSync(path))[0];assert.equal(saved.state,undefined);assert.equal(saved[field],false);assert.equal(saved.custom,true);assert.equal(all(store).rows[0].state,'missing');}});

test('discard removes an interrupted unrecorded part without poisoning later imports',t=>{
 const {root,store}=fixture(t),u=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true);
 writeFileSync(join(root,'.cadre/catalogue-imports',u.id,'part-000'),'x');
 store.importDiscard({expectedGameId:'garden',id:u.id},true);
 assert.deepEqual(store.snapshot().imports,[]);
 assert.ok(store.importBegin({expectedGameId:'garden',name:'b.png',size:1},true).id);
});
test('discard preserves the receipt and unknown retained files when cleanup is refused',t=>{
 const {root,store}=fixture(t),u=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true);
 const dir=join(root,'.cadre/catalogue-imports',u.id);writeFileSync(join(dir,'unexpected'),'keep');
 assert.throws(()=>store.importDiscard({expectedGameId:'garden',id:u.id},true),/unexpected/i);
 assert.equal(existsSync(join(dir,'receipt.json')),true);assert.equal(readFileSync(join(dir,'unexpected'),'utf8'),'keep');
});
test('finish resumes cleanup after exclusive publication without overwriting a collision',t=>{
 const {root,store}=fixture(t),u=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true);
 store.importChunk({expectedGameId:'garden',id:u.id,offset:0,base64:'eA=='},true);
 const cleanup=store.discardImport.bind(store);let interrupted=true;
 store.discardImport=(...args)=>{if(interrupted){interrupted=false;throw new Error('cleanup interrupted');}return cleanup(...args);};
 assert.throws(()=>store.importFinish({expectedGameId:'garden',id:u.id},true),/interrupted/);
 const published=store.importFinish({expectedGameId:'garden',id:u.id},true);
 assert.equal(readFileSync(join(root,published.path),'utf8'),'x');assert.deepEqual(store.snapshot().imports,[]);
});
test('reference import retries recover the retained destination through publication and cleanup',t=>{
 const {root,store}=fixture(t);
 const {id}=store.importBegin({expectedGameId:'garden',name:'reference.png',size:1},true);
 const input={expectedGameId:'garden',id};
 store.importChunk({...input,offset:0,base64:'eA=='},true);
 const replace=store.replace.bind(store);
 store.replace=(base,file,bytes)=>{
  if(file.path.startsWith('references/imported/'))throw new Error('publication interrupted');
  return replace(base,file,bytes);
 };
 assert.throws(()=>store.importFinish({...input,reference:true},true),/publication interrupted/);
 store.replace=replace;
 const cleanup=store.discardImport.bind(store);
 store.discardImport=()=>{throw new Error('cleanup interrupted');};
 assert.throws(()=>store.importFinish(input,true),/cleanup interrupted/);
 store.discardImport=cleanup;
 const published=store.importFinish(input,true);
 assert.match(published.path,/^references\/imported\//);
 assert.equal(readFileSync(join(root,published.path),'utf8'),'x');
 assert.equal(existsSync(join(root,'assets/imported')),false);
 assert.deepEqual(store.snapshot().imports,[]);
});
test('restore resumes after payload cleanup was interrupted without losing its receipt',t=>{
 const {root,store}=fixture(t),u=store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true);
 store.importChunk({expectedGameId:'garden',id:u.id,offset:0,base64:'eA=='},true);
 const file=store.importFinish({expectedGameId:'garden',id:u.id},true),trash=store.trash({expectedGameId:'garden',path:file.path,expectedVersion:file.version},true);
 const check=store.check.bind(store);let interrupted=true;
 store.check=(base,before)=>{if(interrupted&&before.path.endsWith('/receipt.json')&&existsSync(join(root,file.path))){interrupted=false;throw new Error('cleanup interrupted');}return check(base,before);};
 assert.throws(()=>store.restore({expectedGameId:'garden',id:trash.id},true),/interrupted/);
 assert.equal(store.restore({expectedGameId:'garden',id:trash.id},true).restored,true);
 assert.equal(readFileSync(join(root,file.path),'utf8'),'x');assert.deepEqual(store.snapshot().trash,[]);
});
test('file requests refuse changed code and baseline evidence from an older snapshot',t=>{
 const {root,store}=fixture(t);writeFileSync(join(root,'game.js'),'load("assets/hero.png")');let page=store.catalogue({});
 const request=()=>store.request({expectedGameId:'garden',token:page.token,keys:['file:assets/hero.png'],mode:'quote'});
 writeFileSync(join(root,'game.js'),'no asset references');assert.throws(request,/evidence changed/i);
 page=store.catalogue({});store.baseline({expectedGameId:'garden',expectedVersion:page.baselineVersion,expectedFiles:page.fileVersion},true);
 assert.throws(request,/evidence changed/i);
});
test('repeated requirement bindings share a bounded fingerprint read',t=>{
 const {root,store}=fixture(t);writeFileSync(join(root,'data/things.json'),JSON.stringify(Array.from({length:128},(_,i)=>({id:'r'+i,file:'assets/hero.png'}))));
 const read=store.file.bind(store);let reads=0;store.file=(base,path,...rest)=>{if(path==='assets/hero.png')reads++;return read(base,path,...rest);};
 const snapshot=store.snapshot();assert.equal(snapshot.rows.length,128);assert.equal(snapshot.rows.every(row=>row.state==='made'),true);
 assert.ok(reads<=2,`expected one shared binding read plus the asset scan, got ${reads}`);
});
test('requirement fingerprints stop at the shared count budget and report unavailable rows',t=>{
 const {root,store}=fixture(t);const rows=Array.from({length:129},(_,i)=>({id:'r'+i,file:`assets/r${i}.bin`}));
 for(const row of rows)writeFileSync(join(root,row.file),'x');
 writeFileSync(join(root,'data/things.json'),JSON.stringify(rows.slice(0,128)));writeFileSync(join(root,'data/needs.json'),JSON.stringify(rows.slice(128)));
 const snapshot=store.snapshot(),last=snapshot.rows.find(row=>row.id==='r128');assert.equal(last.state,'missing');assert.match(last.error,/count limit/);
});
test('trash refuses understated retained payload sizes before moving another file',t=>{
 const {root,store}=fixture(t);const publish=name=>{const u=store.importBegin({expectedGameId:'garden',name,size:3},true);store.importChunk({expectedGameId:'garden',id:u.id,offset:0,base64:'eHh4'},true);return store.importFinish({expectedGameId:'garden',id:u.id},true);};
 const a=publish('a.png'),trash=store.trash({expectedGameId:'garden',path:a.path,expectedVersion:a.version},true);
 const receiptPath=join(root,'.cadre/asset-trash',trash.id,'receipt.json'),receipt=JSON.parse(readFileSync(receiptPath));receipt.size=1;writeFileSync(receiptPath,JSON.stringify(receipt));
 const b=publish('b.png');assert.throws(()=>store.trash({expectedGameId:'garden',path:b.path,expectedVersion:b.version},true),/payload.*size|size.*payload/i);assert.equal(existsSync(join(root,b.path)),true);
});
test('empty receipt directories left after cleanup do not block future imports',t=>{
 const {root,store}=fixture(t);
 const createEmpty=i=>mkdirSync(join(root,'.cadre/catalogue-imports',`00000000-0000-0000-0000-${String(i).padStart(12,'0')}`),{recursive:true});
 for(let i=0;i<65;i++)createEmpty(i);
 assert.ok(store.importBegin({expectedGameId:'garden',name:'a.png',size:1},true).id);
 for(let i=65;i<128;i++)createEmpty(i);
 assert.throws(()=>store.importBegin({expectedGameId:'garden',name:'b.png',size:1},true),/directory limit/i);
});
test('a pending trash receipt with an unmoved original can be recovered through Restore',t=>{
 const {root,store}=fixture(t),path='assets/imported/pending.png';mkdirSync(join(root,'assets/imported'));writeFileSync(join(root,path),'x');
 const file=store.file(root,path),id='11111111-1111-1111-1111-111111111111',dir=join(root,'.cadre/asset-trash',id);mkdirSync(dir,{recursive:true});
 writeFileSync(join(dir,'receipt.json'),JSON.stringify({version:1,id,gameId:'garden',path,size:1,fingerprint:file.version,pending:true}));
 assert.equal(store.snapshot().trash.length,1);assert.equal(store.restore({expectedGameId:'garden',id},true).restored,true);
 assert.equal(readFileSync(join(root,path),'utf8'),'x');assert.deepEqual(store.snapshot().trash,[]);
});
test('empty imported files are refused before creating a trash receipt',t=>{
 const {root,store}=fixture(t),path='assets/imported/empty.png';mkdirSync(join(root,'assets/imported'));writeFileSync(join(root,path),'');
 assert.throws(()=>store.trash({expectedGameId:'garden',path,expectedVersion:store.file(root,path).version},true),/empty/i);
 assert.equal(existsSync(join(root,'.cadre/asset-trash')),false);
});
test('source scanning stops file reads at its aggregate text budget',t=>{
 const {root,store}=fixture(t);mkdirSync(join(root,'src'));for(let i=0;i<40;i++)writeFileSync(join(root,'src',String(i).padStart(2,'0')+'.js'),'x'.repeat(128*1024));
 const read=store.utf8.bind(store);let sourceReads=0;store.utf8=(base,path,...rest)=>{if(path.startsWith('src/'))sourceReads++;return read(base,path,...rest);};
 const result=store.scan(root);assert.equal(result.sourceComplete,false);assert.ok(sourceReads<=32,`read ${sourceReads} source files`);
});
