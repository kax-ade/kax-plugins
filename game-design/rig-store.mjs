import { createHash } from 'node:crypto';
import { posix } from 'node:path';
import { DesignStore } from './store.mjs';
import { parseJSON, object } from './json.mjs';
import { imageInfo } from './images.mjs';
import { parseRig,rigEnvelope,rigFrameSeconds } from './rig-data.mjs';
const fail = message => { throw new Error(message); };
const digest = value => createHash('sha256').update(value).digest('hex');
const id = value => typeof value === 'string' && /^[A-Za-z0-9][A-Za-z0-9_-]{0,79}$/.test(value);
function namedMoves(value){
  const rows=Array.isArray(value)?value:object(value)?Object.entries(value).map(([name,v])=>({...(object(v)?v:{start:v}),name})):[];
  if(rows.length>48)fail('At most 48 named moves can be inspected.');
  return rows.filter(m=>object(m)&&typeof m.start==='string'&&m.start.trim()&&m.start.trim().length<=200).map(m=>({start:m.start.trim(),name:typeof m.name==='string'?m.name.slice(0,160):m.start.trim()}));
}
function checkPreview(result,changes={}){
  const dimensions=Object.fromEntries(Object.entries(result.rig.parts).map(([id,p])=>{const image=result.resources.find(r=>r.name===p.file);return [id,p.region?p.region.slice(2):[image.width,image.height]];}));
  rigEnvelope(result.rig,dimensions);
  for(const move of Object.values(result.rig.moves??{})){const values=Object.fromEntries(Object.entries(result.slots).filter(([,s])=>s.group===move.values).map(([path,s])=>[s.key,changes[path]??s.value]));rigEnvelope(result.rig,dimensions,move,values);}
}
/** Replace only selected number literals, preserving all unrelated source bytes and metadata. */
export function replaceNumbers(text,changes) {
  let at=0;const spans=new Map(),space=()=>{while(/\s/.test(text[at] ?? '')&&at<text.length)at++;};
  function word(){const start=at++;while(at<text.length){const c=text[at++];if(c==='"')return JSON.parse(text.slice(start,at));if(c==='\\')at++;}throw new Error('Invalid JSON string.');}
  function walk(path){space();const start=at,c=text[at];if(c==='{'){at++;space();if(text[at]==='}'){at++;return;}for(;;){space();const key=word();space();at++;walk([...path,key]);space();if(text[at++]==='}')return;}}else if(c==='['){at++;space();if(text[at]===']'){at++;return;}let i=0;for(;;){walk([...path,String(i++)]);space();if(text[at++]===']')return;}}else if(c==='"')word();else{while(at<text.length&&!/[\s,}\]]/.test(text[at]))at++;spans.set(JSON.stringify(path),[start,at]);}}
  walk([]);const edits=changes.map(({path,value})=>{const span=spans.get(JSON.stringify(path));if(!span)fail('A declared value literal disappeared.');return {start:span[0],end:span[1],value:JSON.stringify(value)};}).sort((a,b)=>b.start-a.start);
  for(const e of edits)text=text.slice(0,e.start)+e.value+text.slice(e.end);parseJSON(text);return Buffer.from(text);
}
/** Bounded reads and narrow dial writes reuse the established workspace fence, cooperative lock and CAS. */
export class RigStore extends DesignStore {
  things(root) {
    const choices = ['data/things.json','public/data/things.json'].map(path => this.utf8(root,path,256*1024)).filter(f => f.bytes);
    if (choices.length !== 1) fail('Use exactly one data/things.json or public/data/things.json.');
    const file = choices[0], value = parseJSON(file.text), wrapped=object(value)&&Array.isArray(value.things), rows = Array.isArray(value)?value:wrapped?value.things:object(value)?Object.entries(value).map(([key,row])=>object(row)&&(!Object.hasOwn(row,'id')||row.id===key)?{...row,id:key}:null):null;
    if (!Array.isArray(rows) || rows.length > 128 || wrapped && value.version !== undefined && value.version !== 1) fail('Unsupported things file.');
    const seen = new Set();
    for (const row of rows) { if (!object(row) || !id(row.id) || seen.has(row.id)) fail('Things need unique stable IDs.'); seen.add(row.id); }
    return {file,rows};
  }
  listRigs(input={}) {
    const root = this.root(input.game ?? ''), {manifest} = this.manifest(root), {rows} = this.things(root);
    const rigs = rows.filter(r => object(r.look) && id(r.look.rig)).map(r => ({thing:r.id,name:typeof r.name === 'string' ? r.name.slice(0,160) : r.id,rig:r.look.rig,final:r.final === true || r.state === 'final'}));
    return {gameId:manifest.id,rigs};
  }
  snapshot(input) {
    if (!object(input) || !id(input.thing)) fail('Choose an assembled thing.');
    const root = this.root(input.game ?? ''), manifest = this.manifest(root), things = this.things(root), thing = things.rows.find(r => r.id === input.thing);
    if (manifest.manifest.id !== input.expectedGameId) fail('The game identity changed. Keep your draft and reopen.');
    if (!thing || !object(thing.look) || !id(thing.look.rig)) fail('This thing no longer names an assembled rig.');
    const dataFolder = posix.dirname(things.file.path), assetFolder = dataFolder.startsWith('public/') ? 'public/assets' : 'assets';
    const file = this.utf8(root,`${dataFolder}/rigs/${thing.look.rig}.json`,1024*1024);
    if (!file.bytes) fail('The assembled rig file is missing.');
    const rig = parseRig(parseJSON(file.text,1024*1024)), resources = [], seen = new Set(); let total = 0, pixels = 0;
    for (const p of Object.values(rig.parts)) for (const name of [p.file,p.over].filter(Boolean)) {
      const path = `${assetFolder}/${name}`;
      if (seen.has(path)) continue; seen.add(path);
      if (seen.size > 16) fail('A rig can load at most 16 distinct pictures.');
      const image = this.file(root,path,4*1024*1024); if (!image.bytes) fail(`Missing rig picture: ${path}`);
      const info = imageInfo(image.bytes,4*1024*1024); total += image.bytes.length; pixels += info.width*info.height;
      if (total > 8*1024*1024 || pixels > 16_000_000) fail('Rig pictures exceed the 8 MiB / 16 million decoded pixel budget.');
      resources.push({path,name,version:image.version,size:image.bytes.length,...info});
    }
    for (const p of Object.values(rig.parts)) {
      const image = resources.find(r => r.name === p.file);
      if (p.region) { const [x,y,w,h] = p.region; if (x+w > image.width || y+h > image.height) fail('A part region exceeds its picture.'); }
      if (p.over) { const over = resources.find(r => r.name === p.over); if (image.width !== over.width || image.height !== over.height) fail('Overlay pictures must match the part picture dimensions.'); }
    }
    const valuesFile = this.utf8(root,`${dataFolder}/values.json`,256*1024), values = valuesFile.bytes ? parseJSON(valuesFile.text) : {};
    if (!object(values)) fail('The values file must contain groups.');
    const slots = Object.create(null);
    for (const m of Object.values(rig.moves ?? {})) for (const key of Object.keys(m.dials ?? {})) {
      const group = values[m.values], entries = object(group?.values) ? group.values : group, entry = object(entries) && Object.hasOwn(entries,key) ? entries[key] : undefined;
      const value = object(entry) ? entry.value : entry;
      if (typeof value !== 'number' || !Number.isFinite(value)) continue;
      const min = object(entry) && typeof entry.min === 'number' ? entry.min : -10, max = object(entry) && typeof entry.max === 'number' ? entry.max : 10;
      if (!Number.isFinite(min) || !Number.isFinite(max) || min > max || Math.abs(min) > 1000 || Math.abs(max) > 1000 || value < min || value > max) fail('Dial bounds must be finite within ±1000 and contain its value.');
      slots[`${m.values}.${key}`] = {group:m.values,key,name:object(entry) && typeof entry.name === 'string' ? entry.name.slice(0,160) : key,value,min,max,step:object(entry) && Number.isFinite(entry.step) && entry.step > 0 ? entry.step : 0.01};
    }
    const token = digest(JSON.stringify([manifest.file.version,things.file.path,things.file.version,file.path,file.version,valuesFile.path,valuesFile.version,resources.map(r => [r.path,r.version])]));
    const result = {gameId:manifest.manifest.id,thing:thing.id,name:typeof thing.name === 'string' ? thing.name.slice(0,160) : thing.id,rigId:thing.look.rig,rigPath:file.path,rig,resources,slots,token,valuesPath:valuesFile.path,final:thing.final === true || thing.state === 'final',moves:namedMoves(thing.moves)};
    checkPreview(result);
    if (Buffer.byteLength(JSON.stringify(result)) > 48*1024) fail('The normalized rig snapshot exceeds the 48 KiB reply limit.');
    return {root,manifest,things,file,valuesFile,values,result};
  }
  readRig(input) { return this.snapshot(input).result; }
  current(input) { const state = this.snapshot(input); if (typeof input.expectedSnapshot !== 'string' || input.expectedSnapshot !== state.result.token) fail('The rig, pictures, thing or values changed. Your draft is retained; reload and review explicitly.'); return state; }
  imageRig(input) {
    const state = this.current(input), resource = state.result.resources.find(r => r.path === input.path), offset = input.offset ?? 0;
    if (!resource || !Number.isSafeInteger(offset) || offset < 0 || offset >= resource.size) fail('Choose a known rig picture and valid chunk offset.');
    const file = this.file(state.root,resource.path,4*1024*1024); if (file.version !== resource.version) fail('The rig picture changed while reading.');
    return {...resource,offset,base64:file.bytes.subarray(offset,offset+16384).toString('base64')};
  }
  saveRig(input,canWrite) { return this.write(input,canWrite,() => {
    const state = this.current(input), edits=[]; if (state.result.final) fail('Final things cannot be tuned. Clear Final explicitly in the catalogue first.');
    if (!object(input.changes) || !Object.keys(input.changes).length || Object.keys(input.changes).length > 24) fail('Choose one to 24 declared numeric dials.');
    for (const [path,value] of Object.entries(input.changes)) {
      const slot = state.result.slots[path]; if (!slot || typeof value !== 'number' || !Number.isFinite(value) || value < slot.min || value > slot.max) fail('The dial is unknown or outside its declared range.');
      const group = state.values[slot.group], entries = object(group.values) ? group.values : group;
      edits.push({path:[slot.group,...(object(group.values) ? ['values'] : []),slot.key,...(object(entries[slot.key]) ? ['value'] : [])],value});
    }
    checkPreview(state.result,input.changes);
    const prospective={...state.result,slots:Object.fromEntries(Object.entries(state.result.slots).map(([path,slot])=>[path,{...slot,value:input.changes[path]??slot.value}]))};
    if(Buffer.byteLength(JSON.stringify(prospective))>48*1024)fail('The normalized rig snapshot exceeds the 48 KiB reply limit.');
    // Recheck the complete read set immediately before the atomic values CAS.
    this.current(input); this.replace(state.root,state.valuesFile,replaceNumbers(state.valuesFile.text,edits));
    return this.readRig(input);
  }); }
  requestRig(input) {
    const {result} = this.current(input), move = Object.hasOwn(result.rig.moves ?? {},input.start) ? result.rig.moves[input.start] : null;
    if (!move || !Number.isInteger(input.frame) || input.frame < 0 || input.frame > Math.ceil(move.length*30) || typeof input.note !== 'string' || !input.note.trim() || input.note.length > 2000) fail('Choose a data move, bounded frame and correction note.');
    if (input.mark !== null && input.mark !== undefined && (!Array.isArray(input.mark) || input.mark.length !== 2 || !input.mark.every(n => Number.isFinite(n) && n >= 0 && n <= 1))) fail('Invalid frame mark.');
    const previewValues=input.previewValues ?? {};if(!object(previewValues)||Object.keys(previewValues).length>24)fail('Invalid preview dial values.');for(const [path,value]of Object.entries(previewValues)){const slot=result.slots[path];if(!slot||!Number.isFinite(value)||value<slot.min||value>slot.max)fail('Invalid preview dial value.');}
    checkPreview(result,previewValues);
    return {gameId:result.gameId,text:`Review this assembled 2D character move. This is a user correction request; preserve unrelated game files.\n${JSON.stringify({game:input.game ?? '',thing:result.thing,rig:result.rigPath,start:input.start,frame:input.frame,fps:30,seconds:rigFrameSeconds(move,input.frame),mark:input.mark ?? null,unsavedPreviewValues:previewValues,snapshot:result.token,note:input.note},null,2)}`};
  }
}
