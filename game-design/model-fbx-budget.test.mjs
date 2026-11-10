import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { zlibSync } from 'fflate';
import { inspectFbx, fbxImage } from './model-fbx-budget.mjs';

const fixture = name => readFileSync(new URL(`./fixtures/fbx/${name}`,import.meta.url));
function string(value) { const bytes = Buffer.from(value), head = Buffer.alloc(5); head[0] = 83; head.writeUInt32LE(bytes.length,1); return Buffer.concat([head,bytes]); }
function record(name, props = [], children = []) { return {name,props,children}; }
function binary(nodes, version = 7400) {
  const wide = version === 7500, header = wide ? 25 : 13;
  function encode(node, at) {
    const name = Buffer.from(node.name), props = Buffer.concat(node.props), parts = [];
    let cursor = at + header + name.length + props.length;
    for (const child of node.children) { const bytes = encode(child,cursor); parts.push(bytes); cursor += bytes.length; }
    if (node.children.length) { parts.push(Buffer.alloc(header)); cursor += header; }
    const head = Buffer.alloc(header);
    if (wide) { head.writeBigUInt64LE(BigInt(cursor)); head.writeBigUInt64LE(BigInt(node.props.length),8); head.writeBigUInt64LE(BigInt(props.length),16); }
    else { head.writeUInt32LE(cursor); head.writeUInt32LE(node.props.length,4); head.writeUInt32LE(props.length,8); }
    head[header - 1] = name.length; return Buffer.concat([head,name,props,...parts]);
  }
  const head = Buffer.alloc(27); head.write('Kaydara FBX Binary  \0\x1a\0',0,'binary'); head.writeUInt32LE(version,23);
  const parts = [head]; let at = 27;
  for (const node of nodes) { const bytes = encode(node,at); parts.push(bytes); at += bytes.length; }
  parts.push(Buffer.alloc(header)); return Buffer.concat(parts);
}
function array(data, count = data.length / 4, type = 'i') {
  const compressed = zlibSync(data), head = Buffer.alloc(13); head[0] = type.charCodeAt(0); head.writeUInt32LE(count,1); head.writeUInt32LE(1,5); head.writeUInt32LE(compressed.length,9); return Buffer.concat([head,compressed]);
}
function scalar(value) { const b = Buffer.alloc(9); b[0] = 76; b.writeBigInt64LE(BigInt(value),1); return b; }
function numeric(input,type = 'd') {
  const width = {d:8,f:4,l:8,i:4}[type], b = Buffer.alloc(input.length * width);
  input.forEach((value,i) => type === 'd' ? b.writeDoubleLE(value,i * width) : type === 'f' ? b.writeFloatLE(value,i * width) : type === 'l' ? b.writeBigInt64LE(BigInt(value),i * width) : b.writeInt32LE(value,i * width));
  return array(b,input.length,type);
}
const obj = (name,id,type = '',children = [],label = `${name}${id}`) => record(name,[scalar(id),string(label),string(type)],children);
const link = (from,to,role) => record('C',[string(role === undefined ? 'OO' : 'OP'),scalar(from),scalar(to),...(role === undefined ? [] : [string(role)])]);
const scene = (objects = [],links = [],version = 7400,extra = []) => binary([record('Objects',[],objects),record('Connections',[],links),...extra],version);
const mesh = (indices = [0,1,-3],positions = [0,0,0,1,0,0,0,1,0],extra = [],id = 1) => obj('Geometry',id,'Mesh',[record('Vertices',[numeric(positions)]),record('PolygonVertexIndex',[numeric(indices,'i')]),...extra]);
const meshScene = (geometry = mesh(),extra = [],edges = []) => scene([geometry,obj('Model',2,'Mesh'),...extra],[link(1,2),link(2,0),...edges]);
const identity = [1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1];
function skinScene(influences = 1,indices = [0],weights = [1]) {
  const nodes = [mesh(),obj('Model',2,'Mesh'),obj('Deformer',3,'Skin')], links = [link(1,2),link(2,0),link(3,1)];
  for (let i=0;i<influences;i++) {
    const cluster = 10 + i * 2, bone = cluster + 1;
    nodes.push(obj('Deformer',cluster,'Cluster',[record('Indexes',[numeric(indices,'i')]),record('Weights',[numeric(weights)]),record('TransformLink',[numeric(identity)])]),obj('Model',bone,'LimbNode'));
    links.push(link(cluster,3),link(bone,cluster),link(bone,0));
  }
  return scene(nodes,links);
}
function animationScene({times = [0,46186158000],data = [0,90],extra = [],edges = [],attribute = 'R'} = {}) {
  const relation = {R:'Lcl Rotation',T:'Lcl Translation',S:'Lcl Scaling'}[attribute];
  return scene([obj('Model',1,'Null'),obj('AnimationStack',2),obj('AnimationLayer',3),obj('AnimationCurveNode',4,'',[],attribute),obj('AnimationCurve',5,'',[record('KeyTime',[numeric(times,'l')]),record('KeyValueFloat',[numeric(data,'f')])]),...extra],[link(1,0),link(3,2),link(4,3),link(4,1,relation),link(5,4,'d|X'),...edges]);
}
test('actual procedural FBX fixtures distinguish embedded and exact sibling resources',() => {
  const embedded = inspectFbx(fixture('humanoid-embedded.fbx')), sidecar = inspectFbx(fixture('humanoid-sidecar.fbx'));
  assert.equal(embedded.version,7400); assert.equal(embedded.images.length,1); assert.equal(embedded.pixels,16); assert.deepEqual(embedded.references,[]);
  assert.deepEqual(sidecar.references,['checker.png']); assert.equal(sidecar.images.length,0); assert.equal(sidecar.inflated,34076);
});
test('both supported integer widths validate actual compressed array output',() => {
  for (const version of [7400,7500]) assert.equal(inspectFbx(scene([],[],version,[record('UnusedArray',[array(new Uint8Array(4096))])])).inflated,4096);
});
test('declared small arrays cannot hide large actual decompression output',() => {
  assert.throws(() => inspectFbx(binary([record('Vertices',[array(new Uint8Array(1024 * 1024),1)])])),/compressed array exceeds/);
  assert.throws(() => inspectFbx(binary([record('Vertices',[array(new Uint8Array(4),2)])])),/does not match/);
  assert.throws(() => inspectFbx(binary([record('Vertices',[array(new Uint8Array(4),3000000)])])),/expansion budget/);
  assert.throws(() => inspectFbx(scene([],[],7400,[record('UnusedBytes',[array(new Uint8Array(2000001),2000001,'b')])])),/two-million-element/);
});
test('record offsets, depth, property bounds, wide integers and text/version mismatches refuse',() => {
  const bytes = binary([record('A',[string('hello')])]);
  for (const offset of [0,27,bytes.length + 1]) { const bad = Buffer.from(bytes); bad.writeUInt32LE(offset,27); assert.throws(() => inspectFbx(bad),/offset|terminator|bounds/); }
  const wide = binary([record('A')],7500); wide.writeBigUInt64LE(2n ** 63n,27); assert.throws(() => inspectFbx(wide),/safe integers/);
  let deep = record('leaf'); for (let i=0;i<66;i++) deep = record('child',[],[deep]);
  assert.throws(() => inspectFbx(binary([deep])),/depth/);
  const property = Buffer.from(bytes); property.writeUInt32LE(1000,35); assert.throws(() => inspectFbx(property),/escape/);
  assert.throws(() => inspectFbx(Buffer.alloc(100,32)),/binary FBX/);
  const version = Buffer.from(bytes); version.writeUInt32LE(7600,23); assert.throws(() => inspectFbx(version),/7.4\/7.5/);
});
test('unsupported image bytes and oversized pixels refuse before decode',() => {
  const png = fixture('checker.png'); assert.deepEqual(fbxImage(png),{width:4,height:4,mime:'image/png',pixels:16});
  const huge = Buffer.from(png); huge.writeUInt32BE(2049,16); assert.throws(() => fbxImage(huge),/2048/);
  assert.throws(() => fbxImage(Buffer.alloc(200)),/PNG\/JPEG/);
});

