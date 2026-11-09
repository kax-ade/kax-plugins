import { Unzlib } from 'fflate';

export const FBX_LIMIT = 4 * 1024 * 1024;
export const FBX_CONVERTER = 'cadre-three-0.185.1-v1';
const fail = message => { throw new Error(message); };
const utf8 = new TextDecoder('utf-8', { fatal: true });
const inheritedNames = new Set([...Object.getOwnPropertyNames(Object.prototype),'prototype']);
const bookkeepingNames = new Set(['singleProperty','propertyList','id','name','attrName','attrType','a','connections']);
// Names whose .value the supported loader paths consume. They must originate in
// typed Properties70 entries, never in an ordinary child with a forged value.
const vectorNames = new Set(['Lcl_Translation','Lcl_Rotation','Lcl_Scaling','PreRotation','PostRotation','ScalingOffset','ScalingPivot','RotationOffset','RotationPivot','GeometricTranslation','GeometricRotation','GeometricScaling','Scaling','Translation','Diffuse','DiffuseColor','Emissive','EmissiveColor','Specular','SpecularColor','AmbientColor']);
const numericNames = new Set(['InheritType','RotationOrder','UpAxis','UnitScaleFactor','WrapModeU','WrapModeV','BumpFactor','DisplacementFactor','EmissiveFactor','TransparencyFactor','Opacity','ReflectionFactor','Shininess']);

/** Inspect encoded images before any browser decoder sees them. No allocations from dimensions. */
export function fbxImage(bytes) {
  if (!(bytes instanceof Uint8Array) || bytes.length < 24 || bytes.length > FBX_LIMIT) fail('Choose a bounded PNG or JPEG texture.');
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let width, height, mime;
  if ([137,80,78,71,13,10,26,10].every((value, i) => bytes[i] === value)) {
    if (view.getUint32(8) !== 13 || utf8.decode(bytes.subarray(12,16)) !== 'IHDR') fail('Invalid PNG texture header.');
    width = view.getUint32(16); height = view.getUint32(20); mime = 'image/png';
  } else if (bytes[0] === 255 && bytes[1] === 216) {
    let at = 2;
    while (at < bytes.length) {
      if (bytes[at++] !== 255) fail('Invalid JPEG texture header.');
      while (bytes[at] === 255) at++;
      const marker = bytes[at++];
      if (marker === 217 || marker === 218) break;
      if (marker === 1 || marker >= 208 && marker <= 215) continue;
      if (at + 2 > bytes.length) fail('Truncated JPEG texture header.');
      const size = view.getUint16(at);
      if (size < 2 || at + size > bytes.length) fail('Invalid JPEG segment bounds.');
      if ([192,193,194].includes(marker)) {
        if (size < 8 || bytes[at + 2] !== 8) fail('Unsupported JPEG texture.');
        height = view.getUint16(at + 3); width = view.getUint16(at + 5); mime = 'image/jpeg'; break;
      }
      at += size;
    }
  }
  if (!mime || !width || !height || width > 2048 || height > 2048) fail('Textures must be PNG/JPEG, at most 2048 × 2048 pixels.');
  return { width, height, mime, pixels: width * height };
}

function field(node, name, required = true) {
  const found = node.children.filter(child => child.name === name);
  if (!found.length && !required) return undefined;
  if (found.length !== 1 || !found[0].single || found[0].props.length !== 1) fail(`FBX ${name} must be one unambiguous single property.`);
  return found[0].props[0];
}
function values(node, name, types, required = true) {
  const value = field(node,name,required);
  if (value === undefined && !required) return undefined;
  if (!value || !types.includes(value.type) || typeof value.get !== 'function') fail(`FBX ${name} needs a supported numeric array.`);
  return value;
}

/** Bound the work FBXLoader performs BEFORE it creates BufferGeometry/skins/tracks.
 * Supported subset deliberately excludes n-gons, morphs, NURBS and graph fan-out.
 * These are aggregate limits, not limits per mesh/clip that can be multiplied.
 */
