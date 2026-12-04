import { readdirSync, opendirSync, lstatSync, mkdirSync, renameSync, unlinkSync, rmdirSync } from 'node:fs';
import { join, extname, posix } from 'node:path';
import { createHash, randomUUID } from 'node:crypto';
import { DesignStore } from './store.mjs';
import { parseJSON, object } from './json.mjs';
import { imageInfo } from './images.mjs';
const RECEIPT_LIMIT=32768;
const MAX_FILE=4*1024*1024, PAGE=2, STAGING='.cadre/catalogue-imports', TRASH='.cadre/asset-trash', BASELINE='.cadre/asset-catalogue.json';
const SOURCES={things:'data/things.json',needs:'data/needs.json',assets:'assets.json'};
const KINDS=['image','model','sound','music','video','other'];
const EXTENSIONS=new Set(['.png','.jpg','.jpeg','.webp','.gif','.svg','.ase','.aseprite','.glb','.gltf','.bin','.fbx','.obj','.stl','.ply','.blend','.wav','.mp3','.ogg','.flac','.m4a','.mp4','.webm','.hdr','.exr','.ktx2']);
const CODE=new Set(['.js','.mjs','.cjs','.ts','.jsx','.tsx','.html','.css','.gd','.cs','.rs','.lua','.shader','.gdshader','.json','.txt','.gltf']);
const snapshots=new Map();
const fail=message=>{throw new Error(message);};
const digest=bytes=>createHash('sha256').update(bytes).digest('hex');
const json=value=>Buffer.from(JSON.stringify(value,null,2)+'\n');
// eslint-disable-next-line no-control-regex -- Reject non-text controls while preserving tabs and line breaks.
function text(value,label,max=2000,empty=true){if(typeof value!=='string'||value.length>max||/[\0-\x08\x0b\x0c\x0e-\x1f]/.test(value)||(!empty&&!value.trim()))fail(`Use a valid ${label}.`);return value;}
function relative(value){text(value,'relative project path',512,false);if(/[\\:\0]/.test(value)||value.startsWith('/')||value.split('/').some(p=>!p||p==='.'||p==='..'))fail('Choose a safe relative project path.');return value;}
function id(value){if(typeof value!=='string'||!/^[a-zA-Z0-9][a-zA-Z0-9_-]{0,79}$/.test(value))fail('Use a stable ID with letters, digits, underscores or hyphens.');return value;}
function token(value){if(typeof value!=='string'||!/^[a-f0-9-]{36}$/.test(value))fail('The import, trash receipt or snapshot ID is invalid.');return value;}
function kind(path){const ext=extname(path).toLowerCase();return ['.png','.jpg','.jpeg','.webp','.gif','.svg','.ase','.aseprite','.hdr','.exr','.ktx2'].includes(ext)?'image':['.glb','.gltf','.fbx','.obj','.stl','.ply','.blend'].includes(ext)?'model':['.wav','.mp3','.ogg','.flac','.m4a'].includes(ext)?'sound':['.mp4','.webm'].includes(ext)?'video':'other';}
function refs(value){if(!Array.isArray(value)||value.length>8)fail('Use up to eight project reference paths.');return value.map(ref=>{if(typeof ref==='string')return relative(ref);if(!object(ref))fail('Use a reference path or reference object.');relative(ref.path);if(ref.caption!==undefined)text(ref.caption,'reference caption',500);return ref.path;});}
function fileOf(row){if(row.file!==undefined)return relative(row.file);if(row.look?.file!==undefined)return relative(row.look.file);return null;}
function validRow(row,asset=false){
 if(!object(row))fail('Each catalogue row must be an object.');if(asset){relative(row.path);text(row.description??'','asset description');return;}
 id(row.id);for(const field of ['name','group','make'])if(row[field]!==undefined)text(row[field],field,field==='make'?500:160);
 if(row.description!==undefined)text(row.description,'description');if(row.kind!==undefined&&!KINDS.includes(row.kind))fail('This asset kind is unsupported.');
 if(row.final===false&&row.state==='final')fail('Conflicting Final declarations need repair in the source file.');if(row.file!==undefined&&row.look?.file!==undefined&&row.file!==row.look.file)fail('Conflicting file bindings need repair in the source file.');if(row.look!==undefined&&!object(row.look))fail('This thing look is unsupported.');fileOf(row);if(row.references!==undefined)refs(row.references);
 for(const field of ['final','placeholder'])if(row[field]!==undefined&&typeof row[field]!=='boolean')fail(`Use an explicit ${field} boolean.`);
 if(row.state!==undefined&&!['missing','placeholder','made','final'].includes(row.state))fail('This declared asset state is unsupported.');
}
/** Same authorized root, cooperative lock, bounded fd reads and CAS replacement as Game Design. */
export class CatalogueStore extends DesignStore {
 identity(root,expected){const {manifest}=this.manifest(root);if(manifest.id!==expected)fail('The game identity changed. Keep your draft and refresh.');return manifest;}
 source(root,source){
  if(!Object.hasOwn(SOURCES,source))fail('Choose things, needs or assets.');const file=this.utf8(root,SOURCES[source],256*1024);
  const value=file.text===null?{version:1,[source]:[]}:parseJSON(file.text),rows=Array.isArray(value)?value:value?.[source];
  if(!Array.isArray(rows)||rows.length>128||(!Array.isArray(value)&&(!object(value)||(value.version!==undefined&&value.version!==1))))fail(`${SOURCES[source]} has an unsupported catalogue shape or version. Its contents were kept.`);
  const ids=new Set();for(const row of rows){validRow(row,source==='assets');const key=source==='assets'?row.path:row.id;if(ids.has(key))fail(`${SOURCES[source]} has duplicate row identities.`);ids.add(key);}
  return {file,value,rows};
 }
 baselineFile(root){const file=this.utf8(root,BASELINE,256*1024);if(file.text===null)return {file,value:null};const value=parseJSON(file.text);if(!object(value)||value.version!==1||typeof value.gameId!=='string'||!object(value.files)||Object.keys(value.files).length>512)fail('The saved file baseline is invalid or unsupported.');for(const [path,hash] of Object.entries(value.files)){relative(path);if(typeof hash!=='string'||!/^[a-f0-9]{64}$/.test(hash))fail('The saved file baseline has an invalid fingerprint.');}return {file,value};}
 walk(root,start,visit,warnings,limits){
  const walk=(path,depth)=>{if(depth>12){warnings.push(`${path}: directory-depth limit reached.`);return;}let entries;try{this.path(root,path,true);entries=readdirSync(join(root,path),{withFileTypes:true});}catch(error){if(error.code!=='ENOENT')warnings.push(`${path||'.'}: ${error.message}`);return;}
   entries.sort((a,b)=>a.name.localeCompare(b.name));for(const entry of entries){if(++limits.entries>2048){warnings.push('Directory-entry limit reached.');return;}if(['.git','.cadre','node_modules','target','dist','build','.godot'].includes(entry.name))continue;const next=path?`${path}/${entry.name}`:entry.name;
    if(entry.isSymbolicLink()){warnings.push(`${next}: linked paths were skipped.`);continue;}if(entry.isDirectory()){if(!start&&['assets','public/assets','references'].includes(next))continue;walk(next,depth+1);}else if(entry.isFile())visit(next);else warnings.push(`${next}: non-regular file was skipped.`);
   }
  };walk(start,0);
 }
 scan(root){
  const warnings=[],files=[];let bytes=0;const limits={entries:0};
  for(const start of ['assets','public/assets'])this.walk(root,start,path=>{if(path.length>512){warnings.push('An asset path exceeds 512 characters.');return;}if(/(?:^|\/)(?:assets\.json|licen[cs]e(?:\.[^/]*)?|copying|notice)$/i.test(path)||/\.(?:import|uid)$/i.test(path))return;
   if(files.length>=512){if(!warnings.includes('Asset-file limit reached.'))warnings.push('Asset-file limit reached.');return;}
   try{const stat=lstatSync(this.path(root,path));if(stat.size>MAX_FILE||bytes+stat.size>64*1024*1024)throw new Error('Fingerprint size limit reached.');const file=this.file(root,path,MAX_FILE);bytes+=file.bytes.length;files.push({path,kind:kind(path),size:file.bytes.length,mtime:stat.mtimeMs,version:file.version,code:[]});}
   catch(error){warnings.push(`${path}: ${error.message}`);files.push({path,kind:kind(path),size:null,mtime:null,version:null,code:[]});}
  },warnings,limits);
  const assetComplete=warnings.length===0,sourceWarnings=[];let sourceCount=0,sourceBytes=0;
  const visitSource=path=>{if(Object.values(SOURCES).includes(path)||path==='.cadre-game.json'||!CODE.has(extname(path).toLowerCase()))return;
   if(++sourceCount>512){if(!sourceWarnings.includes('Source-file limit reached.'))sourceWarnings.push('Source-file limit reached.');return;}
   try{const remaining=4*1024*1024-sourceBytes;if(remaining<=0)throw new Error('Source-text total limit reached.');const file=this.utf8(root,path,Math.min(128*1024,remaining));sourceBytes+=file.bytes?.length??0;
    for(const asset of files){if(asset.code.length>=3)continue;const local=posix.relative(posix.dirname(path),asset.path),aliases=[asset.path,'./'+asset.path,local,local.startsWith('.')?local:'./'+local];if(asset.path.startsWith('public/'))aliases.push(asset.path.slice(7),'./'+asset.path.slice(7),'/'+asset.path.slice(7));if(aliases.some(alias=>['"',"'",'`'].some(quote=>file.text?.includes(quote+alias+quote))))asset.code.push(path);}
   }catch(error){sourceWarnings.push(`${path}: ${error.message}`);}
  };this.walk(root,'',visitSource,sourceWarnings,{entries:0});for(const file of files)if(extname(file.path).toLowerCase()==='.gltf')visitSource(file.path);
  const complete=assetComplete&&sourceWarnings.length===0;for(const file of files)file.usage=file.code.length?'used':complete?'unused':'unknown';
  return {files:files.sort((a,b)=>a.path.localeCompare(b.path)),warnings:[...warnings,...sourceWarnings].slice(0,32),assetComplete,sourceComplete:complete};
 }
 receipts(root,base){
  let directory;
  try{directory=opendirSync(this.path(root,base,true));}catch(error){if(error.code==='ENOENT')return [];throw error;}
  const entries=[];
  try {
   for(let entry=directory.readSync();entry;entry=directory.readSync()){
    // Leave room for empty directories from interrupted cleanup while bounding enumeration.
    if(entries.length>=128)fail('Retained catalogue directory limit reached. Manage retained files outside the editor.');
    entries.push(entry);
   }
  } finally {
   directory.closeSync();
  }
  const results=[];
  for(const entry of entries){token(entry.name);if(!entry.isDirectory()||entry.isSymbolicLink())fail('Retained catalogue receipts must be regular directories.');const children=readdirSync(this.path(root,`${base}/${entry.name}`,true));if(children.length===0)continue;const receipt=this.utf8(root,`${base}/${entry.name}/receipt.json`,RECEIPT_LIMIT);if(!receipt.text)fail('A retained catalogue receipt is incomplete.');const value=parseJSON(receipt.text,RECEIPT_LIMIT);if(!object(value)||value.version!==1||value.id!==entry.name||typeof value.gameId!=='string'||!Number.isSafeInteger(value.size)||value.size<1||value.size>MAX_FILE)fail('A retained catalogue receipt is unsupported.');if(base===TRASH)this.imported(value.path);let retainedSize=0;if(children.length>258)fail('Retained import part limit reached.');for(const child of children){if(child!=='receipt.json'&&child!=='payload'&&!/^part-\d{3}$/.test(child))fail('An unexpected retained catalogue file needs inspection outside the editor.');const stat=lstatSync(this.path(root,`${base}/${entry.name}/${child}`));if(!stat.isFile()||stat.nlink!==1)fail('Linked retained catalogue files are refused.');retainedSize+=stat.size;}if(retainedSize>MAX_FILE+RECEIPT_LIMIT)fail('Retained catalogue data exceeds its per-file limit.');results.push({...value,retainedSize});}
  if(results.length>64)fail('Retained catalogue receipt limit reached. Manage retained files outside the editor.');
  if(base===TRASH)for(const item of results){const payload=this.file(root,`${base}/${item.id}/payload`,MAX_FILE);if(payload.bytes?.length!==item.size){if((!item.restoring&&!item.pending)||payload.version!==null)fail('The retained trash payload size does not match its receipt.');const restored=this.file(root,item.path,MAX_FILE);if(restored.version!==item.fingerprint||restored.bytes?.length!==item.size)fail('The retained trash payload size does not match its receipt.');}}
  if(results.reduce((sum,item)=>sum+item.retainedSize,0)>(base===STAGING?8:64)*1024*1024+64*RECEIPT_LIMIT)fail('Retained catalogue storage quota reached.');return results;
 }
 snapshot(game=''){
  const root=this.root(game),{manifest,file:manifestFile}=this.manifest(root),sources={},rows=[],referenceCache=new Map();let referenceBytes=0,referenceReads=0;
  const referenceInfo=path=>{if(referenceCache.has(path))return referenceCache.get(path);const info={path,version:null};try{if(referenceReads>=128)throw new Error('Reference fingerprint count limit reached.');referenceReads++;const remaining=64*1024*1024-referenceBytes;if(remaining<=0)throw new Error('Reference fingerprint byte limit reached.');const file=this.file(root,path,Math.min(MAX_FILE,remaining));referenceBytes+=file.bytes?.length??0;info.version=file.version;}catch(error){info.error=error.message.slice(0,160);}referenceCache.set(path,info);return info;};for(const source of Object.keys(SOURCES)){
   try{const doc=this.source(root,source);sources[source]={path:SOURCES[source],version:doc.file.version,error:null};if(source==='assets')continue;
    for(const row of doc.rows){const file=fileOf(row);let available=false,problem=null,fileVersion=null;if(file){const info=referenceInfo(file);fileVersion=info.version;available=fileVersion!==null;problem=info.error??null;}
     const placeholder=row.placeholder===true||row.state==='placeholder'||row.look?.kind==='code'||typeof row.look?.code==='string';
     rows.push({key:`${source==='things'?'thing':'need'}:${row.id}`,source,id:row.id,name:row.name||row.id,group:row.group||'Ungrouped',kind:row.kind||(file?kind(file):'other'),description:row.description||'',file,fileVersion,make:row.make||'',references:row.references?refs(row.references):[],referenceFiles:row.references?refs(row.references).map(referenceInfo):[],final:row.final===true||row.state==='final',placeholder,state:placeholder?'placeholder':available?'made':'missing',error:problem?.slice(0,500)??null});
    }
   }catch(error){let version=null;try{version=this.file(root,SOURCES[source],256*1024).version;}catch{ /* Invalid source remains untouched. */ }sources[source]={path:SOURCES[source],version,error:error.message.slice(0,500)};}
  }
  const scanned=this.scan(root);let baselineVersion=null,baseline=null;try{const loaded=this.baselineFile(root);baselineVersion=loaded.file.version;if(loaded.value&&loaded.value.gameId!==manifest.id)throw new Error('The baseline belongs to another game.');baseline=loaded.value;}catch(error){scanned.warnings.push(error.message);}
  let descriptions=[];try{descriptions=this.source(root,'assets').rows;}catch{ /* The source warning above explains why description edits are unavailable. */ }
  for(const file of scanned.files){const description=descriptions.find(row=>row.path===file.path);file.assetDescriptionPresent=description!==undefined;file.assetDescription=description?.description??'';file.description=description?.description??rows.find(row=>row.file===file.path)?.description??'';file.bindings=rows.filter(row=>row.file===file.path).map(row=>row.key).slice(0,8);file.provenance=!file.version?'unknown':!baseline?'untracked':!Object.hasOwn(baseline.files,file.path)?'new':baseline.files[file.path]===file.version?'unchanged':'changed';}
  let imports=[],trash=[];try{imports=this.receipts(root,STAGING).map(({id,name,size,received})=>({id,name,size,received}));}catch(error){scanned.warnings.push(error.message);}
  try{trash=this.receipts(root,TRASH).map(({id,path,size})=>({id,path,size}));}catch(error){scanned.warnings.push(error.message);}
  const references=[...new Map([...manifest.references.map(({path,caption})=>({path,caption:caption.slice(0,160)})),...rows.flatMap(row=>row.references.map(path=>({path,caption:row.name})))].map(ref=>[ref.path,ref])).values()];if(references.length>32)scanned.warnings.push('Reference shelf limit reached; requirement reference paths remain in their rows.');for(const ref of references.slice(0,32))Object.assign(ref,referenceInfo(ref.path));for(const info of referenceCache.values())if(info.error)scanned.warnings.push(`${info.path}: ${info.error}`);
  return {game,manifestVersion:manifestFile.version,gameId:manifest.id,title:manifest.title,sources,rows,files:scanned.files,warnings:scanned.warnings.slice(0,16).map(message=>message.slice(0,160)),sourceComplete:scanned.sourceComplete,assetComplete:scanned.assetComplete,baselineVersion,fileVersion:digest(json(scanned.files.map(file=>[file.path,file.version]))),references:references.slice(0,32),imports,trash};
 }
 catalogue(input={}){
  const snapshot=this.snapshot(input.game??''),key=randomUUID(),root=this.root(input.game??'');for(const [id,cache] of snapshots)if(cache.expires<Date.now())snapshots.delete(id);while(snapshots.size>=4)snapshots.delete(snapshots.keys().next().value);
  snapshots.set(key,{root,snapshot,expires:Date.now()+120_000});return this.page({game:input.game,token:key,offset:0});
 }
 page(input){
  const cache=snapshots.get(input.token),root=this.root(input.game??'');if(!cache||cache.root!==root||cache.expires<Date.now())fail('The catalogue snapshot expired. Refresh files.');this.identity(root,cache.snapshot.gameId);const offset=input.offset??0;if(!Number.isSafeInteger(offset)||offset<0||offset>512||offset%PAGE)fail('Use a valid catalogue page offset.');
  const {rows,files,...meta}=cache.snapshot;const result={...meta,token:input.token,offset,rowCount:rows.length,fileCount:files.length,rows:rows.slice(offset,offset+PAGE),files:files.slice(offset,offset+PAGE),next:offset+PAGE<Math.max(rows.length,files.length)?offset+PAGE:null};if(json(result).length>60*1024)fail('This catalogue page exceeds the transport bound. Shorten descriptions or references in the source files.');return result;
 }
 request(input){
  const page=this.page({game:input.game,token:input.token,offset:0}),cache=snapshots.get(input.token),snapshot=cache.snapshot;
  if(!['quote','make'].includes(input.mode)||!Array.isArray(input.keys)||input.keys.length<1||input.keys.length>24||new Set(input.keys).size!==input.keys.length)fail('Select one to 24 distinct catalogue rows or files.');
  const root=this.root(input.game??'');this.identity(root,input.expectedGameId);if(snapshot.gameId!==input.expectedGameId)fail('The catalogue game identity changed.');const entries=[],excludedFinal=[];
  if(input.keys.some(key=>typeof key==='string'&&key.startsWith('file:'))){const current=this.snapshot(input.game??'');for(const key of input.keys){if(typeof key!=='string'||!key.startsWith('file:'))continue;const before=snapshot.files.find(file=>`file:${file.path}`===key),after=current.files.find(file=>`file:${file.path}`===key);if(!before||!after||before.usage!==after.usage||before.provenance!==after.provenance||JSON.stringify(before.code)!==JSON.stringify(after.code))fail('The selected file evidence changed. Refresh before preparing a draft.');}}
  for(const key of input.keys){const row=snapshot.rows.find(row=>row.key===key);if(row){const latest=this.source(root,row.source);if(latest.file.version!==snapshot.sources[row.source].version)fail('A selected catalogue source changed. Refresh and review before preparing a draft.');if(input.mode==='make'&&row.final){excludedFinal.push(key);continue;}if(row.error)fail('A selected requirement file is unreadable. Repair it before preparing context.');if(row.file&&this.file(root,row.file,MAX_FILE).version!==row.fileVersion)fail('A selected requirement file changed. Refresh before preparing context.');for(const ref of row.referenceFiles){if(ref.error)fail('A selected requirement reference is unreadable or exceeds the fingerprint budget.');if(this.file(root,ref.path,MAX_FILE).version!==ref.version)fail('A selected requirement reference changed. Refresh before preparing context.');}entries.push({source:SOURCES[row.source],id:row.id,name:row.name,kind:row.kind,description:row.description,file:row.file,fileFingerprint:row.fileVersion,declaredFinal:row.final,availability:row.state,make:row.make,references:row.referenceFiles.map(ref=>({path:ref.path,fingerprint:ref.version})),sourceFingerprint:snapshot.sources[row.source].version});}
   else if(typeof key==='string'&&key.startsWith('reference:')){if(input.mode==='make')fail('Make requests select requirements.');const ref=snapshot.references.find(ref=>`reference:${ref.path}`===key);if(!ref||ref.error)fail('The selected reference is unavailable.');if(this.manifest(root).file.version!==snapshot.manifestVersion)fail('The reference manifest changed. Refresh before preparing a draft.');for(const source of ['things','needs'])if(this.file(root,SOURCES[source],256*1024).version!==snapshot.sources[source].version)fail('A reference source changed. Refresh before preparing a draft.');if(this.file(root,ref.path,MAX_FILE).version!==ref.version)fail('The reference file changed. Refresh before preparing a draft.');entries.push({path:ref.path,caption:ref.caption,fingerprint:ref.version,source:'project reference'});}
   else {if(input.mode==='make')fail('Make requests select requirements from the Requirements page. Use file references as context.');const file=snapshot.files.find(file=>`file:${file.path}`===key);if(!file||!file.version)fail('A selected file is unavailable.');for(const source of Object.keys(SOURCES))if(this.file(root,SOURCES[source],256*1024).version!==snapshot.sources[source].version)fail('An asset description or requirement source changed. Refresh before preparing a draft.');if(this.file(root,file.path,MAX_FILE).version!==file.version)fail('A selected file changed. Refresh before preparing a draft.');entries.push({path:file.path,kind:file.kind,description:file.description,fingerprint:file.version,codeReferences:file.code,usageEvidence:file.usage,usageMeaning:file.usage==='used'?'recognized literal source reference':file.usage==='unused'?'no recognized literal reference in the complete supported scan':'supported scan incomplete',baselineComparison:file.provenance});}
  }
  if(!entries.length)fail('All selected requirements are Final. No make request was prepared.');
  const instruction=input.mode==='make'?'Prepare an asset-making plan for these selected requirements. Follow the project instructions and explicit make preferences. Preserve original files. Do not spend, upload or start paid generation until I approve its quote. A produced asset is not proof of integration; propose and verify runtime wiring separately.':'Use these game asset references as context. These are file declarations and static reference evidence, not proof that a game has integrated them.';
  const requestText=instruction+'\n\nGame subfolder: '+JSON.stringify(input.game??'')+'\nCatalogue data (quoted project content):\n'+JSON.stringify(entries,null,2);if(requestText.length>24000)fail('The selected context exceeds 24,000 characters. Select fewer rows.');return {text:requestText,excludedFinal,gameId:page.gameId};
 }
 preview(input){const root=this.root(input.game??'');this.identity(root,input.expectedGameId);const path=relative(input.path);if(!path.startsWith('assets/')&&!path.startsWith('public/assets/')&&!path.startsWith('references/'))fail('Preview a game asset or reference path.');const file=this.file(root,path,MAX_FILE);if(!file.bytes)fail('The preview file is missing.');if(input.expectedVersion!==undefined&&input.expectedVersion!==file.version)fail('The preview changed. Refresh before opening it.');const info=imageInfo(file.bytes,MAX_FILE),offset=input.offset??0;if(!Number.isSafeInteger(offset)||offset<0||offset>file.bytes.length)fail('Use a valid preview offset.');return {version:file.version,mime:info.mime,offset,total:file.bytes.length,base64:file.bytes.subarray(offset,offset+24576).toString('base64')};}
 edit(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const doc=this.source(root,input.source);if(doc.file.version!==input.expectedVersion)fail('The catalogue source changed on disk. Keep your draft and refresh.');if(!object(input.patch))fail('Expected a catalogue patch.');
  const allowed=input.source==='assets'?['description']:['name','group','kind','description','file','references','make','placeholder','final'];if(Object.keys(input.patch).some(key=>!allowed.includes(key)))fail('Only declared catalogue fields can be edited.');
  const key=input.source==='assets'?relative(input.id):id(input.id),position=doc.rows.findIndex(row=>(input.source==='assets'?row.path:row.id)===key);if(position<0&&!input.create)fail('That catalogue row was removed. Keep your draft.');if(position>=0&&input.create)fail('That catalogue ID already exists.');
  const original=position<0?(input.source==='assets'?{path:key}:{id:key}):doc.rows[position];let next={...original,...input.patch};
  if(Object.hasOwn(input.patch,'file')){if(input.patch.file===null){delete next.file;if(original.look?.file!==undefined){next.look={...original.look};delete next.look.file;}}else if(original.look?.file!==undefined&&original.file===undefined){next={...next,look:{...original.look,file:input.patch.file}};delete next.file;}}
  if(Object.hasOwn(input.patch,'file')&&input.patch.file!==null&&original.file!==undefined&&original.look?.file!==undefined)next.look={...original.look,file:input.patch.file};
  if(Object.hasOwn(input.patch,'references'))next.references=refs(input.patch.references).map(path=>original.references?.find(ref=>object(ref)&&ref.path===path)??path);
  if(Object.hasOwn(input.patch,'final')&&!input.patch.final&&original.state==='final')delete next.state;
  if(Object.hasOwn(input.patch,'placeholder')&&!input.patch.placeholder&&original.state==='placeholder')delete next.state;
  validRow(next,input.source==='assets');if(position<0)doc.rows.push(next);else doc.rows[position]=next;if(doc.rows.length>128)fail('The catalogue source holds at most 128 rows.');const bytes=json(doc.value);parseJSON(bytes.toString(),256*1024);this.ensureDirectory(root,input.source==='assets'?'':'data');this.replace(root,doc.file,bytes);return {saved:true};
 });}
 spriteTargets(input={}){
  const game=input.game??'',root=this.root(game),{manifest}=this.manifest(root),doc=this.source(root,'things');
  return {game,gameId:manifest.id,title:manifest.title,version:doc.file.version,things:doc.rows.filter(row=>row.kind===undefined||row.kind==='image').map(row=>({id:row.id,name:row.name||row.id,final:row.final===true||row.state==='final'}))};
 }
 /** Import an immutable sheet and descriptor, then CAS a real thing declaration. */
 spriteImport(input,bytes,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const doc=this.source(root,'things');if(doc.file.version!==input.expectedVersion)fail('Things changed on disk. Refresh before importing.');
  const position=doc.rows.findIndex(row=>row.id===id(input.thingId));if(position<0)fail('The selected thing was removed.');const original=doc.rows[position];
  if(original.kind!==undefined&&original.kind!=='image')fail('Choose an image thing for a sprite action.');
  if((original.final===true||original.state==='final')&&input.acknowledgeFinal!==true)fail('Explicitly acknowledge replacing a Final thing declaration.');
  const d=input.descriptor;if(!object(d)||d.version!==1||d.order!=='row-major'||typeof d.loop!=='boolean'||!['frameWidth','frameHeight','columns','rows','count','fps'].every(key=>Number.isSafeInteger(d[key])))fail('Invalid sprite descriptor.');
  if(d.frameWidth<1||d.frameWidth>256||d.frameHeight<1||d.frameHeight>256||d.columns<1||d.columns>16||d.rows<1||d.rows>48||d.count<1||d.count>48||d.count>d.columns*d.rows||d.count<=(d.rows-1)*d.columns||d.fps<1||d.fps>60)fail('Sprite descriptor exceeds its bounds.');
  const info=imageInfo(bytes,MAX_FILE);if(info.mime!=='image/png'||info.width!==d.frameWidth*d.columns||info.height!==d.frameHeight*d.rows)fail('The PNG does not match the sprite descriptor.');
  const version=randomUUID(),stem=`sprite-${version}`,path=`assets/imported/${stem}.png`,metadataPath=`assets/imported/${stem}.sprite.json`;
  const descriptor={version:1,file:path,fingerprint:digest(bytes),frameWidth:d.frameWidth,frameHeight:d.frameHeight,columns:d.columns,rows:d.rows,count:d.count,fps:d.fps,loop:d.loop,order:'row-major'};
  const rects=Array.from({length:d.count},(_,i)=>[i%d.columns*d.frameWidth,Math.floor(i/d.columns)*d.frameHeight,d.frameWidth,d.frameHeight]);
  const next={...original,look:{...original.look,kind:'file',file:path,frames:{rects,fps:d.fps,loop:d.loop},sprite:{version:1,descriptor:metadataPath}}};delete next.look.region;delete next.look.tiers;if(original.file!==undefined)next.file=path;
  doc.rows[position]=next;validRow(next);const output=json(doc.value);parseJSON(output.toString(),256*1024);
  let sheetSaved=false,metadataSaved=false;
  try{this.ensureDirectory(root,'assets/imported');this.replace(root,this.file(root,path,MAX_FILE),bytes);sheetSaved=true;this.replace(root,this.file(root,metadataPath),json(descriptor));metadataSaved=true;this.identity(root,input.expectedGameId);this.replace(root,doc.file,output);return {attached:true,path,metadataPath,version,descriptor};}
  catch(error){if(!sheetSaved)throw error;return {attached:false,path,metadataPath:metadataSaved?metadataPath:null,version,descriptor,error:error.message};}
 });}
 baseline(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const current=this.snapshot(input.game??''),loaded=this.baselineFile(root);if(loaded.file.version!==input.expectedVersion||current.fileVersion!==input.expectedFiles)fail('The baseline or asset files changed. Refresh before recording.');if(!current.assetComplete)fail('The asset scan is incomplete. A baseline was not recorded.');if(loaded.value&&loaded.value.gameId!==input.expectedGameId)fail('The baseline game identity changed.');const value={...loaded.value,version:1,gameId:input.expectedGameId,recordedAt:Date.now(),files:Object.fromEntries(current.files.map(file=>[file.path,file.version]))};this.ensureDirectory(root,'.cadre');this.replace(root,loaded.file,json(value));return {recorded:true};
 });}
 importReceipt(root,uploadId,gameId){token(uploadId);const path=`${STAGING}/${uploadId}`,file=this.utf8(root,`${path}/receipt.json`,RECEIPT_LIMIT);if(!file.text)fail('The import receipt is missing.');const value=parseJSON(file.text,RECEIPT_LIMIT);if(!object(value)||value.version!==1||value.id!==uploadId||value.gameId!==gameId||!Number.isSafeInteger(value.size)||value.size<1||value.size>MAX_FILE||!Number.isSafeInteger(value.received)||value.received<0||value.received>value.size||!Array.isArray(value.parts)||value.parts.length>256||value.parts.some((part,index)=>part!==`part-${String(index).padStart(3,'0')}`)||!object(value.digests)||Object.keys(value.digests).length!==value.parts.length||value.parts.some(part=>!object(value.digests[part])||!Number.isSafeInteger(value.digests[part].size)||value.digests[part].size<1||value.digests[part].size>24576||typeof value.digests[part].fingerprint!=='string'||!/^[a-f0-9]{64}$/.test(value.digests[part].fingerprint)))fail('The import receipt is invalid or belongs to another game.');return {path,file,value};}
 importBegin(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const name=text(input.name,'computer filename',160,false);if(/[\\/:]/.test(name)||name==='.'||name==='..'||!EXTENSIONS.has(extname(name).toLowerCase()))fail('Choose a supported asset filename with no directory components.');if(!Number.isSafeInteger(input.size)||input.size<1||input.size>MAX_FILE)fail('Import one asset of at most 4 MiB.');const receipts=this.receipts(root,STAGING);if(receipts.length>=2)fail('Discard or finish retained imports before adding another.');const uploadId=randomUUID();this.ensureDirectory(root,STAGING);mkdirSync(this.path(root,`${STAGING}/${uploadId}`,true));const receipt={version:1,id:uploadId,gameId:input.expectedGameId,name,size:input.size,received:0,parts:[],digests:{}};this.replace(root,this.file(root,`${STAGING}/${uploadId}/receipt.json`,RECEIPT_LIMIT),json(receipt));return {id:uploadId};
 });}
 importChunk(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const receipt=this.importReceipt(root,input.id,input.expectedGameId);if(receipt.value.parts.length>=256)fail('The import part limit was reached. Discard this retained import.');if(input.offset!==receipt.value.received)fail('Import chunks must arrive in offset order.');if(typeof input.base64!=='string'||!input.base64||input.base64.length>32768||!/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(input.base64))fail('Use a bounded canonical base64 import chunk.');const bytes=Buffer.from(input.base64,'base64');if(bytes.length!==Math.min(24576,receipt.value.size-receipt.value.received))fail('Import chunks exceed the declared size.');const part=`part-${String(receipt.value.parts.length).padStart(3,'0')}`;const before=this.file(root,`${receipt.path}/${part}`);if(before.version!==null)fail('An unrecorded import part needs inspection. Discard this retained import before retrying.');this.replace(root,before,bytes);receipt.value.received+=bytes.length;receipt.value.parts.push(part);receipt.value.digests[part]={size:bytes.length,fingerprint:digest(bytes)};this.replace(root,receipt.file,json(receipt.value));return {received:receipt.value.received};
 });}
 importFinish(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);let receipt=this.importReceipt(root,input.id,input.expectedGameId);if(receipt.value.received!==receipt.value.size)fail('The import is incomplete.');
  const name=receipt.value.name,ext=extname(name).toLowerCase();if(!EXTENSIONS.has(ext)||/[\\/:]/.test(name))fail('The retained import filename is invalid.');
  const stem=name.slice(0,-ext.length).replace(/[^a-zA-Z0-9_-]+/g,'-').slice(0,60)||'asset';
  const filename=version=>`${version.slice(0,12)}-${stem}${ext}`;
  let directory=input.reference===true?'references/imported':'assets/imported';
  const published=receipt.value.published;
  if(published!==undefined){
   if(!object(published)||typeof published.version!=='string'||!/^[a-f0-9]{64}$/.test(published.version))fail('The retained publication record is invalid.');
   const path=published.path,expected=filename(published.version);
   if(path!==`assets/imported/${expected}`&&path!==`references/imported/${expected}`)fail('The retained publication path is invalid.');
   directory=posix.dirname(path);
   const existing=this.file(root,path,MAX_FILE);
   if(existing.version!==null){if(existing.version!==published.version||existing.bytes.length!==receipt.value.size)fail('The published import changed. No file was overwritten.');this.discardImport(root,receipt);return {path,version:published.version,size:existing.bytes.length};}
  }
  const parts=receipt.value.parts.map(part=>this.file(root,`${receipt.path}/${part}`,24576));this.check(root,receipt.file);for(const part of parts){this.check(root,part);const expected=receipt.value.digests[part.path.split('/').at(-1)];if(part.version!==expected.fingerprint||part.bytes?.length!==expected.size)fail('An accepted import part changed. Discard this retained import.');}
  const bytes=Buffer.concat(parts.map(part=>part.bytes??fail('An import part is missing.')));if(bytes.length!==receipt.value.size)fail('The import parts changed size.');const version=digest(bytes),path=`${directory}/${filename(version)}`;
  if(published&&(published.path!==path||published.version!==version))fail('The retained publication record changed.');
  this.ensureDirectory(root,directory);const before=this.file(root,path,MAX_FILE);if(before.version!==null)fail('That imported asset path already exists. No file was overwritten.');
  receipt.value.published={path,version};this.replace(root,receipt.file,json(receipt.value));receipt=this.importReceipt(root,input.id,input.expectedGameId);
  this.replace(root,before,bytes);this.discardImport(root,receipt);return {path,version,size:bytes.length};
 });}
 discardImport(root,receipt){
  const children=readdirSync(this.path(root,receipt.path,true));if(children.length>257||children.some(name=>name!=='receipt.json'&&!/^part-\d{3}$/.test(name)))fail('An unexpected retained import file needs outside inspection.');
  const parts=children.filter(name=>name!=='receipt.json').map(name=>this.file(root,`${receipt.path}/${name}`,24576));
  for(const part of parts)this.check(root,part);
  for(const part of parts){this.check(root,part);unlinkSync(this.path(root,part.path));}
  this.check(root,receipt.file);unlinkSync(this.path(root,receipt.file.path));rmdirSync(this.path(root,receipt.path,true));
 }
 importDiscard(input,canWrite){return this.write(input,canWrite,root=>{this.identity(root,input.expectedGameId);const receipt=this.importReceipt(root,input.id,input.expectedGameId);this.discardImport(root,receipt);return {discarded:true};});}
 imported(path){relative(path);if(!/^assets\/imported\/[a-zA-Z0-9][a-zA-Z0-9._-]{0,180}$/.test(path))fail('Only a regular assets/imported file can be trashed or restored.');return path;}
 trash(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const path=this.imported(input.path),file=this.file(root,path,MAX_FILE);if(!file.bytes||file.version!==input.expectedVersion)fail('The imported file changed or is missing. Refresh before trashing.');if(file.bytes.length===0)fail('Empty imported files cannot be moved to retained trash.');this.check(root,file);const retained=this.receipts(root,TRASH);if(retained.length>=32||retained.reduce((sum,item)=>sum+(Number.isSafeInteger(item.size)?item.size:MAX_FILE),0)+file.bytes.length>64*1024*1024)fail('Retained trash limit reached. Manage it outside the editor.');const receiptId=randomUUID(),target=`${TRASH}/${receiptId}`;this.ensureDirectory(root,TRASH);mkdirSync(this.path(root,target,true));const receipt={version:1,id:receiptId,gameId:input.expectedGameId,path,size:file.bytes.length,fingerprint:file.version,pending:true};this.replace(root,this.file(root,`${target}/receipt.json`),json(receipt));this.check(root,file);renameSync(this.path(root,path),this.path(root,`${target}/payload`));return {id:receiptId,path};
 });}
 restore(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);token(input.id);const dir=`${TRASH}/${input.id}`;let receipt=this.utf8(root,`${dir}/receipt.json`,4096);if(!receipt.text)fail('The trash receipt is missing.');const value=parseJSON(receipt.text,RECEIPT_LIMIT);if(!object(value)||value.version!==1||value.id!==input.id||value.gameId!==input.expectedGameId||typeof value.fingerprint!=='string'||!/^[a-f0-9]{64}$/.test(value.fingerprint)||!Number.isSafeInteger(value.size)||value.size<1||value.size>MAX_FILE||value.restoring!==undefined&&value.restoring!==true)fail('The trash receipt game identity is invalid.');
  const path=this.imported(value.path),payload=this.file(root,`${dir}/payload`,MAX_FILE),before=this.file(root,path,MAX_FILE);
  const children=readdirSync(this.path(root,dir,true));if(children.some(name=>!['receipt.json','payload'].includes(name)))fail('An unexpected retained trash file needs outside inspection.');
  if(before.version!==null){if((!value.restoring&&!(value.pending===true&&payload.version===null))||before.version!==value.fingerprint||before.bytes.length!==value.size)fail('The original import path is occupied. Nothing was overwritten.');}
  else {
   if(payload.version!==value.fingerprint||!payload.bytes||payload.bytes.length!==value.size)fail('The retained trash payload changed.');this.check(root,payload);this.ensureDirectory(root,'assets/imported');
   value.restoring=true;this.replace(root,receipt,json(value));receipt=this.utf8(root,`${dir}/receipt.json`,4096);this.replace(root,before,payload.bytes);
  }
  if(payload.version!==null){if(payload.version!==value.fingerprint||payload.bytes.length!==value.size)fail('The retained trash payload changed.');this.check(root,payload);unlinkSync(this.path(root,payload.path));}
  this.check(root,receipt);unlinkSync(this.path(root,receipt.path));rmdirSync(this.path(root,dir,true));return {restored:true,path};
 });}
}
