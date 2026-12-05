import { createHash, randomUUID } from 'node:crypto';
import { CatalogueStore } from './catalogue.mjs';
import { inspectModel, parseModel, transferActions } from './model-glb.mjs';
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const json=value=>Buffer.from(JSON.stringify(value,null,2)+'\n');
const fail=message=>{throw new Error(message);};
const HISTORY='.cadre/model-action-versions.json';
function historyBytes(value){const bytes=json(value);if(bytes.length>256*1024)fail('The retained model history exceeds 256 KiB. Existing files were kept.');return bytes;}
function modelPath(path){if(typeof path!=='string'||!path.endsWith('.glb')||path.length>512||!/^(?:assets|public\/assets)\//.test(path))fail('Choose a GLB model in assets or public/assets.');return path;}
function expected(file,version){if(!file.bytes||typeof version!=='string'||file.version!==version)fail('The model or catalogue changed. Refresh and review again.');}
export class ModelActionsStore extends CatalogueStore {
 history(root){const file=this.utf8(root,HISTORY,256*1024);let data={version:1,entries:[]};if(file.text!==null){try{data=JSON.parse(file.text);}catch{fail('The model version history needs inspection.');}}
  if(data?.version!==1||!Array.isArray(data.entries)||data.entries.length>64||data.entries.some(row=>!row||typeof row.id!=='string'||!['prepared','applied','rolled-back'].includes(row.status)||typeof row.before!=='string'||typeof row.after!=='string'||typeof row.beforeVersion!=='string'||typeof row.afterVersion!=='string'||typeof row.thing!=='string'))fail('Unsupported model version history. Existing files were kept.');return {file,data};
 }
 model(root,path){return this.file(root,modelPath(path),4*1024*1024);}
 readModel(input){const root=this.root(input.game??''),manifest=this.manifest(root).manifest,target=this.model(root,input.path);if(!target.bytes)fail('The selected GLB model is missing.');const info=inspectModel(target.bytes),source=this.source(root,'things'),history=this.history(root);
  const value={gameId:manifest.id,path:target.path,version:target.version,...info,thingsVersion:source.file.version,things:source.rows.filter(row=>row.kind==='model'||row.file===target.path||row.look?.file===target.path).map(row=>({id:row.id,name:row.name??row.id,file:row.file??row.look?.file??null,final:row.final===true||row.state==='final'})),history:history.data.entries.filter(row=>row.before===target.path||row.after===target.path||row.originalPath===target.path).slice(-8).map(({id,status,thing,before,after,originalPath})=>({id,status,thing,before,after,...(originalPath?{originalPath}:{})})),historyLimit:8};
  if(input.source!==undefined){const action=this.model(root,input.source);if(!action.bytes)fail('The action GLB is missing.');value.source={path:action.path,version:action.version,...inspectModel(action.bytes)};const targetRig=parseModel(target.bytes),sourceRig=parseModel(action.bytes),names=new Map();for(const index of targetRig.joints){const name=targetRig.document.nodes[index].name;if(name){if(names.has(name))names.set(name,null);else names.set(name,index);}}
   value.suggestedMapping={};for(const index of sourceRig.joints){const name=sourceRig.document.nodes[index].name;if(name&&names.get(name)!==undefined&&names.get(name)!==null)value.suggestedMapping[index]=names.get(name);}
  }if(Buffer.byteLength(JSON.stringify(value))>48*1024)fail('Model inspection exceeds the 48 KiB reply limit. Reduce rig names or catalogue rows before inspecting.');return value;
 }
 applyModel(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const target=this.model(root,input.path),source=this.model(root,input.source);expected(target,input.expectedVersion);expected(source,input.expectedSourceVersion);
  const things=this.source(root,'things');if(things.file.version!==input.expectedThingsVersion)fail('The things catalogue changed. Refresh before applying actions.');const row=things.rows.find(row=>row.id===input.thing);
  if(!row||row.final===true||row.state==='final'||(row.file??row.look?.file)!==target.path)fail('Choose the exact non-Final thing currently wearing this model.');
  const history=this.history(root);if(history.data.entries.length>=64)fail('The 64-entry retained model history is full. Inspect and manage it before adding versions.');
  const result=transferActions(target.bytes,source.bytes,input.clips,input.mapping),hash=sha(result),path=`assets/imported/models/${hash}.glb`,output=this.file(root,path,4*1024*1024);
  const entry={id:randomUUID(),status:'prepared',thing:row.id,before:target.path,beforeVersion:target.version,after:path,afterVersion:hash,source:source.path,sourceVersion:source.version,clips:input.clips,createdAt:new Date().toISOString()};history.data.entries.push(entry);
  const preparedBytes=historyBytes(history.data);
  this.ensureDirectory(root,'assets/imported/models');if(output.bytes){if(output.version!==hash)fail('A retained model version has conflicting bytes.');}else this.replace(root,output,result);
  this.ensureDirectory(root,'.cadre');this.replace(root,history.file,preparedBytes);const prepared=this.file(root,HISTORY,256*1024);if(prepared.version!==sha(preparedBytes))fail('The prepared model history changed on disk. Existing files were kept.');
  // A crash between these writes leaves a prepared receipt and immutable output for inspection.
  // The whole things document is CAS checked; no script/code reference is rewritten.
  this.check(root,target);this.check(root,source);if(row.look?.file!==undefined)row.look={...row.look,file:path};if(row.file!==undefined)row.file=path;this.replace(root,things.file,json(things.value));
  entry.status='applied';this.replace(root,prepared,historyBytes(history.data));return {id:entry.id,path,version:hash,status:entry.status};
 });}
 replaceModel(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const target=this.model(root,input.path),source=this.model(root,input.source);expected(target,input.expectedVersion);expected(source,input.expectedSourceVersion);inspectModel(source.bytes);
  const correlation=input.blenderResultId!==undefined||input.blenderIntentId!==undefined;if(correlation&&[input.blenderResultId,input.blenderIntentId].some(id=>typeof id!=='string'||!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)))fail('Blender result and binding intent identities must be supplied together.');
  if(!source.path.startsWith('assets/imported/'))fail('Choose a separately imported immutable Blender result.');
  const things=this.source(root,'things');if(things.file.version!==input.expectedThingsVersion)fail('The things catalogue changed. The imported model was kept; refresh before binding.');const row=things.rows.find(row=>row.id===input.thing);
  if(!row||row.final===true||row.state==='final'||(row.file??row.look?.file)!==target.path)fail('Choose the exact non-Final thing currently wearing the original model.');
  const history=this.history(root);if(history.data.entries.length>=64)fail('The retained model history is full. The imported asset was kept.');
  const hash=source.version,path=`assets/imported/models/${hash}.glb`,output=this.file(root,path,4*1024*1024);
  const entry={id:randomUUID(),status:'prepared',thing:row.id,before:`assets/imported/models/${target.version}.glb`,originalPath:target.path,beforeVersion:target.version,after:path,afterVersion:hash,source:source.path,sourceVersion:source.version,operation:'blender-edit',...(correlation?{blenderResultId:input.blenderResultId,blenderIntentId:input.blenderIntentId}:{}),createdAt:new Date().toISOString()};history.data.entries.push(entry);const preparedBytes=historyBytes(history.data);
  this.ensureDirectory(root,'assets/imported/models');const original=this.file(root,entry.before,4*1024*1024);if(original.bytes){if(original.version!==target.version)fail('Conflicting immutable original model bytes.');}else this.replace(root,original,target.bytes);if(output.path===original.path){/* The same verified digest needs only one retained file. */}else if(output.bytes){if(output.version!==hash)fail('Conflicting immutable model bytes.');}else this.replace(root,output,source.bytes);
  this.ensureDirectory(root,'.cadre');this.replace(root,history.file,preparedBytes);const prepared=this.file(root,HISTORY,256*1024);if(prepared.version!==sha(preparedBytes))fail('The prepared model history changed. Imported asset kept.');
  this.check(root,target);this.check(root,source);if(row.look?.file!==undefined)row.look={...row.look,file:path};if(row.file!==undefined)row.file=path;this.replace(root,things.file,json(things.value));entry.status='applied';this.replace(root,prepared,historyBytes(history.data));return {id:entry.id,path,version:hash,status:entry.status};
 });}
 rollbackModel(input,canWrite){return this.write(input,canWrite,root=>{
  this.identity(root,input.expectedGameId);const history=this.history(root),entry=history.data.entries.find(row=>row.id===input.id);if(!entry||entry.status!=='applied')fail('Choose an applied model version receipt. Prepared receipts need manual inspection.');
  const things=this.source(root,'things');if(things.file.version!==input.expectedThingsVersion)fail('The things catalogue changed. Refresh before rollback.');const row=things.rows.find(row=>row.id===entry.thing);if(!row||row.final===true||row.state==='final'||!([entry.after,entry.before].includes(row.file??row.look?.file)))fail('This thing no longer wears that exact model version, or is Final.');
  expected(this.model(root,entry.before),entry.beforeVersion);expected(this.model(root,entry.after),entry.afterVersion);
  entry.status='rolled-back';const finalHistory=historyBytes(history.data);
  // A prior interrupted rollback may already have restored this exact verified model.
  if((row.file??row.look?.file)===entry.after){if(row.look?.file!==undefined)row.look={...row.look,file:entry.before};if(row.file!==undefined)row.file=entry.before;this.replace(root,things.file,json(things.value));}this.replace(root,history.file,finalHistory);return {path:entry.before,status:entry.status};
 });}
}
