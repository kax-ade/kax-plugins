import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parseModel, encodeModel, floats } from './model-glb.mjs';
import { fixtureModel } from './model-test-fixture.mjs';
import { retargetActions, rigWorld } from './model-retarget.mjs';
const near = (actual, expected, tolerance=1e-5) => {
  assert.equal(actual.length, expected.length);
  actual.forEach((value, index) => assert.ok(Math.abs(value-expected[index]) < tolerance, `${actual} differs from ${expected}`));
};
function change(bytes, edit) { const model=parseModel(bytes); edit(model.document, model.bin); return encodeModel(model.document, model.bin); }
function track(bytes, node, path) {
  const model=parseModel(bytes), animation=model.document.animations.at(-1), channel=animation.channels.find(item=>item.target.node===node&&item.target.path===path);
  const sampler=animation.samplers[channel.sampler];
  return { times:floats(model,sampler.input,'SCALAR').values, values:floats(model,sampler.output,path==='rotation'?'VEC4':'VEC3').values };
}
test('retargets an imported clip onto a different rest pose and limb proportions',()=>{
  const target=change(fixtureModel(),doc=>{doc.nodes[1].translation=[0,3,0];doc.nodes[1].rotation=[0,0,Math.SQRT1_2,Math.SQRT1_2];});
  const result=retargetActions(target,fixtureModel(true),[0],{0:0,1:1});
  near(track(result,1,'rotation').values.slice(0,4),[0,0,Math.SQRT1_2,Math.SQRT1_2]);
  near(track(result,1,'rotation').values.slice(-4),[.5,.5,.5,.5]);
  assert.deepEqual(parseModel(result).document.nodes,parseModel(target).document.nodes);
  assert.deepEqual(parseModel(result).document.asset.extras,{keep:true});
  assert.deepEqual(parseModel(result).bin.subarray(0,40),parseModel(target).bin.subarray(0,40));
  near(track(result,1,'rotation').times,[...Array.from({length:30},(_,i)=>i/30),1]);
});
test('helper nodes retain their rest transform while mapped descendant receives the desired world turn',()=>{
  const target=change(fixtureModel(),doc=>{
    doc.nodes.push({name:'Helper',rotation:[0,0,Math.SQRT1_2,Math.SQRT1_2],children:[1]});
    doc.nodes[0].children=[2];
  });
  const result=retargetActions(target,fixtureModel(true),[0],{0:0,1:1});
  // End desired hand world = Y90 * Z90; inverse(helper Z90) produces local X90.
  near(track(result,1,'rotation').values.slice(-4),[Math.SQRT1_2,0,0,Math.SQRT1_2]);
  assert.deepEqual(parseModel(result).document.nodes[2],parseModel(target).document.nodes[2]);
});
test('root displacement is scaled explicitly and target mesh proportions remain unchanged',()=>{
  const source=change(fixtureModel(true),doc=>{
    doc.animations[0].channels[0].target={node:0,path:'translation'};
    doc.accessors[1].type='VEC3';doc.bufferViews[1].byteLength=24;
  });
  const model=parseModel(source);[0,0,0,1,2,3].forEach((value,i)=>model.bin.writeFloatLE(value,8+i*4));
  const target=change(fixtureModel(),doc=>{doc.nodes[0].translation=[5,0,0];doc.nodes[1].translation=[0,4,0];});
  const result=retargetActions(target,encodeModel(model.document,model.bin),[0],{0:0,1:1},2);
  near(track(result,0,'translation').values.slice(-3),[7,4,6]);
  assert.deepEqual(parseModel(result).document.nodes[1].translation,[0,4,0]);
});
test('source parent motion is applied once to a mapped hierarchy',()=>{
  const source=change(fixtureModel(true),doc=>{doc.animations[0].channels[0].target.node=0;});
  const result=retargetActions(fixtureModel(),source,[0],{0:0,1:1});
  near(track(result,0,'rotation').values.slice(-4),[0,Math.SQRT1_2,0,Math.SQRT1_2]);
  near(track(result,1,'rotation').values.slice(-4),[0,0,0,1]);
});
test('STEP channels retain the transition with adjacent samples instead of a one-frame ramp',()=>{
  const source=change(fixtureModel(true),doc=>{doc.animations[0].samplers[0].interpolation='STEP';});
  const result=retargetActions(fixtureModel(),source,[0],{0:0,1:1}), output=track(result,1,'rotation');
  assert.ok(output.times.at(-2)>.9999);
  near(output.values.slice(-8,-4),[0,0,0,1]);
  near(output.values.slice(-4),[0,Math.SQRT1_2,0,Math.SQRT1_2]);
});
for (const [name,edit,pattern] of [
  ['nonuniform scale',doc=>{doc.nodes[0].scale=[1,2,1];},/uniform positive/],
  ['negative scale',doc=>{doc.nodes[0].scale=[-1,-1,-1];},/uniform positive/],
  ['duplicate track',doc=>{doc.animations[0].channels.push(structuredClone(doc.animations[0].channels[0]));},/Duplicate/],
  ['cubic interpolation',doc=>{doc.animations[0].samplers[0].interpolation='CUBICSPLINE';},/preserved animation sampler shape/],
  ['nonunit rotation',(_doc,bin)=>{bin.writeFloatLE(10,8);},/unit quaternion/],
  ['invalid time',(_doc,bin)=>{bin.writeFloatLE(-1,0);},/times/],
  ['accessor escape',doc=>{doc.accessors[1].byteOffset=4096;},/escapes/],
  ['too long',(_doc,bin)=>{bin.writeFloatLE(121,4);},/120seconds/],
])test(`retarget refuses ${name} before modifying source/target`,()=>{
  const source=change(fixtureModel(true),edit),target=fixtureModel(),before=Buffer.from(target);
  assert.throws(()=>retargetActions(target,source,[0],{0:0,1:1}),pattern);assert.deepEqual(target,before);
});
test('duplicate map destinations, missing animated joint and reversed ancestors are refused',()=>{
  assert.throws(()=>retargetActions(fixtureModel(),fixtureModel(true),[0],{0:0,1:0}),/unique/);
  assert.throws(()=>retargetActions(fixtureModel(),fixtureModel(true),[0],{0:0}),/Every animated/);
  assert.throws(()=>retargetActions(fixtureModel(),fixtureModel(true),[0],{0:1,1:0}),/ancestor/);
  assert.throws(()=>retargetActions(fixtureModel(),fixtureModel(true),[0],{0:0,1:1},0),/Root motion scale/);
});
test('existing target clips and nonfinite world transforms are not silently overwritten',()=>{
  assert.throws(()=>retargetActions(fixtureModel(true),fixtureModel(true),[0],{0:0,1:1}),/never overwritten/);
  const model=parseModel(fixtureModel());model.document.nodes[0].scale=[Infinity,Infinity,Infinity];
  assert.throws(()=>rigWorld(model),/uniform positive/);
});