function preflight(nodes) {
  const roots = nodes.filter(node => !node.parent), rootNames = new Set();
  for (const node of roots) { if (rootNames.has(node.name)) fail('Duplicate FBX root containers are unsupported.'); rootNames.add(node.name); }
  const container = roots.find(node => node.name === 'Objects'), links = roots.find(node => node.name === 'Connections');
  if (!container || !links || container.props.length || links.props.length) fail('FBX needs explicit Objects and Connections containers.');
  const objects = new Map(), kinds = new Map();
  const supported = new Set(['Geometry','Model','NodeAttribute','Deformer','Pose','Material','Texture','Video','AnimationStack','AnimationLayer','AnimationCurveNode','AnimationCurve']);
  if (container.children.length > 2048) fail('FBX object budget exceeded.');
  for (const node of container.children) {
    const [id,name,type] = node.props;
    if (!supported.has(node.name) || node.props.length !== 3 || !Number.isSafeInteger(id) || id <= 0 || objects.has(id) || typeof name !== 'string' || name.length > 200 || typeof type !== 'string') fail('Unsupported, duplicate or ambiguous FBX object identity/type.');
    objects.set(id,node);
    const group = kinds.get(node.name) ?? []; group.push(node); kinds.set(node.name,group);
    if (node.name === 'Geometry' && type !== 'Mesh' || node.name === 'Deformer' && !['Skin','Cluster'].includes(type) || node.name === 'Model' && !['Mesh','LimbNode','Root','Null'].includes(type) || node.name === 'NodeAttribute' && !['LimbNode','Root','Null'].includes(type) || node.name === 'Pose' && type !== 'BindPose') fail('Only ordinary mesh, model and skin FBX structures are supported.');
  }
  const group = name => kinds.get(name) ?? [];
  for (const [name,limit] of [['Geometry',32],['Model',256],['NodeAttribute',256],['Deformer',160],['Pose',4],['Material',32],['Texture',8],['Video',8],['AnimationStack',8],['AnimationLayer',8],['AnimationCurveNode',256],['AnimationCurve',768]]) if (group(name).length > limit) fail(`FBX ${name} count exceeds its finite supported budget.`);

  // BinaryParser merges Properties70 into its parent. Do not let a P entry hide
  // checked arrays, connections or loader metadata behind the independent tree.
  const structural = new Set([...nodes.map(node => node.name),'a','id','name','attrName','attrType','singleProperty','propertyList','connections']);
  for (const node of nodes) {
    if (bookkeepingNames.has(node.name)) fail('FBX records cannot override loader bookkeeping.');
    if (vectorNames.has(node.name.replace(/^Lcl /,'Lcl_')) || numericNames.has(node.name)) fail('FBX semantic properties require typed Properties70 entries.');
    if (node.name === 'ShadingModel' && (!node.single || node.props.length !== 1 || typeof node.props[0] !== 'string')) fail('FBX ordinary ShadingModel must be a single string.');
    if (node.parent && ['Objects','Connections'].includes(node.name)) fail('Nested FBX executable containers are unsupported.');
    if (node.name !== 'Properties70') continue;
    let root = node; while (root.parent) root = root.parent;
    if (root !== container && root.name !== 'GlobalSettings') continue;
    const names = new Set();
    for (const entry of node.children) {
      const name = typeof entry.props[0] === 'string' ? entry.props[0].replace(/^Lcl /,'Lcl_') : '';
      if (entry.name !== 'P' || entry.children.length || entry.props.length < 4 || entry.props.slice(0,4).some(value => typeof value !== 'string') || !name || structural.has(name) || names.has(name) || entry.props.some(value => value && typeof value === 'object')) fail(`Ambiguous FBX Properties70 override ${name} is unsupported.`);
      const type = entry.props[1].replace(/^Lcl /,'Lcl_'), data = entry.props.slice(4);
      const finite = value => typeof value === 'number' && Number.isFinite(value) && Math.abs(value) <= 1e9;
      const vector = ['Color','ColorRGB','Vector','Vector3D'].includes(type) || type.startsWith('Lcl_');
      const integer = ['int','enum','Integer','ULongLong','LongLong'].includes(type);
      let valid;
      if (vector) valid = data.length === 3 && data.every(finite);
      else if (['KTime','Time'].includes(type)) valid = data.length === 1 && Number.isSafeInteger(data[0]) && Math.abs(data[0]) <= 600 * 46186158000;
      else if (type === 'bool') valid = data.length === 1 && [true,false,0,1].includes(data[0]);
      else if (integer || ['double','Number','Float','float','Visibility','Visibility Inheritance'].includes(type)) valid = data.length === 1 && finite(data[0]) && (!integer || Number.isSafeInteger(data[0]));
      else if (['KString','String','string','Url','charptr'].includes(type)) valid = data.length === 1 && typeof data[0] === 'string';
      else valid = false;
      if (vectorNames.has(name)) valid = valid && vector && data.length === 3 && data.every(finite);
      if (numericNames.has(name)) valid = valid && data.length === 1 && finite(data[0]);
      if (name === 'ShadingModel') valid = valid && data.length === 1 && typeof data[0] === 'string';
      if (!valid) fail(`FBX Properties70 ${name} needs a supported, finite value with exact arity.`);
      names.add(name);
    }
  }
  for (const node of container.children) if (node.children.filter(child => child.name === 'Properties70').length > 1) fail('Duplicate FBX Properties70 containers are unsupported.');

  const incoming = new Map(), outgoing = new Map(), seen = new Set();
  const kind = id => { const n = objects.get(id); return n?.name === 'Deformer' ? n.props[2] : n?.name; };
  if (links.children.length > 2048) fail('FBX connection budget exceeded.');
  for (const edge of links.children) {
    const [type,from,to,role] = edge.props, source = objects.get(from), target = objects.get(to);
    if (edge.name !== 'C' || edge.children.length || !['OO','OP'].includes(type) || edge.props.length !== (type === 'OP' ? 4 : 3) || !source || (!target && to !== 0)) fail('Unsupported or dangling FBX connection.');
    const a = kind(from), b = kind(to), key = JSON.stringify(edge.props);
    if (seen.has(key)) fail('Duplicate FBX connections are unsupported.'); seen.add(key);
    const allowed = type === 'OO'
      ? a === 'Model' && (to === 0 || ['Model','Cluster'].includes(b)) || a === 'Geometry' && b === 'Model' || a === 'Skin' && b === 'Geometry' || a === 'Cluster' && b === 'Skin' || a === 'NodeAttribute' && b === 'Model' || a === 'Material' && b === 'Model' || a === 'Video' && b === 'Texture' || a === 'AnimationCurveNode' && b === 'AnimationLayer' || a === 'AnimationLayer' && b === 'AnimationStack'
      : a === 'Texture' && b === 'Material' && ['DiffuseColor','Maya|TEX_color_map','NormalMap','Bump','EmissiveColor','SpecularColor','TransparentColor','TransparencyFactor','ReflectionColor','AmbientColor'].includes(role) || a === 'AnimationCurve' && b === 'AnimationCurveNode' && ['d|X','d|Y','d|Z'].includes(role) || a === 'AnimationCurveNode' && b === 'Model' && ['Lcl Translation','Lcl Rotation','Lcl Scaling'].includes(role);
    if (!allowed) fail('Unsupported FBX connection role or structure.');
    const link = {from,to,type,role};
    const parents = outgoing.get(from) ?? []; parents.push(link); outgoing.set(from,parents);
    const children = incoming.get(to) ?? []; children.push(link); incoming.set(to,children);
  }
  const parents = (node, type) => (outgoing.get(node.props[0]) ?? []).filter(edge => type === undefined || kind(edge.to) === type);
  const children = (node, type) => (incoming.get(node.props[0]) ?? []).filter(edge => type === undefined || kind(edge.from) === type);
  const exactly = (edges,count,label) => { if (edges.length !== count) fail(`FBX ${label} has ambiguous or unsupported connection multiplicity.`); };
  const modelParents = new Map();
  for (const node of group('Model')) {
    const hierarchy = (outgoing.get(node.props[0]) ?? []).filter(edge => edge.type === 'OO' && (edge.to === 0 || kind(edge.to) === 'Model'));
    exactly(hierarchy,1,'model parent'); modelParents.set(node.props[0],hierarchy[0].to);
    if (parents(node,'Cluster').length > 1) fail('Shared FBX bones across clusters are unsupported.');
    if (node.props[2] === 'Mesh') exactly(children(node,'Geometry'),1,'mesh geometry');
    if (children(node,'Material').length > 8 || children(node,'NodeAttribute').length > 1) fail('FBX model attachment budget exceeded.');
  }
  for (const id of modelParents.keys()) {
    const chain = new Set(); let cursor = id;
    while (cursor) { if (chain.has(cursor) || chain.size >= 32) fail('FBX model hierarchy must be acyclic and at most 32 nodes deep.'); chain.add(cursor); cursor = modelParents.get(cursor); }
  }
  let vertexTotal = 0, cornerTotal = 0, faceTotal = 0, expanded = 0;
  const meshes = new Map();
  for (const node of group('Geometry')) {
    exactly(parents(node,'Model'),1,'geometry model');
    const model = objects.get(parents(node,'Model')[0].to);
    if (model.props[2] !== 'Mesh' || children(node,'Skin').length > 1) fail('FBX mesh/skin relationships are unsupported.');
    const positions = values(node,'Vertices',['f','d']), indices = values(node,'PolygonVertexIndex',['i']);
    const vertices = positions.count / 3;
    if (!Number.isInteger(vertices) || !vertices || !indices.count || (vertexTotal += vertices) > 100000 || (cornerTotal += indices.count) > 400000) fail('FBX input vertex/corner budget exceeded.');
    let face = 0, faces = 0;
    for (let i = 0; i < indices.count; i++) {
      const encoded = indices.get(i), index = encoded < 0 ? -encoded - 1 : encoded;
      if (index < 0 || index >= vertices) fail('FBX polygon index is outside its vertex array.');
      if (++face > 4) fail('Only FBX triangles and quads are supported; n-gons are refused before triangulation.');
      if (encoded < 0) {
        if (face < 3) fail('FBX polygons need three or four corners.');
        expanded += (face - 2) * 3; faces++; face = 0;
        if (expanded > 300000 || ++faceTotal > 100000) fail('FBX expanded geometry budget exceeded.');
      }
    }
    if (face) fail('FBX polygon index array has an unterminated face.');
    meshes.set(node.props[0],{vertices,faces});
    const attributes = node.children.filter(child => child.name.startsWith('LayerElement'));
    const slots = new Set();
    for (const attribute of attributes) {
      const name = attribute.name, slot = attribute.props[0], uv = name === 'LayerElementUV';
      if (!['LayerElementUV','LayerElementNormal','LayerElementColor','LayerElementMaterial'].includes(name) || attribute.props.length !== 1 || !Number.isInteger(slot) || slot < 0 || slot >= (uv ? 2 : 1) || slots.has(`${name}:${slot}`)) fail('Unsupported or duplicate FBX geometry attribute layers.');
      slots.add(`${name}:${slot}`);
      const mapping = field(attribute,'MappingInformationType'), reference = field(attribute,'ReferenceInformationType');
      if (name === 'LayerElementMaterial') {
        if (reference !== 'IndexToDirect' || !['AllSame','ByPolygon','NoMappingInformation'].includes(mapping)) fail('Unsupported FBX material mapping.');
        if (mapping === 'NoMappingInformation') continue;
        const data = values(attribute,'Materials',['i']), materials = children(model,'Material').length;
        if (data.count !== (mapping === 'AllSame' ? 1 : faces)) fail('FBX material indices do not match the polygon mapping.');
        for (let i = 0; i < data.count; i++) if (data.get(i) < 0 || data.get(i) >= materials) fail('FBX material index is out of bounds.');
        continue;
      }
      const [dataName,indexNames,width] = uv ? ['UV',['UVIndex'],2] : name === 'LayerElementNormal' ? ['Normals',['NormalIndex','NormalsIndex'],3] : ['Colors',['ColorIndex'],4];
      const data = values(attribute,dataName,['f','d']);
      const count = mapping === 'ByPolygonVertex' ? indices.count : mapping === 'ByPolygon' ? faces : mapping === 'ByVertice' ? vertices : 0;
      if (!count || data.count % width || !['Direct','IndexToDirect'].includes(reference)) fail('Unsupported FBX attribute mapping.');
      if (reference === 'Direct') { if (data.count !== count * width) fail('FBX direct attribute length does not match its mapping.'); }
      else {
        const names = indexNames.filter(name => attribute.children.some(child => child.name === name));
        if (names.length !== 1) fail('Ambiguous FBX attribute index arrays.');
        const lookup = values(attribute,names[0],['i']);
        if (lookup.count !== count) fail('FBX attribute index length does not match its mapping.');
        for (let i = 0; i < count; i++) if (lookup.get(i) < 0 || lookup.get(i) >= data.count / width) fail('FBX attribute index is out of bounds.');
      }
    }
    if (slots.has('LayerElementUV:1') && !slots.has('LayerElementUV:0')) fail('FBX UV layers must be contiguous.');
  }
  let clusters = 0, influences = 0;
  for (const skin of group('Deformer').filter(node => node.props[2] === 'Skin')) {
    exactly(parents(skin,'Geometry'),1,'skin geometry');
    const mesh = meshes.get(parents(skin,'Geometry')[0].to), bones = children(skin,'Cluster'), perVertex = new Uint8Array(mesh.vertices);
    if (!bones.length || (clusters += bones.length) > 128) fail('FBX skin bone budget exceeded.');
    for (const edge of bones) {
      const bone = objects.get(edge.from);
      exactly(parents(bone,'Skin'),1,'cluster skin'); exactly(children(bone,'Model'),1,'cluster bone');
      const boneModel = objects.get(children(bone,'Model')[0].from);
      if (!['LimbNode','Root'].includes(boneModel.props[2])) fail('FBX clusters require ordinary bone models.');
      const indices = values(bone,'Indexes',['i']), weights = values(bone,'Weights',['f','d']);
      if (indices.count !== weights.count || (influences += indices.count) > 400000) fail('FBX skin influence budget/matching lengths exceeded.');
      const unique = new Set();
      for (let i = 0; i < indices.count; i++) {
        const index = indices.get(i), weight = weights.get(i);
        if (index < 0 || index >= mesh.vertices || unique.has(index) || weight < 0 || weight > 1) fail('FBX skin index/weight is out of bounds or duplicated.');
        unique.add(index);
        if (++perVertex[index] > 4) fail('FBX vertices support at most four skin influences.');
      }
      for (const name of ['Transform','TransformLink','TransformAssociateModel']) { const matrix = values(bone,name,['f','d'],name === 'TransformLink'); if (matrix && matrix.count !== 16) fail('FBX skin matrices need exactly sixteen values.'); }
    }
  }
  if (clusters !== group('Deformer').filter(node => node.props[2] === 'Cluster').length) fail('Unattached FBX clusters are unsupported.');
  for (const pose of group('Pose')) {
    const entries = pose.children.filter(child => child.name === 'PoseNode'), ids = new Set();
    if (entries.length > 256) fail('FBX pose node budget exceeded.');
    for (const entry of entries) {
      const id = field(entry,'Node'), matrix = values(entry,'Matrix',['f','d']);
      if (kind(id) !== 'Model' || ids.has(id) || matrix.count !== 16) fail('FBX bind pose nodes/matrices must be unambiguous.'); ids.add(id);
    }
  }
  let keys = 0;
  for (const stack of group('AnimationStack')) exactly(children(stack,'AnimationLayer'),1,'animation stack layer');
  for (const layer of group('AnimationLayer')) exactly(parents(layer,'AnimationStack'),1,'animation layer stack');
  const animated = new Set();
  for (const node of group('AnimationCurveNode')) {
    if (!['T','R','S'].includes(node.props[1])) fail('Only ordinary FBX translation/rotation/scale curves are supported.');
    exactly(parents(node,'AnimationLayer'),1,'curve node layer'); exactly(parents(node,'Model'),1,'curve node model');
    const model = parents(node,'Model')[0], attr = {T:'Lcl Translation',R:'Lcl Rotation',S:'Lcl Scaling'}[node.props[1]];
    if (model.role !== attr) fail('FBX curve attribute and model relationship disagree.');
    const identity = `${parents(node,'AnimationLayer')[0].to}:${model.to}:${attr}`;
    if (animated.has(identity)) fail('Duplicate FBX model animation tracks are unsupported.'); animated.add(identity);
    const axes = new Set(), curves = children(node,'AnimationCurve');
    if (!curves.length || curves.length > 3) fail('FBX curve nodes need one to three unique axes.');
    for (const edge of curves) {
      if (axes.has(edge.role)) fail('Duplicate FBX animation axes are unsupported.'); axes.add(edge.role);
      const curve = objects.get(edge.from); exactly(parents(curve,'AnimationCurveNode'),1,'animation curve parent');
      const times = values(curve,'KeyTime',['l']), data = values(curve,'KeyValueFloat',['f']);
      if (!times.count || times.count > 1024 || times.count !== data.count || (keys += times.count) > 16384) fail('FBX animation key budget/matching lengths exceeded.');
      for (let i = 0; i < times.count; i++) {
        if (times.get(i) < 0 || times.get(i) > 600 * 46186158000 || i > 0 && times.get(i) <= times.get(i - 1)) fail('FBX animation times must increase within a ten-minute range.');
        // interpolateRotations subdivides each Euler delta / 180 before any
        // downstream budget. At most one subdivision, even after axis syncing.
        if (node.props[1] === 'R' && (Math.abs(data.get(i)) > 36000 || i > 0 && Math.abs(data.get(i) - data.get(i - 1)) > 180)) fail('FBX rotation steps exceed the supported pre-interpolation budget.');
      }
    }
  }
  if (group('AnimationCurve').some(node => parents(node,'AnimationCurveNode').length !== 1)) fail('Unattached FBX animation curves are unsupported.');
}

