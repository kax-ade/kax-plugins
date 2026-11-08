import { readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { encodeModel, parseModel } from './model-glb.mjs';
import { inverseTurn, multiplyTurns, unitTurn, turnVector, rigWorld, jointMap, retargetWorldClips } from './model-retarget.mjs';

const fail = message => { throw new Error(message); };
const sha = bytes => createHash('sha256').update(bytes).digest('hex');
let loaded;
export function motionLibrary() {
  if (loaded) return loaded;
  const bytes = readFileSync(new URL('./motions/index.json', import.meta.url));
  const tracks = readFileSync(new URL('./motions/tracks.bin', import.meta.url));
  loaded = readMotionLibrary(bytes,tracks);
  return loaded;
}
export function readMotionLibrary(bytes,tracks) {
  const index=JSON.parse(bytes);
  if (index.version !== 1 || index.fps !== 30 || index.license !== 'CC0-1.0' || index.bones?.length !== 52 || index.actions?.length !== 252 || sha(tracks) !== index.sha256) fail('The bundled CC0 motion library is incomplete or changed.');
  let end = 0;
  const names = new Set(), ids = new Set();
  for (const bone of index.bones) {
    if (typeof bone.name !== 'string' || names.has(bone.name) || !Array.isArray(bone.at) || bone.at.length !== 3 || !Array.isArray(bone.turn) || bone.turn.length !== 4 || [...bone.at,...bone.turn].some(value => !Number.isFinite(value))) fail('Invalid motion-library rest measurements.');
    names.add(bone.name);
  }
  for (const action of index.actions) {
    if (typeof action.id !== 'string' || ids.has(action.id) || typeof action.clip !== 'string' || action.clip.length > 160 || !Number.isSafeInteger(action.frames) || action.frames < 2 || action.frames > 4000 || action.offset !== end) fail('Invalid motion-library frame inventory.');
    ids.add(action.id); end += action.frames*(52*8+12);
  }
  if (end !== tracks.length) fail('Invalid motion-library binary bounds.');
  return { index, tracks, version: sha(Buffer.concat([bytes, Buffer.from(index.sha256)])) };
}

const clean = name => name.toLowerCase().replace(/^.*:/,'').replace(/[^a-z0-9]/g,'').replace(/^(mixamorig|armature|jbipc?)/,'');
const BODY = {
  hips:['hips','pelvis','hip'], spine:['spine','spine0','spine01'], 'spine-mid':['spine1','spine02'], chest:['chest','spine2','spine03','upperchest'], neck:['neck','neck01'], head:['head'],
};
function boneAliases(name) {
  if (BODY[name]) return BODY[name];
  const match = /^(.*)-([lr])$/.exec(name);
  if (!match) return [clean(name)];
  const [, part, side] = match, word = side === 'l' ? 'left' : 'right';
  const pieces = {
    shoulder:['shoulder','clavicle'], 'upper-arm':['upperarm','arm'], forearm:['forearm','lowerarm'], hand:['hand'],
    thigh:['thigh','upleg','upperleg'], calf:['calf','leg','lowerleg'], foot:['foot'], toe:['toe','toebase','ball','toes'],
  };
  const finger = /^(thumb|index|middle|ring|pinky)-([123])$/.exec(part);
  if (finger) {
    const [, digit, joint] = finger;
    return [`${side}${digit}${joint}`,`${digit}0${joint}${side}`,`${word}hand${digit}${joint}`,`${word}${digit}${joint}`];
  }
  return (pieces[part] ?? [part]).flatMap(piece => [`${piece}${side}`,`${side}${piece}`,`${word}${piece}`,`${piece}${word}`]);
}
export function libraryMapping(target) {
  const { index } = motionLibrary(), mapping = {}, used = new Set();
  const byName = new Map();
  for (const node of target.joints) {
    const name = clean(target.document.nodes[node].name ?? '');
    if (!name) continue;
    if (byName.has(name)) byName.set(name, null); else byName.set(name, node);
  }
  index.bones.forEach((bone, from) => {
    const found = new Set([clean(bone.name),...boneAliases(bone.name)].map(alias => byName.get(alias)).filter(value => value !== undefined && value !== null));
    if (found.size !== 1) return;
    const to = [...found][0];
    if (!used.has(to)) { mapping[from] = to; used.add(to); }
  });
  return mapping;
}

function boneParent(name) {
  if (name === 'hips') return undefined;
  const body = { spine:'hips', 'spine-mid':'spine', chest:'spine-mid', neck:'chest', head:'neck' };
  if (body[name]) return body[name];
  const match = /^(.*)-([lr])$/.exec(name);
  if (!match) fail('Unknown CC0 library bone.');
  const [, part, side] = match;
  const finger = /^(thumb|index|middle|ring|pinky)-([123])$/.exec(part);
  if (finger) return finger[2] === '1' ? `hand-${side}` : `${finger[1]}-${Number(finger[2])-1}-${side}`;
  const parent = { shoulder:'chest', 'upper-arm':'shoulder', forearm:'upper-arm', hand:'forearm', thigh:'hips', calf:'thigh', foot:'calf', toe:'foot' }[part];
  if (!parent) fail('Unknown CC0 library limb.');
  return ['chest','hips'].includes(parent) ? parent : `${parent}-${side}`;
}
export function libraryRig() {
  const { index } = motionLibrary(), indices = new Map(index.bones.map((bone, i) => [bone.name,i]));
  const nodes = index.bones.map(bone => {
    const parentName = boneParent(bone.name), parent = parentName === undefined ? undefined : index.bones[indices.get(parentName)];
    const inverse = parent ? inverseTurn(unitTurn(parent.turn)) : [0,0,0,1];
    const translation = parent ? turnVector(inverse,bone.at.map((value,i)=>value-parent.at[i])) : bone.at;
    return { name:bone.name, translation, rotation:unitTurn(multiplyTurns(inverse,unitTurn(bone.turn))) };
  });
  index.bones.forEach((bone,i) => { const parent=boneParent(bone.name); if(parent !== undefined) (nodes[indices.get(parent)].children ??= []).push(i); });
  return parseModel(encodeModel({asset:{version:'2.0'},nodes,buffers:[{byteLength:0}],skins:[{joints:nodes.map((_,i)=>i)}]},Buffer.alloc(0)));
}

const SEARCH = {
  walk:['走','行走','歩く','歩行'], jog:['慢跑','ジョギング'], sprint:['冲刺','衝刺','ダッシュ'], run:['跑','跑步','走る','ラン'],
  idle:['待机','待機','站立'], jump:['跳','跳跃','ジャンプ'], sword:['剑','剣'], bow:['弓'], swim:['游泳','泳ぐ'],
  climb:['爬','攀爬','登る'], death:['死亡','死'], hit:['受击','被击','被弾'], dance:['跳舞','ダンス'], sit:['坐','座る'],
  left:['左'], right:['右'], fwd:['前','前进','前進'], bwd:['后','後','后退','後退'], zombie:['僵尸','ゾンビ'],
};
function searchable(action) {
  let text = action.clip.replace(/([a-z0-9])([A-Z])/g,'$1 $2').toLowerCase().replaceAll('_',' ');
  if (/jog|sprint/.test(text)) text += ' run';
  for (const [word, labels] of Object.entries(SEARCH)) if (text.includes(word)) text += ' '+labels.join(' ');
  return text;
}
const poseCache = new Map();
/** Numeric silhouette of bundled CC0 data only, not a promise that a target rig fits. */
export function motionPose(library, action) {
  const bones = library.index.bones.slice(0, 22);
  const parents = bones.map(bone => bones.findIndex(parent => parent.name === boneParent(bone.name)));
  const turnsAt = frame => bones.map((_, bone) => unitTurn(Array.from({ length: 4 }, (_, c) => library.tracks.readInt16LE(action.offset + (frame * 52 + bone) * 8 + c * 2) / 32767)));
  let frame = 0, best = -1;
  // All tracks already share the bundled30Hz world-rotation timeline.
  for (let sample = 0; sample < action.frames; sample++) {
    const turns = turnsAt(sample);
    const score = turns.reduce((sum, turn, bone) => {
      const rest = unitTurn(bones[bone].turn);
      const dot = Math.abs(turn.reduce((value, v, c) => value + v * rest[c], 0));
      return sum + 2 * Math.acos(Math.min(1, dot));
    }, 0);
    if (score > best) { best = score; frame = sample; }
  }
  const turns = turnsAt(frame), places = [];
  for (let bone = 0; bone < bones.length; bone++) {
    const parent = parents[bone];
    if (parent < 0) {
      places.push(Array.from({ length: 3 }, (_, c) => library.tracks.readFloatLE(action.offset + action.frames * 52 * 8 + frame * 12 + c * 4)));
    } else {
      const local = turnVector(inverseTurn(unitTurn(bones[parent].turn)), bones[bone].at.map((v, c) => v - bones[parent].at[c]));
      const offset = turnVector(turns[parent], local);
      places.push(places[parent].map((v, c) => v + offset[c]));
    }
  }
  const headTop = turnVector(turns[5], turnVector(inverseTurn(unitTurn(bones[5].turn)), [0, .18, 0]));
  places.push(places[5].map((v, c) => v + headTop[c]));
  const yaw = Math.PI / 6, tip = Math.PI / 18;
  const seen = places.map(([x, y, z]) => {
    const depth = -x * Math.sin(yaw) + z * Math.cos(yaw);
    return [x * Math.cos(yaw) + z * Math.sin(yaw), y * Math.cos(tip) - depth * Math.sin(tip), y * Math.sin(tip) + depth * Math.cos(tip)];
  });
  const low = [0, 1, 2].map(c => Math.min(...seen.map(p => p[c])));
  const high = [0, 1, 2].map(c => Math.max(...seen.map(p => p[c])));
  const span = Math.max(1, ...high.map((v, c) => v - low[c])) * 1.28;
  const points = seen.flatMap(p => p.map((v, c) => {
    const centred = (v - (low[c] + high[c]) / 2) / span;
    return Math.round((c === 0 ? .5 + centred : c === 1 ? .5 - centred : centred) * 1000) / 1000;
  }));
  if (points.some(v => !Number.isFinite(v))) fail('Invalid bundled motion pose.');
  return { version: 1, frame, points };
}
function cachedPose(action) {
  if (!poseCache.has(action.id)) poseCache.set(action.id, motionPose(motionLibrary(), action));
  // Callers cannot mutate the retained thumbnail for subsequent requests.
  return structuredClone(poseCache.get(action.id));
}
export function listLibrary(query='', offset=0) {
  if (typeof query !== 'string' || query.length > 160 || !Number.isSafeInteger(offset) || offset < 0 || offset > 252) fail('Use a bounded motion search.');
  const library=motionLibrary(), words=query.toLowerCase().trim().split(/\s+/).filter(Boolean);
  const matches=library.index.actions.filter(action=>words.every(word=>searchable(action).includes(word)));
  return { version:library.version, license:'CC0-1.0', artist:'Quaternius', total:library.index.actions.length, matched:matches.length,
    bones:library.index.bones.map((bone,index)=>({index,name:bone.name})),
    actions:matches.slice(offset,offset+32).map(action=>({id:action.id,name:action.clip.replace(/([a-z0-9])([A-Z])/g,'$1 $2').replaceAll('_',' '),clip:action.clip,seconds:(action.frames-1)/30,loop:action.loop,pose:cachedPose(action)})),
    next:offset+32 < matches.length ? offset+32 : null };
}

const vectorMinus = (a,b) => a.map((value,i)=>value-b[i]);
const vectorDot = (a,b) => a.reduce((sum,value,i)=>sum+value*b[i],0);
const vectorCross = (a,b) => [a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]];
function direction(v) {
  const length=Math.hypot(...v);
  if(!Number.isFinite(length)||length<1e-6)fail('This mapped humanoid has a degenerate rest-pose limb or palm.');
  return v.map(value=>value/length);
}
function frameTurn(primary, secondary) {
  const x=direction(primary), dot=vectorDot(secondary,x), y=direction(secondary.map((value,i)=>value-dot*x[i])), z=vectorCross(x,y);
  const m00=x[0],m01=y[0],m02=z[0],m10=x[1],m11=y[1],m12=z[1],m20=x[2],m21=y[2],m22=z[2],trace=m00+m11+m22;
  let q;
  if(trace>0){const s=Math.sqrt(trace+1)*2;q=[(m21-m12)/s,(m02-m20)/s,(m10-m01)/s,s/4];}
  else if(m00>m11&&m00>m22){const s=Math.sqrt(1+m00-m11-m22)*2;q=[s/4,(m01+m10)/s,(m02+m20)/s,(m21-m12)/s];}
  else if(m11>m22){const s=Math.sqrt(1+m11-m00-m22)*2;q=[(m01+m10)/s,s/4,(m12+m21)/s,(m02-m20)/s];}
  else{const s=Math.sqrt(1+m22-m00-m11)*2;q=[(m02+m20)/s,(m12+m21)/s,s/4,(m10-m01)/s];}
  return unitTurn(q);
}
/** Bone and palm geometry supplies the axes, independently of exporter bone-axis names. */
export function anatomicalAlignments(target, mapping) {
  const library=motionLibrary(), worlds=rigWorld(target), source=new Map(library.index.bones.flatMap((bone,i)=>mapping[i]===undefined?[]:[[bone.name,bone.at]])), destination=new Map();
  library.index.bones.forEach((bone,i)=>{if(mapping[i]!==undefined)destination.set(bone.name,worlds[mapping[i]]?.at);});
  function frames(points) {
    const up=direction(vectorMinus(points.get('head'),points.get('hips')));
    const across=direction(vectorMinus(points.get('upper-arm-l'),points.get('upper-arm-r'))), forward=direction(vectorCross(across,up));
    const result=new Map();
    for(const [name,point] of points){
      if(!point)continue;
      let next;
      for(const bone of library.index.bones)if(boneParent(bone.name)===name&&points.has(bone.name)){next=points.get(bone.name);break;}
      const parent=boneParent(name);
      let primary=next ? vectorMinus(next,point) : parent&&points.has(parent) ? vectorMinus(point,points.get(parent)) : up;
      let secondary=forward;
      const hand=/^(?:hand|thumb-[123]|index-[123]|middle-[123]|ring-[123]|pinky-[123])-([lr])$/.exec(name);
      if(hand&&points.has(`index-1-${hand[1]}`)&&points.has(`pinky-1-${hand[1]}`)){
        secondary=vectorMinus(points.get(`pinky-1-${hand[1]}`),points.get(`index-1-${hand[1]}`));
        if(name.startsWith('hand-')&&points.has(`middle-1-${hand[1]}`))primary=vectorMinus(points.get(`middle-1-${hand[1]}`),point);
      }
      const normal=direction(primary);
      if(Math.abs(vectorDot(normal,direction(secondary)))>.999)secondary=across;
      result.set(name,frameTurn(primary,secondary));
    }
    return result;
  }
  const a=frames(source),b=frames(destination),result=new Map();
  library.index.bones.forEach((bone,i)=>{if(mapping[i]!==undefined)result.set(i,unitTurn(multiplyTurns(b.get(bone.name),inverseTurn(a.get(bone.name)))));});
  return result;
}

