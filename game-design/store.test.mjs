import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, readdirSync, symlinkSync, linkSync, rmSync, existsSync } from 'node:fs';
import { tmpdir, hostname } from 'node:os';
import { spawnSync } from 'node:child_process';
import { join } from 'node:path';
import { DesignStore } from './store.mjs';
import { imageInfo } from './images.mjs';
const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jWZkAAAAASUVORK5CYII=', 'base64');
function fixture(t) {
 const root=mkdtempSync(join(tmpdir(),'cadre-design-'));t.after(()=>rmSync(root,{recursive:true,force:true}));
 const manifest={version:1,id:'garden',title:'Rain garden',engine:'web',notes:'NOTES.md',references:[],origin:{kind:'adopted'},custom:{keep:'yes'}};
 writeFileSync(join(root,'.cadre-game.json'),JSON.stringify(manifest,null,2));
 writeFileSync(join(root,'NOTES.md'),'A project preamble.\n\n## Overview\n\nGrow a garden.\n\n## Rules\n\nKeep project rules.\n\n## Custom chapter\n\nKeep this too.\n');
 writeFileSync(join(root,'CLAUDE.md'),'Project owns instructions.\n');writeFileSync(join(root,'AGENTS.md'),'Keep the build command.\n');
 return {root,store:new DesignStore(root),manifest};
}
function section(snapshot,title){const s=snapshot.notes.sections.find(s=>s.title===title);assert.ok(s,`chapter ${title}`);return s;}
test('unrelated title saves refuse numeric tokens that would silently change',t=>{
 const {root,store}=fixture(t),path=join(root,'.cadre-game.json');
 for(const number of ['9007199254740990.5','1e-400','1.234567890123456789']){
  const original=JSON.stringify(fixtureManifest()).slice(0,-1)+',"unknown":'+number+'}';writeFileSync(path,original);
  assert.throws(()=>store.read(),/number|represent|JSON/i);assert.equal(readFileSync(path,'utf8'),original);
 }
 function fixtureManifest(){return {version:1,id:'garden',title:'Garden',engine:'web',notes:'NOTES.md',references:[]};}
});
test('a committed edit reports its saved state when refreshing another source fails',t=>{
 const {root,store}=fixture(t),before=store.read();mkdirSync(join(root,'data'));writeFileSync(join(root,'data/values.json'),Buffer.from([255]));
 assert.throws(()=>store.metadata({expectedVersion:before.manifestVersion,patch:{title:'Saved title'}},true),error=>error.code==='EDIT_SAVED_REFRESH_FAILED'&&/saved/i.test(error.message));
 assert.equal(JSON.parse(readFileSync(join(root,'.cadre-game.json'),'utf8')).title,'Saved title');
});
test('unknown retained directory entries count toward attachment admission',t=>{
 const {root,store}=fixture(t);mkdirSync(join(root,'references/cadre-design'),{recursive:true});
 for(let i=0;i<96;i++)writeFileSync(join(root,'references/cadre-design',`unknown-${i}`),'unowned');
 const before=store.read();assert.throws(()=>store.image({expectedVersion:before.manifestVersion,kind:'reference',base64:png.toString('base64')},true),/96|limit/i);
 assert.equal(readdirSync(join(root,'references/cadre-design')).length,96);assert.equal(store.read().manifest.references.length,0);
});
test('PNG metadata mentioning the animation chunk name does not mark an image animated',()=>{
 const chunk=Buffer.alloc(16);chunk.writeUInt32BE(4,0);chunk.write('tEXt',4);chunk.write('acTL',8);
 const staticPng=Buffer.concat([png.subarray(0,-12),chunk,png.subarray(-12)]);
 assert.equal(imageInfo(staticPng).mime,'image/png');
});
test('reads actual game files and saving one chapter preserves unrelated concurrent notes and instructions',t=>{
 const {root,store}=fixture(t);const before=store.read();assert.ok(before,'loads actual files');
 const old=section(before,'Overview');writeFileSync(join(root,'NOTES.md'),readFileSync(join(root,'NOTES.md'),'utf8')+'\n## External\n\nA newer agent note.\n');
 store.notes({expectedGameId:'garden',expectedPath:'NOTES.md',title:old.title,expected:old.text,text:'\nPlant seeds and wait for rain.\n\n'},true);
 const notes=readFileSync(join(root,'NOTES.md'),'utf8');assert.match(notes,/Plant seeds/);assert.match(notes,/A newer agent note/);assert.match(notes,/Keep project rules/);assert.match(notes,/Keep this too/);assert.ok(notes.startsWith('A project preamble.'));
 assert.equal(readFileSync(join(root,'CLAUDE.md'),'utf8'),'Project owns instructions.\n');assert.equal(readFileSync(join(root,'AGENTS.md'),'utf8'),'Keep the build command.\n');
});
test('same-chapter external edits refuse and preserve the external file',t=>{
 const {root,store}=fixture(t);const s=store.read();assert.ok(s);const old=section(s,'Overview');
 const external=readFileSync(join(root,'NOTES.md'),'utf8').replace('Grow a garden.','A different game.');writeFileSync(join(root,'NOTES.md'),external);
 assert.throws(()=>store.notes({expectedGameId:'garden',expectedPath:'NOTES.md',title:'Overview',expected:old.text,text:'Replace it'},true),/changed/i);assert.equal(readFileSync(join(root,'NOTES.md'),'utf8'),external);
});
test('metadata persists names, genre, style, languages and leaderboard plans without changing identity or unknown keys',t=>{
 const {root,store}=fixture(t);const s=store.read();assert.ok(s);
 const patch={title:'Rain and stars',names:{en:'Rain and stars',ja:'雨と星'},design:{genre:'puzzle',artStyle:'Paper-cut shapes',languages:['en','ja'],leaderboards:[{id:'harvest',names:{en:'Harvest',ja:'収穫'},order:'higher',aggregation:'run',min:0,max:1000}]}};
 store.metadata({expectedVersion:s.manifestVersion,patch},true);
 const m=JSON.parse(readFileSync(join(root,'.cadre-game.json'),'utf8'));assert.equal(m.title,'Rain and stars');assert.deepEqual(m.names,patch.names);assert.deepEqual(m.design,{version:1,...patch.design});assert.equal(m.id,'garden');assert.deepEqual(m.origin,{kind:'adopted'});assert.deepEqual(m.custom,{keep:'yes'});
 assert.equal(store.read().manifest.title,'Rain and stars');
});
test('metadata conflicts, identity patches, invalid languages, duplicate boards and unsupported design versions never rewrite files',t=>{
 const {root,store}=fixture(t);const s=store.read();assert.ok(s);const path=join(root,'.cadre-game.json');const original=readFileSync(path,'utf8');
 for(const patch of [{id:'another'},{names:{'../en':'Bad'}},{design:{languages:['en','en']}},{design:{leaderboards:[{id:'a',names:{en:'A'},order:'higher',aggregation:'run',min:0,max:1},{id:'a',names:{en:'B'},order:'lower',aggregation:'total',min:0,max:2}]}},{design:{leaderboards:[{id:'bad',names:{en:'Bad'},order:'higher',aggregation:'run',min:2,max:1}]}}]) {assert.throws(()=>store.metadata({expectedVersion:s.manifestVersion,patch},true));assert.equal(readFileSync(path,'utf8'),original);}
 writeFileSync(path,original+' ');assert.throws(()=>store.metadata({expectedVersion:s.manifestVersion,patch:{title:'Stale'}},true),/changed/i);assert.equal(readFileSync(path,'utf8'),original+' ');
 const future={...s.manifest,design:{version:99,unknown:'future'}};writeFileSync(path,JSON.stringify(future));const f=store.read();assert.ok(f);assert.throws(()=>store.metadata({expectedVersion:f.manifestVersion,patch:{design:{genre:'puzzle'}}},true),/version|supported/i);assert.deepEqual(JSON.parse(readFileSync(path,'utf8')),future);
});
test('values edit the actual JSON and reject stale, non-finite or invalid input without data loss',t=>{
 const {root,store}=fixture(t);mkdirSync(join(root,'data'));writeFileSync(join(root,'data/values.json'),' {"speed":2,"custom":{"keep":true},"__proto__":{"value":3}}\n');
 const s=store.read();assert.ok(s);store.values({expectedGameId:'garden',expectedVersion:s.values.version,text:'{"speed":4,"custom":{"keep":true},"__proto__":{"value":3}}'},true);
 assert.equal(JSON.parse(readFileSync(join(root,'data/values.json'),'utf8')).speed,4);const current=readFileSync(join(root,'data/values.json'),'utf8');
 assert.throws(()=>store.values({expectedGameId:'garden',expectedVersion:s.values.version,text:'{}'},true),/changed/i);assert.equal(readFileSync(join(root,'data/values.json'),'utf8'),current);
 const next=store.read();for(const text of ['no JSON','{"x":1e999}']){assert.throws(()=>store.values({expectedGameId:'garden',expectedVersion:next.values.version,text},true));assert.equal(readFileSync(join(root,'data/values.json'),'utf8'),current);}
});
test('absent values are created only by an explicit save',t=>{const {root,store}=fixture(t);const s=store.read();assert.ok(s);assert.equal(s.values.version,null);assert.equal(existsSync(join(root,'data')),false);store.values({expectedGameId:'garden',expectedVersion:null,text:'{"speed":2}'},true);assert.equal(JSON.parse(readFileSync(join(root,'data/values.json'),'utf8')).speed,2);});
test('read-only writes, path escape, linked files and hardlinked write targets are refused',async t=>{
 const {root,store}=fixture(t);const s=store.read();assert.ok(s);const original=readFileSync(join(root,'.cadre-game.json'),'utf8');
 assert.throws(()=>store.metadata({expectedVersion:s.manifestVersion,patch:{title:'Denied'}},false),/read.only|write|permission/i);assert.equal(readFileSync(join(root,'.cadre-game.json'),'utf8'),original);
 for(const game of ['../outside','/tmp','C:/tmp','a\\b','\0'])assert.throws(()=>store.read(game));
 const other=mkdtempSync(join(tmpdir(),'cadre-design-outside-'));t.after(()=>rmSync(other,{recursive:true,force:true}));writeFileSync(join(other,'NOTES.md'),'External');
 rmSync(join(root,'NOTES.md'));
 await t.test('file symlink reads are refused',sub=>{
  try{symlinkSync(join(other,'NOTES.md'),join(root,'NOTES.md'));}catch(error){if(process.platform==='win32'&&error.code==='EPERM'){sub.skip('Windows file symlinks require an unavailable privilege.');return;}throw error;}
  assert.throws(()=>store.read(),/link|regular/i);assert.equal(readFileSync(join(other,'NOTES.md'),'utf8'),'External');
 });
 rmSync(join(root,'NOTES.md'),{force:true});linkSync(join(other,'NOTES.md'),join(root,'NOTES.md'));assert.throws(()=>store.notes({expectedGameId:'garden',expectedPath:'NOTES.md',title:'Overview',expected:null,text:'No'},true),/link/i);assert.equal(readFileSync(join(other,'NOTES.md'),'utf8'),'External');
});
test('uploaded covers and references are real files; caption, order and removal retain every image',t=>{
 const {root,store}=fixture(t);let s=store.read();assert.ok(s);store.image({expectedVersion:s.manifestVersion,kind:'cover',base64:png.toString('base64'),caption:''},true);s=store.read();assert.ok(s.manifest.cover);assert.deepEqual(readFileSync(join(root,s.manifest.cover.path)),png);
 store.image({expectedVersion:s.manifestVersion,kind:'reference',base64:png.toString('base64'),caption:'Paper garden'},true);s=store.read();const ref=s.manifest.references[0];assert.ok(ref);assert.equal(ref.caption,'Paper garden');assert.deepEqual(readFileSync(join(root,ref.path)),png);
 store.references({expectedVersion:s.manifestVersion,action:'caption',id:ref.id,caption:'New direction'},true);s=store.read();assert.equal(s.manifest.references[0].caption,'New direction');
 store.references({expectedVersion:s.manifestVersion,action:'remove',id:ref.id},true);assert.equal(store.read().manifest.references.length,0);assert.deepEqual(readFileSync(join(root,ref.path)),png);
});
test('invalid or oversized image input and stale image uploads never create attachments',t=>{const {root,store}=fixture(t);const s=store.read();assert.ok(s);for(const base64 of [Buffer.from('<svg/>').toString('base64'),Buffer.alloc(513*1024).toString('base64')]){assert.throws(()=>store.image({expectedVersion:s.manifestVersion,kind:'cover',base64},true));}assert.equal(existsSync(join(root,'references')),false);assert.throws(()=>store.image({expectedVersion:'stale',kind:'cover',base64:png.toString('base64')},true),/changed/i);assert.equal(existsSync(join(root,'references')),false);});
test('preexisting plugin lock refuses a save and is retained',t=>{const {root,store}=fixture(t);const s=store.read();assert.ok(s);writeFileSync(join(root,'.cadre-design.lock'),'Another operation');assert.throws(()=>store.metadata({expectedVersion:s.manifestVersion,patch:{title:'Locked'}},true),/lock|another/i);assert.equal(readFileSync(join(root,'.cadre-design.lock'),'utf8'),'Another operation');});
test('manifest instruction paths are refused, while a game subfolder owns its own notes and values',t=>{
 const {root,store,manifest}=fixture(t);for(const notes of ['CLAUDE.md','AGENTS.md','../NOTES.md']){writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({...manifest,notes}));assert.throws(()=>store.read(),/notes|relative/i);}
 mkdirSync(join(root,'games'));mkdirSync(join(root,'games','nested'));writeFileSync(join(root,'games','nested','.cadre-game.json'),JSON.stringify(manifest));writeFileSync(join(root,'games','nested','NOTES.md'),'## Overview\nNested');const snapshot=store.read('games/nested');store.notes({expectedGameId:'garden',expectedPath:'NOTES.md',game:'games/nested',title:'Overview',expected:snapshot.notes.sections[0].text,text:'Edited nested'},true);assert.match(readFileSync(join(root,'games/nested/NOTES.md'),'utf8'),/Edited nested/);assert.match(readFileSync(join(root,'NOTES.md'),'utf8'),/Grow a garden/);
});
test('ambiguous unknown JSON and unsafe integers never silently round or discard project metadata',t=>{
 const {root,store}=fixture(t);const path=join(root,'.cadre-game.json'),original=readFileSync(path,'utf8');
 for(const extra of ['"unknown":9007199254740993','"unknown":{"a":1,"a":2}']){const content=original.trim().slice(0,-1)+','+extra+'}';writeFileSync(path,content);assert.throws(()=>store.read(),/unique|safe|JSON/i);assert.equal(readFileSync(path,'utf8'),content);}
 writeFileSync(path,original);mkdirSync(join(root,'data'));writeFileSync(join(root,'data/values.json'),'{"huge":9007199254740993}');const snapshot=store.read();assert.match(snapshot.values.error,/safe/i);assert.equal(snapshot.values.text,'{"huge":9007199254740993}');assert.throws(()=>store.values({expectedGameId:'garden',expectedVersion:snapshot.values.version,text:snapshot.values.text},true),/safe/i);
});
test('unlinked uploads are discoverable and explicitly reusable without copying or deleting images',t=>{
 const {root,store,manifest}=fixture(t);store.image({expectedVersion:store.read().manifestVersion,kind:'cover',base64:png.toString('base64')},true);const saved=store.read(),upload=saved.uploads[0];writeFileSync(join(root,'.cadre-game.json'),JSON.stringify(manifest));const unlinked=store.read();assert.equal(unlinked.uploads.length,1);assert.equal(unlinked.manifest.cover,undefined);store.image({expectedVersion:unlinked.manifestVersion,kind:'reference',reuse:upload.path,caption:'Recovered upload'},true);assert.equal(store.read().manifest.references[0].path,upload.path);assert.equal(readdirSync(join(root,'references/cadre-design')).length,1);
});
test('oversized pixel headers and retained-file quota are refused before image writes',t=>{
 const {root,store}=fixture(t),tooWide=Buffer.from(png);tooWide.writeUInt32BE(65535,16);assert.throws(()=>store.image({expectedVersion:store.read().manifestVersion,kind:'cover',base64:tooWide.toString('base64')},true),/pixel/i);assert.equal(existsSync(join(root,'references')),false);
 mkdirSync(join(root,'references/cadre-design'),{recursive:true});for(let i=0;i<97;i++)writeFileSync(join(root,'references/cadre-design',`unknown-${i}`),'not ours');assert.match(store.read().uploadsError,/96/);assert.throws(()=>store.image({expectedVersion:store.read().manifestVersion,kind:'cover',base64:png.toString('base64')},true),/96/);
});
test('explicit recovery removes only a verified stopped local owner; live and unknown owners remain',t=>{
 const {root,store}=fixture(t),lock=join(root,'.cadre-design.lock');writeFileSync(lock,JSON.stringify({pid:process.pid,host:hostname(),token:'live'}));assert.throws(()=>store.recoverLock({},true),/running/i);assert.ok(existsSync(lock));writeFileSync(lock,'unknown');assert.throws(()=>store.recoverLock({},true),/retained/i);assert.ok(existsSync(lock));
 // A child that has exited supplies an actual local process identity, rather than a guessed PID.
 const dead=spawnSync(process.execPath,['-e','process.exit(0)']);assert.equal(dead.status,0);writeFileSync(lock,JSON.stringify({pid:dead.pid,host:hostname(),token:'dead'}));assert.deepEqual(store.recoverLock({},true),{recovered:true});assert.equal(existsSync(lock),false);
});
test('a late manifest conflict retains the completed image, preserves external edits and exposes explicit reuse',t=>{
 const {root,store}=fixture(t),snapshot=store.read(),replace=store.replace.bind(store);let raced=false;
 store.replace=(game,before,bytes)=>{if(before.path==='.cadre-game.json'&&!raced){raced=true;const path=join(root,before.path),external=JSON.parse(readFileSync(path,'utf8'));external.title='External title';writeFileSync(path,JSON.stringify(external));}return replace(game,before,bytes);};
 assert.throws(()=>store.image({expectedVersion:snapshot.manifestVersion,kind:'reference',base64:png.toString('base64')},true),/changed/i);const after=store.read();assert.equal(after.manifest.title,'External title');assert.equal(after.manifest.references.length,0);assert.equal(after.uploads.length,1);assert.deepEqual(readFileSync(join(root,after.uploads[0].path)),png);assert.equal(existsSync(join(root,'.cadre-design.lock')),false);
});
test('a valid sibling game and linked game directory cannot be selected outside the authorized root',t=>{
 const {root,store,manifest}=fixture(t),parent=mkdtempSync(join(tmpdir(),'cadre-design-boundary-'));t.after(()=>rmSync(parent,{recursive:true,force:true}));const inside=join(parent,'inside'),outside=join(parent,'outside');mkdirSync(inside);mkdirSync(outside);writeFileSync(join(outside,'.cadre-game.json'),JSON.stringify(manifest));writeFileSync(join(outside,'NOTES.md'),'## Overview\nOutside private design');const confined=new DesignStore(inside);assert.throws(()=>confined.read('../outside'),/relative/i);symlinkSync(outside,join(root,'linked-game'),process.platform==='win32'?'junction':'dir');assert.throws(()=>store.read('linked-game'),/link/i);
});
test('a real-format image with excessive byte length is refused before creating uploads',t=>{const {root,store}=fixture(t);const bytes=Buffer.concat([png,Buffer.alloc(513*1024)]);assert.throws(()=>store.image({expectedVersion:store.read().manifestVersion,kind:'cover',base64:bytes.toString('base64')},true),/bounded|512|image/i);assert.equal(existsSync(join(root,'references')),false);});