/** Independent binary-format budget pass. Three.js only receives bytes that passed this pass. */
export function inspectFbx(bytes) {
  if (!(bytes instanceof Uint8Array) || bytes.length < 40 || bytes.length > FBX_LIMIT) fail('Binary FBX files must fit 4 MiB.');
  const magic = 'Kaydara FBX Binary  \0\x1a\0';
  if (![...magic].every((value, i) => bytes[i] === value.charCodeAt(0))) fail('Only binary FBX 7.4/7.5 is supported; text FBX is refused.');
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength), version = view.getUint32(23, true);
  if (![7400,7500].includes(version)) fail('Only binary FBX 7.4/7.5 is supported.');
  const wide = version === 7500, header = wide ? 25 : 13, nodes = [], images = [], references = new Set();
  let records = 0, properties = 0, retained = 0, inflated = 0, elements = 0, connections = 0, imageBytes = 0, pixels = 0;
  const integer = (at, size, signed = false) => {
    if (at < 0 || at + size > bytes.length) fail('Truncated FBX integer.');
    const value = size === 8 ? Number(signed ? view.getBigInt64(at, true) : view.getBigUint64(at, true)) : view.getUint32(at, true);
    if (!Number.isSafeInteger(value)) fail('FBX 64-bit values must be safe integers.');
    return value;
  };
  function property(at, end, name) {
    if (at >= end) fail('Truncated FBX property.');
    const type = String.fromCharCode(bytes[at++]), widths = {Y:2,C:1,I:4,F:4,D:8,L:8};
    if (widths[type]) {
      const width = widths[type]; if (at + width > end) fail('Truncated FBX scalar.');
      const value = type === 'L' ? integer(at, 8, true) : type === 'I' ? view.getInt32(at,true) : type === 'Y' ? view.getInt16(at,true) : type === 'F' ? view.getFloat32(at,true) : type === 'D' ? view.getFloat64(at,true) : (bytes[at] & 1) === 1;
      if (typeof value === 'number' && !Number.isFinite(value)) fail('FBX scalars must be finite.');
      if ((type === 'F' || type === 'D') && Math.abs(value) > 1e9) fail('FBX numeric values exceed the finite supported range.');
      retained += width; return { at: at + width, value };
    }
    if (type === 'S' || type === 'R') {
      if (at + 4 > end) fail('Truncated FBX string/raw length.');
      const size = integer(at,4); at += 4;
      if (at + size > end || size > (name === 'Content' && type === 'R' ? FBX_LIMIT : 1024 * 1024)) fail('FBX property exceeds its bounded length.');
      retained += size;
      const value = type === 'S' ? utf8.decode(bytes.subarray(at,at + size)).split('\0',1)[0] : bytes.subarray(at,at + size);
      if (type === 'S' && inheritedNames.has(value)) fail('Unsupported FBX property name.');
      return { at: at + size, value };
    }
    const width = {f:4,d:8,l:8,i:4,b:1,c:1}[type];
    if (!width || at + 12 > end) fail('Unsupported or truncated FBX array.');
    const count = integer(at,4), encoding = integer(at + 4,4), size = integer(at + 8,4), expected = count * width; at += 12;
    if (expected > 8 * 1024 * 1024 || inflated + expected > 32 * 1024 * 1024 || at + size > end || ![0,1].includes(encoding)) fail('FBX arrays exceed the bounded expansion budget.');
    // BinaryReader expands even byte/bool arrays into ordinary JS number arrays.
    if ((elements += count) > 2000000) fail('FBX arrays exceed the aggregate two-million-element parser budget.');
    const data = encoding === 0 ? bytes.subarray(at,at + size) : new Uint8Array(expected);
    if (encoding === 0) {
      if (size !== expected) fail('FBX array length does not match its elements.');
      inflated += size;
    } else {
      let actual = 0;
      const decoder = new Unzlib(chunk => {
        actual += chunk.length; inflated += chunk.length;
        if (actual > expected || actual > 8 * 1024 * 1024 || inflated > 32 * 1024 * 1024) fail('FBX compressed array exceeds its declared or cumulative expansion budget.');
        data.set(chunk,actual - chunk.length);
      });
      for (let offset = 0; offset < size; offset += 256) decoder.push(bytes.subarray(at + offset, at + Math.min(size,offset + 256)), offset + 256 >= size);
      if (actual !== expected || !size) fail('FBX compressed array length does not match its elements.');
    }
    const values = new DataView(data.buffer,data.byteOffset,data.byteLength);
    const get = i => type === 'l' ? Number(values.getBigInt64(i * width,true)) : type === 'i' ? values.getInt32(i * width,true) : type === 'd' ? values.getFloat64(i * width,true) : type === 'f' ? values.getFloat32(i * width,true) : data[i];
    for (let i = 0; i < count; i++) {
      const value = get(i);
      if (!Number.isFinite(value) || (type === 'l' && !Number.isSafeInteger(value)) || (['f','d'].includes(type) && Math.abs(value) > 1e9)) fail('FBX array values exceed the finite supported range.');
    }
    return { at: at + size, value: { type, count, get } };
  }
  function record(at, boundary, depth, parent) {
    if (depth > 64 || ++records > 20000 || at + header > boundary) fail('FBX record depth/count/bounds exceeded.');
    const end = integer(at,wide?8:4), count = integer(at + (wide?8:4),wide?8:4), length = integer(at + (wide?16:8),wide?8:4), nameLength = bytes[at + header - 1];
    if (!end && !count && !length && !nameLength) return null;
    if (end <= at + header || end > boundary || properties + count > 100000) fail('Invalid FBX record offset/property count.');
    properties += count;
    let cursor = at + header;
    if (cursor + nameLength + length > end) fail('FBX properties escape their record.');
    const name = utf8.decode(bytes.subarray(cursor,cursor + nameLength)).split('\0',1)[0]; cursor += nameLength;
    if (inheritedNames.has(name)) fail('Unsupported FBX record name.');
    const propertyEnd = cursor + length, props = [];
    for (let i = 0; i < count; i++) { const parsed = property(cursor,propertyEnd,name); cursor = parsed.at; props.push(parsed.value); }
    if (cursor !== propertyEnd || retained > 8 * 1024 * 1024) fail('FBX property length/retained-data budget mismatch.');
    const node = { name, props, parent, single: count === 1 && propertyEnd === end, children: [] }; nodes.push(node);
    if (parent) parent.children.push(node);
    if (name === 'C' && ++connections > 16000) fail('FBX connection limit exceeded.');
    while (cursor < end) {
      const child = record(cursor,end,depth + 1,node);
      if (child === null) { if (cursor + header !== end) fail('Unexpected FBX record terminator.'); break; }
      cursor = child;
    }
    return end;
  }
  let at = 27;
  while (at + header <= bytes.length) {
    const end = record(at,bytes.length,0,null);
    if (end === null) {
      // Match BinaryParser.endOfContent: no executable nodes may hide after our sentinel.
      const offset = at + header;
      if (!(bytes.length % 16 === 0 ? ((offset + 176) & ~15) >= bytes.length : offset + 176 >= bytes.length)) fail('Unsupported FBX data after the root terminator.');
      break;
    }
    at = end;
  }
  preflight(nodes);
  const videos = new Map(), textures = new Set(), connected = new Map(), filenames = new Set();
  for (const node of nodes.filter(node => node.parent?.name === 'Objects')) {
    if (node.name === 'Video') {
      if (videos.size >= 8) fail('FBX textures exceed eight Video records.');
      const id = node.props[0], content = field(node,'Content',false);
      const relative = field(node,'RelativeFilename',false), absolute = field(node,'Filename',false);
      const filename = relative || absolute;
      const basename = value => typeof value === 'string' ? value.split(/[\\/]/).at(-1) : undefined;
      const embedded = content instanceof Uint8Array && content.length > 0;
      const normalizedAbsolute = typeof absolute === 'string' ? absolute.replaceAll('\\','/') : '';
      const safeName = typeof filename === 'string' && filename.length <= 512 && filename.split('/').every(part => /^[A-Za-z0-9_][A-Za-z0-9_. -]{0,199}$/.test(part) && !part.includes('..')) && /\.(?:png|jpe?g)$/i.test(filename);
      if (!safeName || (!embedded && basename(filename) !== filename) || (relative && absolute && normalizedAbsolute !== relative && !normalizedAbsolute.endsWith(`/${relative}`))) fail('External FBX textures must be exact, unambiguous sibling PNG/JPEG filenames, without URLs or folders.');
      const key = basename(filename).toLowerCase();
      if (filenames.has(key)) fail('Duplicate or ambiguous FBX Video filenames are unsupported.');
      filenames.add(key);
      if (content !== undefined && !(content instanceof Uint8Array)) fail('Embedded FBX textures must be checked raw PNG/JPEG bytes.');
      if (content?.length) {
        const info = fbxImage(content);
        if ((info.mime === 'image/png') !== /\.png$/i.test(filename)) fail('FBX Video filename and embedded image type disagree.');
        images.push({ bytes:content, ...info }); imageBytes += content.length; pixels += info.pixels; videos.set(id,{embedded:true});
      } else { references.add(filename); videos.set(id,{filename}); }
    }
    if (node.name === 'Texture') { textures.add(node.props[0]); if (textures.size > 8) fail('FBX textures exceed eight distinct Texture records.'); }
  }
  for (const node of nodes) if (node.name === 'C' && node.parent?.name === 'Connections') {
    const children = connected.get(node.props[2]) ?? []; children.push(node.props[1]); connected.set(node.props[2],children);
  }
  for (const texture of textures) {
    const children = connected.get(texture) ?? [];
    if (children.length !== 1 || !videos.has(children[0])) fail('Every FBX texture needs exactly one checked Video child; placeholders and extra children are refused.');
  }
  if (images.length + references.size > 8 || imageBytes > FBX_LIMIT || pixels > 8000000) fail('FBX textures exceed the image count/byte/pixel budget.');
  return { version, references:[...references].sort(), images, imageBytes, pixels, records, properties, inflated };
}
