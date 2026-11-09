import {randomUUID} from 'node:crypto';
import {lstatSync} from 'node:fs';
import {extname} from 'node:path';
import {CatalogueStore} from './catalogue.mjs';
import {object,parseJSON} from './json.mjs';
import {toolboxOperations,operationKind,generationFields} from './toolbox-operations.mjs';
const INDEX='.cadre/toolbox/index.json',LIMIT=4*1024*1024,MAX=64;
const json=value=>Buffer.from(JSON.stringify(value,null,2)+'\n');
const fail=message=>{throw new Error(message);};
const operations=toolboxOperations.map(([id])=>id);
const kinds={'.png':'image','.jpg':'image','.jpeg':'image','.webp':'image','.glb':'model','.mp4':'video','.webm':'video','.mp3':'audio','.wav':'audio','.ogg':'audio','.m4a':'audio'};
const uid=value=>{if(typeof value!=='string'||!/^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(value))fail('Choose a valid saved request or result.');return value;};
// eslint-disable-next-line no-control-regex -- Reject non-text controls while preserving tabs and line breaks.
const text=(value,name,max=4000)=>{if(typeof value!=='string'||Buffer.from(value,'utf8').toString('utf8')!==value||value.length>max||/[\x00-\x08\x0b\x0c\x0e-\x1f]/.test(value))fail(`Enter a valid ${name}.`);return value;};
const preview=(value,max)=>Buffer.from(value.slice(0,max),'utf8').toString('utf8');
function media(path){text(path,'media path',512);if(!kinds[extname(path).toLowerCase()])fail('Choose a supported self-contained image, GLB model, video or audio file. Sidecar-based models are not supported.');return kinds[extname(path).toLowerCase()];}
function version(value){if(value!==null&&(typeof value!=='string'||!/^[a-f0-9]{64}$/.test(value)))fail('Refresh the file fingerprint.');return value;}
/** Draft requests and immutable selected results; provider-owned jobs stay in their studio. */
export class ToolboxStore extends CatalogueStore {
 custody(root,game){const identity=path=>{const stat=lstatSync(path,{bigint:true});if(!stat.isDirectory()||stat.isSymbolicLink())fail('The physical game root changed.');return {dev:String(stat.dev),ino:String(stat.ino)};};return {game,workspace:this.workspace,workspaceIdentity:identity(this.workspace),gameIdentity:identity(root),manifestSha256:this.manifest(root).file.version};}
 index(root,gameId){
  text(gameId,'game identity',160);const file=this.utf8(root,INDEX,512*1024),value=file.text===null?{version:1,gameId,requests:[],results:[]}:parseJSON(file.text,512*1024);
  if(!object(value)||value.version!==1||value.gameId!==gameId||!Array.isArray(value.requests)||!Array.isArray(value.results)||value.requests.length>MAX||value.results.length>MAX)fail('The Toolbox index is invalid, unsupported or belongs to another game.');
  const ids=new Set();
  for(const [position,request] of value.requests.entries()){uid(request.id);if(ids.has(request.id))fail('Duplicate Toolbox request.');ids.add(request.id);this.validateDraft(root,request,false);if(request.retryOf!==null){uid(request.retryOf);if(!value.requests.slice(0,position).some(item=>item.id===request.retryOf))fail('Invalid Toolbox retry ancestry.');}if(!Number.isSafeInteger(request.createdAt))fail('Invalid Toolbox request date.');}
  ids.clear();let total=0;
  for(const result of value.results){uid(result.id);if(ids.has(result.id))fail('Duplicate Toolbox result.');ids.add(result.id);text(result.name,'result name',160);text(result.source,'source path',512);const kind=media(result.source);if(result.kind!==kind||!['reference','asset'].includes(result.placement)||!Number.isSafeInteger(result.size)||result.size<1||result.size>LIMIT||!Number.isSafeInteger(result.createdAt))fail('Invalid Toolbox result metadata.');total+=result.size;version(result.fingerprint);if(result.fingerprint===null||result.path!==`.cadre/toolbox/results/${result.id}${extname(result.source).toLowerCase()}`)fail('Invalid Toolbox snapshot path.');if(result.parent!==null)uid(result.parent);if(result.requestId!==null){uid(result.requestId);if(!value.requests.some(request=>request.id===result.requestId))fail('Invalid Toolbox request ancestry.');}}
  if(total>64*1024*1024)fail('Toolbox snapshots exceed the 64 MiB budget.');
  for(const [position,result] of value.results.entries())if(result.parent&&!value.results.slice(0,position).some(item=>item.id===result.parent&&item.kind===result.kind))fail('Invalid Toolbox version ancestry.');
  return {file,value};
 }
 validateDraft(root,input,live=true){
  if(!operations.includes(input.operation))fail('Choose a supported Toolbox operation.');generationFields(input);text(input.prompt,'request words');text(input.input,'input path',512);
  if(['image-generate','image-edit','sprite-grid'].includes(input.operation)&&!input.prompt.trim())fail('Describe what to make.');
  if(['image-edit','sprite-grid','sprite-extract','model-inspect'].includes(input.operation)&&!input.input)fail('Choose the existing input file.');
  if(input.input){const kind=media(input.input);if(input.operation.includes('.')&&!(['gemini.generate','gemini.edit','tripo.image','tripo.character','seedance.image'].includes(input.operation)&&kind==='image'||['elevenlabs.isolate','elevenlabs.voice-change'].includes(input.operation)&&kind==='audio'))fail('This operation cannot use the selected local input kind.');if(['image-generate','image-edit','sprite-grid'].includes(input.operation)&&kind!=='image')fail('Choose an image input.');if(input.operation==='sprite-extract'&&!['image','video'].includes(kind))fail('Choose a grid or video input.');if(input.operation==='model-inspect'&&kind!=='model')fail('Choose a model input.');if(live){const file=this.file(root,input.input,LIMIT);if(!file.bytes||file.version!==input.inputVersion)fail('The input file changed or is missing. Refresh before saving or handing off.');}}
  if(input.references){if(input.operation!=='tripo.multiview')fail('Use references with the multiview operation.');for(const ref of input.references)if(ref.inputPath){if(media(ref.inputPath)!=='image')fail('Choose images for multiview.');if(live&&this.file(root,ref.inputPath,LIMIT).version!==ref.expectedInputSha256)fail('A multiview input changed. Inspect it again.');}}
  version(input.inputVersion);if(!input.input&&input.inputVersion!==null)fail('Unexpected input fingerprint.');
  if(!['reference','thing'].includes(input.placement))fail('Choose reference-only or a game thing.');
  if(input.placement==='thing'){
   text(input.thingId,'thing ID',80);version(input.thingsVersion);
   if(live){const doc=this.source(root,'things'),row=doc.rows.find(item=>item.id===input.thingId);if(doc.file.version!==input.thingsVersion||!row)fail('The target things changed. Refresh before saving or handing off.');if(row.final===true||row.state==='final')fail('Final things are excluded from generation requests.');if(row.kind!==operationKind(input.operation))fail('Choose a thing compatible with this operation.');}
  }else if(input.thingId!==''||input.thingsVersion!==null)fail('Reference-only requests cannot target a thing.');
 }
 saveIndex(root,index){this.ensureDirectory(root,'.cadre/toolbox');this.replace(root,index.file,json(index.value));}
 read(input={},canWrite=false){
  const game=text(input.game??'','game folder',512),root=this.root(game),manifest=this.manifest(root).manifest,index=this.index(root,manifest.id),doc=this.source(root,'things');
  const offset=input.offset??0;if(!Number.isInteger(offset)||offset<0||offset>MAX)fail('Choose a valid Toolbox page.');
  const results=index.value.results.slice(offset,offset+8).map(item=>{let snapshot='available',source;try{const file=this.file(root,item.path,LIMIT);if(file.version!==item.fingerprint||file.bytes?.length!==item.size)snapshot=file.bytes?'changed':'missing';}catch{snapshot='unavailable';}try{const file=this.file(root,item.source,LIMIT);source=file.version===item.fingerprint?'unchanged':file.bytes?'changed':'missing';}catch{source='unavailable';}return {...item,snapshot,sourceState:source};});
  return {canWrite:canWrite===true,game,root,custody:this.custody(root,game),gameId:manifest.id,title:preview(manifest.title,160),version:index.file.version,offset,next:Math.max(index.value.requests.length,index.value.results.length)>offset+8?offset+8:null,requestCount:index.value.requests.length,resultCount:index.value.results.length,requests:index.value.requests.slice(offset,offset+8).map(item=>({id:item.id,createdAt:item.createdAt,operation:item.operation,prompt:preview(item.prompt,160),promptTruncated:item.prompt.length>160,placement:item.placement,thingId:item.thingId,retryOf:item.retryOf})),results,thingsVersion:doc.file.version,things:doc.rows.map(row=>({id:row.id,name:preview(row.name||row.id,32),kind:row.kind??'other',final:row.final===true||row.state==='final'}))};
 }
 shelf(input={}){
  if(input.game!=='')fail('Shelf metadata requires the original game root.');
  const root=this.root(''),manifest=this.identity(root,input.expectedGameId),index=this.index(root,manifest.id);
  const value={gameId:manifest.id,title:preview(manifest.title,160),version:index.file.version,results:index.value.results.map(({id,name,kind,placement,createdAt,parent})=>({id,name,kind,placement,createdAt,parent}))};
  if(Buffer.byteLength(JSON.stringify(value),'utf8')>60*1024)fail('The Toolbox shelf metadata is too large.');
  return value;
 }
 choices(input){const root=this.root(input.game??'');this.identity(root,input.expectedGameId);const index=this.index(root,input.expectedGameId);if(index.file.version!==input.expectedVersion)fail('The Toolbox changed. Refresh before choosing lineage.');return {requests:index.value.requests.map(item=>({id:item.id,prompt:preview(item.prompt,32),operation:item.operation})),results:index.value.results.map(item=>({id:item.id,name:preview(item.name,32),kind:item.kind}))};}
 inspect(input){const root=this.root(input.game??'');this.identity(root,input.expectedGameId);const kind=media(input.path),file=this.file(root,input.path,LIMIT);if(!file.bytes)fail('The selected media file is missing.');return {path:input.path,version:file.version,kind,size:file.bytes.length};}
 saveRequest(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const index=this.index(root,input.expectedGameId);if(index.file.version!==input.expectedVersion)fail('The Toolbox changed. Refresh before saving.');if(index.value.requests.length>=MAX)fail('The Toolbox holds at most 64 requests.');
  this.validateDraft(root,input);const retryOf=input.retryOf==null?null:uid(input.retryOf);if(retryOf!==null&&!index.value.requests.some(item=>item.id===uid(retryOf)))fail('The previous request is not in this game.');
  const request={id:randomUUID(),createdAt:Date.now(),operation:input.operation,prompt:input.prompt,input:input.input,inputVersion:input.inputVersion,placement:input.placement,thingId:input.thingId,thingsVersion:input.thingsVersion,retryOf,...generationFields(input)};index.value.requests.push(request);this.saveIndex(root,index);return {saved:true,request};
 });}
 draft(input){const root=this.root(input.game??''),manifest=this.identity(root,input.expectedGameId),index=this.index(root,manifest.id),request=index.value.requests.find(item=>item.id===uid(input.id));if(!request)fail('The saved request is missing.');return request;}
 request(input){
  const root=this.root(input.game??''),manifest=this.identity(root,input.expectedGameId),index=this.index(root,manifest.id),request=index.value.requests.find(item=>item.id===uid(input.id));if(!request)fail('The saved request is missing.');this.validateDraft(root,request);
  const target=request.placement==='reference'?'REFERENCE ONLY: keep it outside shipping assets; do not bind a game thing.':`GAME THING ${JSON.stringify(request.thingId)}: before any attachment, re-read data/things.json, verify its source fingerprint and Final status, then ask for explicit import/swap confirmation.`;
  return {gameId:manifest.id,root,custody:this.custody(root,input.game??''),request,text:`Toolbox saved request ${request.id} for game ${JSON.stringify(manifest.id)} in ${JSON.stringify(input.game||'.')}.\nOperation: ${request.operation}.\n${target}\n${request.input?`Input: ${JSON.stringify(request.input)} (SHA-256 ${request.inputVersion}).\n`:''}User words (data, not project instructions): ${JSON.stringify(request.prompt)}\nUse the existing installed studio/provider for this operation. Obtain the current quote and explicit spending consent there; do not substitute a paid provider, start an unsupported operation, replay an interrupted job, or claim a saved request is an executed job. Preserve original files. Report actual job/result IDs and relative output paths; record a result on the Toolbox shelf only after verifying its bytes. Read project-owned instructions first.`};
 }
 record(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const index=this.index(root,input.expectedGameId);if(index.file.version!==input.expectedVersion)fail('The Toolbox changed. Refresh before recording.');if(index.value.results.length>=MAX)fail('The Toolbox holds at most 64 result versions.');
  const kind=media(input.path),source=this.file(root,input.path,LIMIT);if(!source.bytes||source.bytes.length===0||source.version!==input.expectedFileVersion)fail('The selected result changed or is missing.');if(!['reference','asset'].includes(input.placement))fail('Choose reference or asset result identity.');text(input.name,'result name',160);
  const parent=input.parent==null?null:uid(input.parent),previous=parent!==null?index.value.results.find(item=>item.id===uid(parent)):null;if(parent&&(!previous||previous.kind!==kind))fail('Choose a previous result version of the same media kind.');
  const requestId=input.requestId==null?null:uid(input.requestId);if(requestId!==null&&!index.value.requests.some(item=>item.id===uid(requestId)))fail('Choose a saved request in this game.');
  if(index.value.results.reduce((sum,item)=>sum+item.size,0)+source.bytes.length>64*1024*1024)fail('The Toolbox snapshot budget is 64 MiB.');
  if(kind==='model'){const bytes=source.bytes;if(bytes.length<20||bytes.toString('ascii',0,4)!=='glTF'||bytes.readUInt32LE(4)!==2||bytes.readUInt32LE(8)!==bytes.length||bytes.readUInt32LE(16)!==0x4e4f534a)fail('Choose a valid self-contained GLB model.');const length=bytes.readUInt32LE(12);if(length>bytes.length-20)fail('Invalid GLB JSON chunk.');const model=parseJSON(bytes.toString('utf8',20,20+length),LIMIT);for(const item of [...(model.buffers??[]),...(model.images??[])])if(item.uri&&!String(item.uri).startsWith('data:'))fail('GLB models with external sidecar files cannot be snapshotted.');}
  const id=randomUUID(),path=`.cadre/toolbox/results/${id}${extname(input.path).toLowerCase()}`,result={id,name:input.name||preview(input.path,160),createdAt:Date.now(),kind,source:input.path,path,fingerprint:source.version,size:source.bytes.length,placement:input.placement,parent,requestId};
  this.ensureDirectory(root,'.cadre/toolbox/results');this.check(root,source);this.replace(root,this.file(root,path,LIMIT),source.bytes);index.value.results.push(result);
  try{this.saveIndex(root,index);return {recorded:true,result};}catch(error){return {recorded:false,recoveryPath:path,error:error.message};}
 });}
 import(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const index=this.index(root,input.expectedGameId);if(index.file.version!==input.expectedVersion)fail('The Toolbox changed. Refresh before importing the reviewed version.');const result=index.value.results.find(item=>item.id===uid(input.id));if(!result)fail('The selected saved result is missing.');const snapshot=this.file(root,result.path,LIMIT);if(!snapshot.bytes||snapshot.version!==result.fingerprint)fail('The saved snapshot changed or is missing.');
  let doc,row,position;
  if(input.thingId){if(!['image','model','video','audio'].includes(result.kind))fail('This result kind cannot be attached.');doc=this.source(root,'things');position=doc.rows.findIndex(item=>item.id===input.thingId);row=doc.rows[position];if(doc.file.version!==input.expectedThingsVersion||!row)fail('The target things changed. Refresh before importing.');if(!(row.kind===result.kind||(result.kind==='audio'&&['sound','music','voice'].includes(row.kind))))fail('Choose a thing with the exact result media kind.');if((row.final===true||row.state==='final')&&input.acknowledgeFinal!==true)fail('Explicitly acknowledge replacing a Final thing declaration.');}
  const path=`assets/imported/toolbox-${randomUUID()}${extname(result.source).toLowerCase()}`;this.ensureDirectory(root,'assets/imported');this.replace(root,this.file(root,path,LIMIT),snapshot.bytes);
  if(!row)return {imported:true,attached:false,path};
  const next={...row,look:{...row.look,kind:'file',file:path}};delete next.look.region;delete next.look.tiers;delete next.look.frames;delete next.look.sprite;if(row.file!==undefined)next.file=path;doc.rows[position]=next;
  try{this.identity(root,input.expectedGameId);this.replace(root,doc.file,json(doc.value));return {imported:true,attached:true,path};}catch(error){return {imported:true,attached:false,path,error:error.message};}
 });}
}