test('a changed game identity or notes path cannot redirect a retained chapter draft',t=>{
 const {root,store,manifest}=fixture(t),before=store.read(),draft={expectedGameId:manifest.id,expectedPath:manifest.notes,title:'Overview',expected:section(before,'Overview').text,text:'Retained draft'};
 mkdirSync(join(root,'design'));writeFileSync(join(root,'design/NOTES.md'),before.notes.text);writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({...manifest,notes:'design/NOTES.md'}));
 assert.throws(()=>store.notes(draft,true),/target|identity|path|changed/i);assert.equal(readFileSync(join(root,'design/NOTES.md'),'utf8'),before.notes.text);
 writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({...manifest,id:'another-game'}));assert.throws(()=>store.notes(draft,true),/target|identity|changed/i);assert.throws(()=>store.values({expectedGameId:manifest.id,expectedVersion:null,text:'{}'},true),/identity|changed/i);assert.equal(existsSync(join(root,'data/values.json')),false);
});
test('a damaged retained image warns without blocking notes, values or metadata saves',t=>{
 const {root,store}=fixture(t);mkdirSync(join(root,'references/cadre-design'),{recursive:true});const damaged=join(root,'references/cadre-design',`${'a'.repeat(64)}.png`);writeFileSync(damaged,'broken image');
 const before=store.read();assert.match(before.uploadsError,/image|PNG|JPEG|WebP/i);assert.deepEqual(before.uploads,[]);
 const saved=store.metadata({expectedVersion:before.manifestVersion,patch:{title:'Still editable'}},true);assert.equal(saved.manifest.title,'Still editable');assert.match(saved.uploadsError,/image|PNG|JPEG|WebP/i);
 const notes=store.notes({expectedGameId:'garden',expectedPath:'NOTES.md',title:'Overview',expected:section(saved,'Overview').text,text:'Still editable notes'},true);assert.match(notes.notes.text,/Still editable/);
 assert.equal(store.values({expectedGameId:'garden',expectedVersion:null,text:'{}'},true).values.text,'{}');assert.throws(()=>store.image({expectedVersion:saved.manifestVersion,kind:'cover',base64:png.toString('base64')},true));assert.equal(readFileSync(damaged,'utf8'),'broken image');
});