export function applyLibrary(targetBytes, ids, mapping, expectedVersion, rootMotionScale=1) {
  const library=motionLibrary(), target=parseModel(targetBytes), source=libraryRig();
  if (library.version !== expectedVersion) fail('The motion library changed. Review its current inventory.');
  if (!Array.isArray(ids) || !ids.length || ids.length > 24 || new Set(ids).size !== ids.length) fail('Choose one to24 different library motions.');
  const required=['hips','head','upper-arm-l','forearm-l','hand-l','upper-arm-r','forearm-r','hand-r','thigh-l','calf-l','foot-l','thigh-r','calf-r','foot-r'];
  if (required.some(name=>mapping?.[library.index.bones.findIndex(bone=>bone.name===name)] === undefined)) fail('The offline humanoid library needs mapped hips, head, both arms/hands and legs/feet. Rig or review this model first.');
  // Partial fingers remain still; never animate a guessed incomplete hand.
  const selectedMapping={...mapping};
  for (const side of ['l','r']) {
    const fingers=library.index.bones.map((bone,i)=>({bone,i})).filter(({bone})=>/^(thumb|index|middle|ring|pinky)-/.test(bone.name)&&bone.name.endsWith('-'+side));
    if(fingers.some(({i})=>selectedMapping[i]===undefined))for(const {i} of fingers)delete selectedMapping[i];
  }
  jointMap(source,target,selectedMapping);
  const clips=ids.map(id=>{
    const action=library.index.actions.find(row=>row.id===id);
    if(!action)fail('Choose a motion from the current library.');
    return {name:action.id,times:Array.from({length:action.frames},(_,i)=>Math.fround(i/30)),world(frame){
      const hipsStart=action.offset+action.frames*52*8;
      return library.index.bones.map((bone,boneIndex)=>{
        const start=action.offset+(frame*52+boneIndex)*8;
        const turn=unitTurn(Array.from({length:4},(_,component)=>library.tracks.readInt16LE(start+component*2)/32767));
        const at=boneIndex===0 ? Array.from({length:3},(_,component)=>library.tracks.readFloatLE(hipsStart+frame*12+component*4)) : bone.at;
        if(at.some(value=>!Number.isFinite(value)))fail('Invalid bundled hip positions.');
        return {turn,at};
      });
    }};
  });
  return retargetWorldClips(target,source,clips,selectedMapping,rootMotionScale,anatomicalAlignments(target,selectedMapping));
}
