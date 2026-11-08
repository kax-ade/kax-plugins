import { encodeModel } from './model-glb.mjs';
export function fixtureModel(animated=false){
 const bin=Buffer.alloc(40);[0,1,0,0,0,1,0,Math.SQRT1_2,0,Math.SQRT1_2].forEach((n,i)=>bin.writeFloatLE(n,i*4));
 const doc={asset:{version:'2.0',extras:{keep:true}},scene:0,scenes:[{nodes:[0]}],nodes:[{name:'Hips',children:[1]},{name:'Hand',translation:[0,1,0]}],skins:[{joints:[0,1]}],buffers:[{byteLength:40}],bufferViews:[{buffer:0,byteOffset:0,byteLength:8},{buffer:0,byteOffset:8,byteLength:32}],accessors:[{bufferView:0,componentType:5126,count:2,type:'SCALAR',min:[0],max:[1]},{bufferView:1,componentType:5126,count:2,type:'VEC4'}]};
 if(animated)doc.animations=[{name:'Wave',samplers:[{input:0,output:1,interpolation:'LINEAR'}],channels:[{sampler:0,target:{node:1,path:'rotation'}}]}];return encodeModel(doc,bin);
}

// Independently generated box mannequin, using only the licensed numeric rest skeleton.
// Vertices are rigidly weighted to their bone; inverse bind matrices preserve the rest shape.
export async function fixtureHumanoid(){
 const {libraryRig}=await import('./model-motion-library.mjs');
 const {rigWorld,inverseTurn,turnVector}=await import('./model-retarget.mjs');
 const rig=libraryRig(),worlds=rigWorld(rig),doc=structuredClone(rig.document),parts=[],positions=[],normals=[],joints=[],weights=[];
 doc.bufferViews=[];doc.accessors=[];let length=0;
 const accessor=(values,width,type,componentType=5126)=>{
  const data=componentType===5123?new Uint16Array(values):new Float32Array(values),bytes=Buffer.from(data.buffer),padding=(4-length%4)%4;parts.push(Buffer.alloc(padding),bytes);length+=padding;
  const view=doc.bufferViews.length;doc.bufferViews.push({buffer:0,byteOffset:length,byteLength:bytes.length});length+=bytes.length;
  const result=doc.accessors.length,record={bufferView:view,componentType,type,count:values.length/width};
  if(type==='VEC3'){record.min=Array.from({length:3},(_,axis)=>Math.min(...values.filter((_,i)=>i%3===axis)));record.max=Array.from({length:3},(_,axis)=>Math.max(...values.filter((_,i)=>i%3===axis)));}
  doc.accessors.push(record);return result;
 };
 const faces=[[[1,0,0],[0,0,-1],[0,1,0]],[[-1,0,0],[0,0,1],[0,1,0]],[[0,1,0],[1,0,0],[0,0,-1]],[[0,-1,0],[1,0,0],[0,0,1]],[[0,0,1],[1,0,0],[0,1,0]],[[0,0,-1],[-1,0,0],[0,1,0]]];
 for(let bone=0;bone<52;bone++){
  const node=doc.nodes[bone],start=worlds[bone].at,next=node.children?.[0],end=next===undefined?start:worlds[next].at,small=/thumb|index|middle|ring|pinky/.test(node.name),radius=small?.0055:node.name==='head'?.07:.03;
  const center=start.map((v,i)=>(v+end[i])/2),half=start.map((v,i)=>Math.max(radius,Math.abs(end[i]-v)/2));
  for(const [normal,u,v]of faces)for(const corner of [0,1,2,0,2,3]){
   const [su,sv]=[[-1,-1],[1,-1],[1,1],[-1,1]][corner];
   positions.push(...center.map((value,axis)=>value+(normal[axis]+su*u[axis]+sv*v[axis])*half[axis]));normals.push(...normal);joints.push(bone,0,0,0);weights.push(1,0,0,0);
  }
 }
 const position=accessor(positions,3,'VEC3'),normal=accessor(normals,3,'VEC3'),joint=accessor(joints,4,'VEC4',5123),weight=accessor(weights,4,'VEC4');
 const inverse=[];
 for(const world of worlds){const turn=inverseTurn(world.turn),x=turnVector(turn,[1,0,0]),y=turnVector(turn,[0,1,0]),z=turnVector(turn,[0,0,1]),offset=turnVector(turn,world.at.map(value=>-value));inverse.push(...x,0,...y,0,...z,0,...offset,1);}
 doc.skins[0].inverseBindMatrices=accessor(inverse,16,'MAT4');doc.skins[0].skeleton=0;
 doc.materials=[{name:'Cadre mannequin',pbrMetallicRoughness:{baseColorFactor:[.18,.57,.88,1],metallicFactor:0,roughnessFactor:.75}}];
 doc.meshes=[{name:'Cadre rigid skin mannequin',primitives:[{attributes:{POSITION:position,NORMAL:normal,JOINTS_0:joint,WEIGHTS_0:weight},material:0}]}];
 doc.nodes.push({name:'Mannequin',mesh:0,skin:0});doc.scene=0;doc.scenes=[{nodes:[0,52]}];
 return encodeModel(doc,Buffer.concat(parts));
}