test('ordinary triangles, quads, skins and finite source clips pass their pre-loader budgets',() => {
  assert.doesNotThrow(() => inspectFbx(meshScene()));
  assert.doesNotThrow(() => inspectFbx(meshScene(mesh([0,1,2,-4],[0,0,0,1,0,0,1,1,0,0,1,0]))));
  assert.doesNotThrow(() => inspectFbx(skinScene(4)));
  assert.doesNotThrow(() => inspectFbx(animationScene()));
});
test('hostile polygon indices, float indices, n-gons and incomplete faces refuse before loader expansion',() => {
  for (const index of [3,2147483647,-2147483648]) assert.throws(() => inspectFbx(meshScene(mesh([0,1,index]))),/polygon index/);
  const wrongType = mesh(); wrongType.children[1].props = [numeric([0,1,-3],'d')];
  assert.throws(() => inspectFbx(meshScene(wrongType)),/supported numeric array/);
  assert.throws(() => inspectFbx(meshScene(mesh([...new Array(30000).fill(0),-3]))),/triangles and quads/);
  assert.throws(() => inspectFbx(meshScene(mesh([0,-2]))),/three or four/);
  assert.throws(() => inspectFbx(meshScene(mesh([0,1,2]))),/unterminated/);
});
test('encoded-small compressed repeated geometry cannot exceed aggregate expanded vertex budgets',() => {
  const quad = [0,1,2,-4], positions = [0,0,0,1,0,0,1,1,0,0,1,0];
  const many = count => Array.from({length:count},() => quad).flat();
  assert.throws(() => inspectFbx(meshScene(mesh(many(50001),positions))),/expanded geometry/);
  const first = mesh(many(25001),positions), second = mesh(many(25001),positions,[],3);
  assert.throws(() => inspectFbx(scene([first,second,obj('Model',2,'Mesh'),obj('Model',4,'Mesh')],[link(1,2),link(3,4),link(2,0),link(4,0)])),/expanded geometry/);
  assert.throws(() => inspectFbx(meshScene(mesh([0,1,-3],new Array(300003).fill(0)))),/input vertex/);
});
test('attribute indices and supported layer counts are checked before per-corner copies',() => {
  const normal = record('LayerElementNormal',[scalar(0)],[record('MappingInformationType',[string('ByPolygonVertex')]),record('ReferenceInformationType',[string('IndexToDirect')]),record('Normals',[numeric([0,0,1])]),record('NormalsIndex',[numeric([0,0,1],'i')])]);
  assert.throws(() => inspectFbx(meshScene(mesh(undefined,undefined,[normal]))),/attribute index is out of bounds/);
  const uv = record('LayerElementUV',[scalar(2)]);
  assert.throws(() => inspectFbx(meshScene(mesh(undefined,undefined,[uv]))),/attribute layers/);
  const nan = mesh(); nan.children[0].props = [numeric([0,0,0,1,0,0,0,NaN,0])];
  assert.throws(() => inspectFbx(meshScene(nan)),/finite supported/);
});
test('skin indexes, influence multiplicity and orphaned clusters are bounded before weight-table creation',() => {
  assert.throws(() => inspectFbx(skinScene(1,[2147483647])),/skin index/);
  assert.throws(() => inspectFbx(skinScene(1,[0,0],[.5,.5])),/duplicated/);
  assert.throws(() => inspectFbx(skinScene(1,[0],[2])),/skin index\/weight/);
  assert.throws(() => inspectFbx(skinScene(5)),/at most four/);
  assert.throws(() => inspectFbx(meshScene(mesh(),[obj('Deformer',3,'Cluster')])),/Unattached/);
  assert.throws(() => inspectFbx(meshScene(mesh(),[obj('Deformer',3,'BlendShape')])),/ordinary mesh/);
});
test('scene and connection fan-out, cycles and duplicate identities refuse',() => {
  assert.throws(() => inspectFbx(scene([obj('Model',1,'Null'),obj('Model',2,'Null')],[link(1,2),link(2,1)])),/acyclic/);
  assert.throws(() => inspectFbx(meshScene(mesh(),[obj('Model',3,'Mesh')],[link(1,3),link(3,0)])),/geometry model/);
  assert.throws(() => inspectFbx(meshScene(mesh(),[],[link(1,2)])),/Duplicate FBX connections/);
  assert.throws(() => inspectFbx(scene([obj('Model',1,'Null'),obj('Material',1)],[link(1,0)])),/duplicate or ambiguous/);
  assert.throws(() => inspectFbx(scene([obj('Geometry',1,'NurbsCurve')],[])),/ordinary mesh/);
});
test('animation angle subdivision, key times, sizes and layer/curve fan-out refuse before track creation',() => {
  assert.throws(() => inspectFbx(animationScene({data:[0,1000000000]})),/rotation steps/);
  assert.throws(() => inspectFbx(animationScene({data:[0,181]})),/rotation steps/);
  assert.throws(() => inspectFbx(animationScene({times:[0,0]})),/times must increase/);
  assert.throws(() => inspectFbx(animationScene({times:[0,601 * 46186158000]})),/ten-minute/);
  assert.throws(() => inspectFbx(animationScene({times:new Array(1025).fill(0),data:new Array(1025).fill(0)})),/animation key budget/);
  assert.throws(() => inspectFbx(animationScene({extra:[obj('AnimationStack',6)],edges:[link(3,6)]})),/animation layer stack/);
  assert.throws(() => inspectFbx(animationScene({extra:[obj('Model',6,'Null'),obj('AnimationCurveNode',7,'',[],'R')],edges:[link(6,0),link(7,3),link(7,6,'Lcl Rotation'),link(5,7,'d|X')]})),/animation curve parent/);
});
test('source animation key budgets are aggregate across separate tracks, not per curve',() => {
  const objects = [obj('AnimationStack',1),obj('AnimationLayer',2)], edges = [link(2,1)], times = Array.from({length:1024},(_,i) => i), data = times.map(() => 0);
  for (let i=0;i<6;i++) {
    const model = 10 + i * 10, curveNode = model + 1;
    objects.push(obj('Model',model,'Null'),obj('AnimationCurveNode',curveNode,'',[],'T')); edges.push(link(model,0),link(curveNode,2),link(curveNode,model,'Lcl Translation'));
    for (const [j,axis] of ['X','Y','Z'].entries()) { const id = model + 2 + j; objects.push(obj('AnimationCurve',id,'',[record('KeyTime',[numeric(times,'l')]),record('KeyValueFloat',[numeric(data,'f')])])); edges.push(link(id,curveNode,`d|${axis}`)); }
  }
  assert.throws(() => inspectFbx(scene(objects,edges)),/animation key budget/);
});
const video = (id,name = 'checker.png',extra = []) => obj('Video',id,'Clip',[record('RelativeFilename',[string(name)]),...extra]);
test('texture records, every Video child and filenames are exact and unique before bitmap decoding',() => {
  assert.doesNotThrow(() => inspectFbx(scene([video(1),obj('Texture',2)],[link(1,2)])));
  assert.throws(() => inspectFbx(scene([video(1),...Array.from({length:9},(_,i) => obj('Texture',i+2))],Array.from({length:9},(_,i) => link(1,i+2)))),/Texture count/);
  assert.throws(() => inspectFbx(scene([video(1),video(2,'other.png'),obj('Texture',3)],[link(1,3),link(2,3)])),/exactly one checked Video/);
  assert.throws(() => inspectFbx(scene([video(1),video(2,'CHECKER.PNG')],[])),/ambiguous FBX Video filenames/);
  assert.throws(() => inspectFbx(scene([video(1,'checker.png',[record('Filename',[string('/other/different.png')])])],[])),/unambiguous sibling/);
  assert.throws(() => inspectFbx(scene([video(1,'checker.png',[record('Content',[string('base64-bypass')])])],[])),/checked raw/);
  assert.throws(() => inspectFbx(scene([video(1,'checker.png',[record('RelativeFilename\0alias',[string('other.png')])])],[])),/unambiguous single property/);
});
test('binary-loader aliases cannot hide checked fields or executable nodes after a terminator',() => {
  const override = record('Properties70',[],[record('P',[string('Vertices'),string('Number'),string(''),string(''),scalar(1)])]);
  assert.throws(() => inspectFbx(meshScene(mesh(undefined,undefined,[override]))),/Properties70 override/);
  assert.throws(() => inspectFbx(scene([obj('Geometry\0alias',1,'NurbsCurve')],[])),/ordinary mesh/);
  assert.throws(() => inspectFbx(Buffer.concat([scene(),Buffer.alloc(256)])),/after the root terminator/);
  const booleanIdentity = obj('Model',1,'Null'); booleanIdentity.props[0] = Buffer.from([67,1]);
  assert.throws(() => inspectFbx(scene([booleanIdentity],[link(1,0)])),/object identity/);
});
test('Properties70 vectors, numeric scalars and text require exact typed finite values',() => {
  const check = (name,type,data) => inspectFbx(meshScene(mesh(undefined,undefined,[record('Properties70',[],[record('P',[string(name),string(type),string(''),string('A'),...data])])])));
  assert.doesNotThrow(() => check('Lcl Scaling','Lcl Scaling',[scalar(1),scalar(1),scalar(1)]));
  assert.doesNotThrow(() => check('TimeSpanStop','KTime',[scalar(600 * 46186158000)]));
  assert.doesNotThrow(() => check('DiffuseFactor','Number',[scalar(1)]));
  assert.doesNotThrow(() => check('Label','KString',[string('mesh')]));
  assert.doesNotThrow(() => check('Visible','bool',[Buffer.from([67,1])]));
  for (const data of [[string('1e309'),scalar(1),scalar(1)],[],[scalar(1),scalar(1)],[scalar(1),scalar(1),scalar(1),scalar(1)]]) assert.throws(() => check('Lcl Scaling','Lcl Scaling',data),/exact arity/);
  for (const [type,data] of [['Number',[string('1e309')]],['int',[string('1')]],['bool',[scalar(2)]],['KTime',[scalar(601 * 46186158000)]],['KString',[scalar(1)]],['Unknown',[scalar(1)]]]) assert.throws(() => check('Value',type,data),/exact arity/);
  for (const name of ['Lcl Scaling','PreRotation','GeometricScaling','DiffuseColor','Scaling']) {
    assert.throws(() => check(name,'Number',[scalar(1)]),/exact arity/);
    assert.throws(() => check(name,'KString',[string('xxx')]),/exact arity/);
  }
  for (const name of ['RotationOrder','UnitScaleFactor','Opacity']) assert.throws(() => check(name,'KString',[string('1e309')]),/exact arity/);
  assert.throws(() => check('ShadingModel','Number',[scalar(1)]),/exact arity/);
});
test('ordinary children cannot override binary-loader bookkeeping',() => {
  for (const name of ['singleProperty','propertyList','id','name','attrName','attrType','a','connections']) {
    const child = record(name,[name === 'singleProperty' ? Buffer.from([67,1]) : string('R')]);
    assert.throws(() => inspectFbx(meshScene(mesh(undefined,undefined,[child]))),/loader bookkeeping/);
  }
});
test('inherited object names cannot enter loader node or semantic string maps',() => {
  for (const name of [...Object.getOwnPropertyNames(Object.prototype),'prototype']) {
    assert.throws(() => inspectFbx(scene([],[],7400,[record(name,[scalar(1)])])),/record name/);
    assert.throws(() => inspectFbx(scene([obj('Material',1,'',[],name)])),/property name/);
  }
});
test('ordinary nodes cannot forge executable transform, texture or material property values',() => {
  for (const name of ['Lcl_Scaling','Lcl Scaling','PreRotation','GeometricScaling','DiffuseColor','Scaling','RotationOrder','Opacity','UnitScaleFactor']) {
    const poison = record(name,[],[record('value',[string('xxx')])]);
    assert.throws(() => inspectFbx(meshScene(mesh(),[obj('Model',3,'Null',[poison])],[link(3,0)])),/typed Properties70/);
  }
  const material = child => meshScene(mesh(),[obj('Material',3,'',[child])],[link(3,2)]);
  assert.doesNotThrow(() => inspectFbx(material(record('ShadingModel',[string('phong')]))));
  assert.throws(() => inspectFbx(material(record('ShadingModel',[],[record('value',[scalar(1)])]))),/single string/);
  assert.throws(() => inspectFbx(material(record('ShadingModel',[scalar(1)]))),/single string/);
});