test('malformed or future design fields remain readable without being normalized by the form',t=>{
 const {root,store,manifest}=fixture(t),path=join(root,'.cadre-game.json');
 for(const design of [{version:1,languages:'en'},{version:1,leaderboards:[null]},{version:7,languages:{future:true}}]){writeFileSync(path,JSON.stringify({...manifest,design}));const snapshot=store.read();assert.match(snapshot.metadataError,/language|board|version|support|valid/i);assert.deepEqual(snapshot.manifest.design,design);assert.match(snapshot.notes.text,/Grow a garden/);}
});
test('known-field metadata edits preserve unknown design and stable-ID leaderboard fields',t=>{
 const {root,store,manifest}=fixture(t),path=join(root,'.cadre-game.json'),board={id:'harvest',names:{en:'Harvest'},order:'higher',aggregation:'run',min:0,max:100,unknownBoard:{keep:true}};
 writeFileSync(path,JSON.stringify({...manifest,design:{version:1,languages:['en'],futureField:{keep:['yes']},leaderboards:[board]}}));const before=store.read();assert.equal(before.metadataError,null);
 store.metadata({expectedVersion:before.manifestVersion,patch:{design:{genre:'strategy',leaderboards:[{id:board.id,names:board.names,order:board.order,aggregation:board.aggregation,min:1,max:200}]}}},true);
 const after=JSON.parse(readFileSync(path,'utf8'));assert.deepEqual(after.design.futureField,{keep:['yes']});assert.deepEqual(after.design.leaderboards[0].unknownBoard,{keep:true});assert.deepEqual(after.design.languages,['en']);assert.equal(after.design.genre,'strategy');
});
