import { rigMoment, rigEnvelope, type Rig, type Move } from './rig-data.mjs';
type Matrix = [number,number,number,number,number,number];
type Picture = {canvas:HTMLCanvasElement;width:number;height:number};
export type RigPictures = Map<string,Picture>;
export const times = (a:Matrix,b:Matrix):Matrix => [a[0]*b[0]+a[2]*b[1],a[1]*b[0]+a[3]*b[1],a[0]*b[2]+a[2]*b[3],a[1]*b[2]+a[3]*b[3],a[0]*b[4]+a[2]*b[5]+a[4],a[1]*b[4]+a[3]*b[5]+a[5]];
export function rigPlaced(rig:Rig,move:Move|undefined,seconds:number,values:Record<string,number>) {
  const state = move ? rigMoment(move,seconds,values) : new Map(), joints = new Map<string,Matrix>(), pieces = new Map(rig.pose.map(p => [p.id,p]));
  const joint = (id:string):Matrix => {
    if (joints.has(id)) return joints.get(id)!;
    const p = pieces.get(id)!, s = state.get(id), angle = (s?.turn ?? 0)*Math.PI/180, scale = p.scale ?? 1;
    const local:Matrix = [Math.cos(angle)*scale,Math.sin(angle)*scale,-Math.sin(angle)*scale,Math.cos(angle)*scale,(p.at?.[0] ?? 0)+(s?.move[0] ?? 0),(p.at?.[1] ?? 0)+(s?.move[1] ?? 0)];
    const result = p.parent ? times(joint(p.parent),local) : local;
    if (result.some(n => !Number.isFinite(n) || Math.abs(n)>1e8)) throw new Error('The posed rig exceeds the rendering coordinate budget.');
    joints.set(id,result);return result;
  };
  return rig.pose.map(p => ({piece:p,matrix:joint(p.id),state:state.get(p.id),part:rig.parts[state.get(p.id)?.part ?? p.part]!}));
}
export function composeParts(rig:Rig,images:Map<string,HTMLImageElement>,doc:Document):RigPictures {
  const out:RigPictures = new Map();let pixels=0;
  for (const p of rig.pose) for (const [partId,part] of Object.entries(rig.parts)) {
    const tint = p.tint ?? part.tint ?? '', key = `${partId}:${tint}`; if (out.has(key)) continue;
    const image = images.get(part.file)!, region = part.region ?? [0,0,image.naturalWidth,image.naturalHeight], canvas = doc.createElement('canvas');if(out.size>=192||(pixels+=region[2]*region[3])>32000000)throw new Error('Composed rig pictures exceed their 192 canvas / 32 million pixel budget.');canvas.width=region[2];canvas.height=region[3];
    const ctx=canvas.getContext('2d')!;ctx.drawImage(image,...region,0,0,canvas.width,canvas.height);
    if (tint) { ctx.globalCompositeOperation='multiply';ctx.fillStyle=tint;ctx.fillRect(0,0,canvas.width,canvas.height);ctx.globalCompositeOperation='destination-in';ctx.drawImage(image,...region,0,0,canvas.width,canvas.height);ctx.globalCompositeOperation='source-over'; }
    if (part.over) ctx.drawImage(images.get(part.over)!,...region,0,0,canvas.width,canvas.height);
    out.set(key,{canvas,width:canvas.width,height:canvas.height});
  }
  return out;
}
export function rigBounds(rig:Rig,pictures:RigPictures,move:Move|undefined,values:Record<string,number>):number[] {
  const dimensions:Record<string,number[]>={};for(const [id,part]of Object.entries(rig.parts)){const picture=[...pictures].find(([key])=>key.startsWith(`${id}:`))?.[1];dimensions[id]=picture?[picture.width,picture.height]:[part.region?.[2]??0,part.region?.[3]??0];}
  return rigEnvelope(rig,dimensions,move,values);
}
export function drawRig(canvas:HTMLCanvasElement,rig:Rig,pictures:RigPictures,move:Move|undefined,seconds:number,values:Record<string,number>,box:number[],mark?:number[]|null) {
  const ctx=canvas.getContext('2d')!;ctx.setTransform(1,0,0,1,0,0);ctx.clearRect(0,0,canvas.width,canvas.height);
  const fit=Math.min(canvas.width/(box[2]!*1.25),canvas.height/(box[3]!*1.25)), tx=canvas.width/2-(box[0]!+box[2]!/2)*fit,ty=canvas.height/2-(box[1]!+box[3]!/2)*fit;
  for (const {piece,matrix,state,part} of rigPlaced(rig,move,seconds,values)) {
    if (!(state?.show ?? !piece.hidden)) continue;
    const id=state?.part ?? piece.part,picture=pictures.get(`${id}:${piece.tint ?? part.tint ?? ''}`)!,scale=part.scale ?? 1,pivot=part.pivot ?? [0.5,0.5];
    ctx.setTransform(fit,0,0,fit,tx,ty);ctx.transform(...matrix);ctx.scale((state?.stretch[0] ?? 1)*scale,(state?.stretch[1] ?? 1)*scale);ctx.drawImage(picture.canvas,-pivot[0]*picture.width,-pivot[1]*picture.height);
  }
  ctx.setTransform(1,0,0,1,0,0);
  if(mark){ctx.strokeStyle='#ff6b35';ctx.lineWidth=4;ctx.beginPath();ctx.arc(mark[0]!*canvas.width,mark[1]!*canvas.height,15,0,Math.PI*2);ctx.stroke();}
}
