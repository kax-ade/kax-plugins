// Self-contained GLB transforms. No network, executable model content or external resources.
const LIMIT=4*1024*1024;
const fail=message=>{throw new Error(message);};
const clone=value=>JSON.parse(JSON.stringify(value));
function finite(values,count){return Array.isArray(values)&&values.length===count&&values.every(Number.isFinite);}
export function parseModel(bytes){
 if(!Buffer.isBuffer(bytes)||bytes.length<20||bytes.length>LIMIT||bytes.readUInt32LE(0)!==0x46546c67||bytes.readUInt32LE(4)!==2||bytes.readUInt32LE(8)!==bytes.length)fail('Choose one self-contained GLB 2 model of at most 4 MiB.');
 let offset=12,document,bin=Buffer.alloc(0),hasBin=false;
 while(offset<bytes.length){if(offset+8>bytes.length)fail('Truncated GLB chunk.');const size=bytes.readUInt32LE(offset),type=bytes.readUInt32LE(offset+4);offset+=8;if(size%4||offset+size>bytes.length)fail('Invalid GLB chunk bounds.');const chunk=bytes.subarray(offset,offset+size);offset+=size;
  if(type===0x4e4f534a&&document===undefined){try{document=JSON.parse(new TextDecoder('utf-8',{fatal:true}).decode(chunk));}catch{fail('Invalid GLB JSON.');}}
  else if(type===0x004e4942&&document!==undefined&&!hasBin){bin=chunk;hasBin=true;}
  else fail('Unsupported or duplicate GLB chunk.');
 }
 if(!document||document.asset?.version!=='2.0'||!Array.isArray(document.nodes)||document.nodes.length>512||!Array.isArray(document.buffers)||document.buffers.length!==1||document.buffers[0].uri||!Number.isSafeInteger(document.buffers[0].byteLength)||document.buffers[0].byteLength>bin.length||document.buffers[0].byteLength<0)fail('Unsupported GLB model structure.');
 if((document.images??[]).some(image=>image.uri)||(document.extensionsRequired??[]).length)fail('External images and required decoder extensions are not supported by model actions.');
 if((document.skins??[]).length>8||(document.animations??[]).length>64||(document.accessors??[]).length>4096||(document.bufferViews??[]).length>4096)fail('This model exceeds the bounded rig/clip limits.');
 for(const view of document.bufferViews??[]){if(view.buffer!==0||!Number.isSafeInteger(view.byteOffset??0)||!Number.isSafeInteger(view.byteLength)||view.byteLength<0||(view.byteOffset??0)<0||(view.byteOffset??0)+view.byteLength>document.buffers[0].byteLength)fail('Invalid model buffer view.');}
 for(const node of document.nodes){if(!node||typeof node!=='object'||node.matrix||node.rotation!==undefined&&!finite(node.rotation,4)||node.translation!==undefined&&!finite(node.translation,3)||node.scale!==undefined&&!finite(node.scale,3)||node.rotation!==undefined&&Math.abs(Math.hypot(...node.rotation)-1)>1e-3)fail('Model actions require finite TRS nodes without matrix transforms.');}
 const parents=new Map();
 for(const [index,node] of document.nodes.entries())for(const child of node.children??[]){if(!Number.isSafeInteger(child)||child<0||child>=document.nodes.length||child===index||parents.has(child))fail('Invalid or shared rig node hierarchy.');parents.set(child,index);}
 for(let node=0;node<document.nodes.length;node++){const seen=new Set();for(let at=node;at!==undefined;at=parents.get(at)){if(seen.has(at))fail('Cyclic rig hierarchy.');seen.add(at);}}
 const joints=new Set();for(const skin of document.skins??[]){if(!Array.isArray(skin.joints)||skin.joints.length<1||skin.joints.length>128||new Set(skin.joints).size!==skin.joints.length||skin.joints.some(joint=>!Number.isSafeInteger(joint)||!document.nodes[joint]))fail('Invalid skin joints.');for(const joint of skin.joints)joints.add(joint);}
 return {document,bin,parents,joints};
}
export function encodeModel(document,bin){
 const data=clone(document);data.buffers=[{byteLength:bin.length}];const raw=Buffer.from(JSON.stringify(data)),j=Buffer.alloc(Math.ceil(raw.length/4)*4,32),b=Buffer.alloc(Math.ceil(bin.length/4)*4);raw.copy(j);bin.copy(b);const result=Buffer.alloc(12+8+j.length+8+b.length);
 result.writeUInt32LE(0x46546c67);result.writeUInt32LE(2,4);result.writeUInt32LE(result.length,8);result.writeUInt32LE(j.length,12);result.writeUInt32LE(0x4e4f534a,16);j.copy(result,20);result.writeUInt32LE(b.length,20+j.length);result.writeUInt32LE(0x004e4942,24+j.length);b.copy(result,28+j.length);if(result.length>LIMIT)fail('The resulting model exceeds 4 MiB.');return result;
}
export function inspectModel(bytes){const {document,joints}=parseModel(bytes);return {bones:[...joints].map(index=>({index,name:typeof document.nodes[index].name==='string'?document.nodes[index].name.slice(0,80):`Node ${index}`})),clips:(document.animations??[]).map((clip,index)=>({index,name:typeof clip.name==='string'?clip.name.slice(0,80):`Clip ${index+1}`,channels:clip.channels?.length??0})),nodeCount:document.nodes.length};}
const near=(a,b)=>a.length===b.length&&a.every((value,i)=>Math.abs(value-b[i])<1e-5);
function rest(node){return [...(node.translation??[0,0,0]),...(node.rotation??[0,0,0,1]),...(node.scale??[1,1,1])];}
function floats(model,index,type){const accessor=model.document.accessors?.[index],width=type==='SCALAR'?1:type==='VEC3'?3:4;
 if(!accessor||accessor.type!==type||accessor.componentType!==5126||accessor.sparse||accessor.normalized||!Number.isSafeInteger(accessor.count)||accessor.count<1||accessor.count>20000)fail('Actions require bounded, non-sparse float animation accessors.');
 const view=model.document.bufferViews?.[accessor.bufferView],offset=(view?.byteOffset??0)+(accessor.byteOffset??0),stride=view?.byteStride??width*4;
 if(!view||!Number.isSafeInteger(accessor.byteOffset??0)||(accessor.byteOffset??0)<0||!Number.isSafeInteger(stride)||stride<width*4||(accessor.byteOffset??0)+(accessor.count-1)*stride+width*4>view.byteLength)fail('Animation accessor escapes its buffer view.');
 const values=[];for(let row=0;row<accessor.count;row++)for(let col=0;col<width;col++){const value=model.bin.readFloatLE(offset+row*stride+col*4);if(!Number.isFinite(value))fail('Animation values must be finite.');values.push(value);}return {accessor,values};
}
/** Strict same-rest-rig transfer. Differing rest poses/hierarchies are refused, never guessed. */
export function transferActions(targetBytes,sourceBytes,indices,mapping){
 const target=parseModel(targetBytes),source=parseModel(sourceBytes),doc=clone(target.document);
 if(!target.joints.size||!source.joints.size)fail('Both models need skin joints. Rig this model before adding actions.');
 if(!Array.isArray(indices)||indices.length<1||indices.length>24||new Set(indices).size!==indices.length||indices.some(index=>!Number.isSafeInteger(index)||!source.document.animations?.[index]))fail('Choose one to 24 existing action clips.');
 if(!mapping||typeof mapping!=='object'||Array.isArray(mapping)||Object.keys(mapping).length>256)fail('Review an explicit source-to-target joint map.');
 const mapped=new Map();for(const [from,to] of Object.entries(mapping)){if(!/^(0|[1-9]\d*)$/.test(from)||!source.joints.has(Number(from))||!target.joints.has(to)||[...mapped.values()].includes(to))fail('Joint mapping must be unique and belong to both rigs.');mapped.set(Number(from),to);}
 for(const [from,to] of mapped){if(!near(rest(source.document.nodes[from]),rest(doc.nodes[to])))fail('These joints have different rest transforms. General rest-pose retargeting is not supported.');
  const sp=source.parents.get(from),tp=target.parents.get(to);const hasSourceJointParent=sp!==undefined&&source.joints.has(sp),hasTargetJointParent=tp!==undefined&&target.joints.has(tp);if(hasSourceJointParent?(!mapped.has(sp)||mapped.get(sp)!==tp):hasTargetJointParent)fail('The mapped joint hierarchy differs.');
  if(sp!==undefined&&!source.joints.has(sp)||tp!==undefined&&!target.joints.has(tp)){if(sp===undefined||tp===undefined||!near(rest(source.document.nodes[sp]),rest(doc.nodes[tp]))||source.parents.has(sp)||target.parents.has(tp))fail('The rig root placement differs or has unsupported ancestors.');}
 }
 doc.animations??=[];doc.accessors??=[];doc.bufferViews??=[];let bin=Buffer.from(target.bin.subarray(0,target.document.buffers[0].byteLength));
 const append=(values,type)=>{const padding=(4-bin.length%4)%4;if(bin.length+padding+values.length*4>LIMIT||doc.accessors.length>=4096||doc.bufferViews.length>=4096)fail('The resulting model exceeds bounded output limits.');if(padding)bin=Buffer.concat([bin,Buffer.alloc(padding)]);const buffer=Buffer.alloc(values.length*4);values.forEach((value,index)=>buffer.writeFloatLE(value,index*4));const view=doc.bufferViews.length;doc.bufferViews.push({buffer:0,byteOffset:bin.length,byteLength:buffer.length});bin=Buffer.concat([bin,buffer]);const accessor=doc.accessors.length,width=type==='SCALAR'?1:type==='VEC3'?3:4;const entry={bufferView:view,componentType:5126,count:values.length/width,type};if(type==='SCALAR'){entry.min=[Math.min(...values)];entry.max=[Math.max(...values)];}doc.accessors.push(entry);return accessor;};
 for(const index of indices){const original=source.document.animations[index],name=original.name??`Clip ${index+1}`;if(typeof name!=='string'||name.length>160||original.extensions)fail('Choose a bounded plain action name without animation extensions.');
  if(doc.animations.some(clip=>clip.name===name))fail(`An action named ${name} already exists. Clip replacement needs an explicit version workflow.`);
  if(!Array.isArray(original.channels)||!original.channels.length||original.channels.length>512||!Array.isArray(original.samplers)||original.samplers.length>512)fail('Invalid or oversized animation.');
  const next={...clone(original),name,channels:[],samplers:[]},tracks=new Set();for(const channel of original.channels){const node=mapped.get(channel.target?.node),path=channel.target?.path,sampler=original.samplers[channel.sampler];
   if(channel.extensions||channel.target?.extensions||sampler?.extensions)fail('Animation extensions are unsupported.');
   if(node===undefined||!['rotation','translation','scale'].includes(path)||!sampler||!['LINEAR','STEP',undefined].includes(sampler.interpolation))fail('Every animated joint needs a compatible mapping; only linear/step TRS clips are supported.');
   const track=`${node}:${path}`;if(tracks.has(track))fail('Duplicate animation channels for one joint transform are not supported.');tracks.add(track);
   const input=floats(source,sampler.input,'SCALAR'),output=floats(source,sampler.output,path==='rotation'?'VEC4':'VEC3');
   if(output.accessor.count!==input.accessor.count||input.values.some((time,i)=>time<0||i>0&&time<=input.values[i-1]))fail('Action times must increase and match the output values.');
   if(path==='rotation')for(let i=0;i<output.values.length;i+=4){const length=Math.hypot(...output.values.slice(i,i+4));if(Math.abs(length-1)>1e-3)fail('Action rotations must be unit quaternions.');}
   next.channels.push({...clone(channel),target:{...clone(channel.target),node},sampler:next.samplers.length});next.samplers.push({...clone(sampler),input:append(input.values,'SCALAR'),output:append(output.values,path==='rotation'?'VEC4':'VEC3')});
  }doc.animations.push(next);
 }
 if(doc.animations.length>64)fail('The result exceeds 64 clips.');const result=encodeModel(doc,bin);parseModel(result);return result;
}
