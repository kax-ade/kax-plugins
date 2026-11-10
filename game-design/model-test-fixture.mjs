import { encodeModel } from './model-glb.mjs';
export function fixtureModel(animated=false){
 const bin=Buffer.alloc(40);[0,1,0,0,0,1,0,Math.SQRT1_2,0,Math.SQRT1_2].forEach((n,i)=>bin.writeFloatLE(n,i*4));
 const doc={asset:{version:'2.0',extras:{keep:true}},scene:0,scenes:[{nodes:[0]}],nodes:[{name:'Hips',children:[1]},{name:'Hand',translation:[0,1,0]}],skins:[{joints:[0,1]}],buffers:[{byteLength:40}],bufferViews:[{buffer:0,byteOffset:0,byteLength:8},{buffer:0,byteOffset:8,byteLength:32}],accessors:[{bufferView:0,componentType:5126,count:2,type:'SCALAR',min:[0],max:[1]},{bufferView:1,componentType:5126,count:2,type:'VEC4'}]};
 if(animated)doc.animations=[{name:'Wave',samplers:[{input:0,output:1,interpolation:'LINEAR'}],channels:[{sampler:0,target:{node:1,path:'rotation'}}]}];return encodeModel(doc,bin);
}
