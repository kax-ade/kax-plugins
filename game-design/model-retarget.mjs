import { encodeModel, floats, parseModel } from './model-glb.mjs';

const LIMIT = 4 * 1024 * 1024;
const IDENTITY = [0, 0, 0, 1];
const fail = message => { throw new Error(message); };
export const inverseTurn = q => [-q[0], -q[1], -q[2], q[3]];
export function unitTurn(q) {
  const size = Math.hypot(...q);
  if (!Number.isFinite(size) || size < 1e-8) fail('Invalid retarget rotation.');
  return q.map(value => value / size);
}
export function multiplyTurns(a, b) {
  return [a[3]*b[0]+a[0]*b[3]+a[1]*b[2]-a[2]*b[1],
    a[3]*b[1]-a[0]*b[2]+a[1]*b[3]+a[2]*b[0],
    a[3]*b[2]+a[0]*b[1]-a[1]*b[0]+a[2]*b[3],
    a[3]*b[3]-a[0]*b[0]-a[1]*b[1]-a[2]*b[2]];
}
export function turnVector(q, v) {
  return multiplyTurns(multiplyTurns(q, [...v, 0]), inverseTurn(q)).slice(0, 3);
}
const subtract = (a, b) => a.map((value, i) => value - b[i]);
function blendTurns(a, b, alpha) {
  let dot = a.reduce((sum, value, i) => sum + value*b[i], 0);
  if (dot < 0) { b = b.map(value => -value); dot = -dot; }
  if (dot > .9995) return unitTurn(a.map((value, i) => value+(b[i]-value)*alpha));
  const angle = Math.acos(Math.min(1, dot)), divisor = Math.sin(angle);
  return unitTurn(a.map((value, i) => (value*Math.sin((1-alpha)*angle)+b[i]*Math.sin(alpha*angle))/divisor));
}

/** Uniform positive scales keep quaternion/world positions free of shear. */
export function rigWorld(model, locals = model.document.nodes) {
  const result = [];
  function visit(index) {
    if (result[index]) return result[index];
    const local = locals[index], scale = local.scale ?? [1, 1, 1];
    if (scale.some(value => !Number.isFinite(value) || value <= 0) ||
      Math.abs(scale[0]-scale[1]) > 1e-5 || Math.abs(scale[0]-scale[2]) > 1e-5) {
      fail('Rest-pose retargeting requires uniform positive node scales.');
    }
    const parentIndex = model.parents.get(index), parent = parentIndex === undefined ?
      { turn: IDENTITY, at: [0, 0, 0], scale: 1 } : visit(parentIndex);
    const offset = turnVector(parent.turn, (local.translation ?? [0, 0, 0]).map(value => value*parent.scale));
    const world = { turn: unitTurn(multiplyTurns(parent.turn, local.rotation ?? IDENTITY)),
      at: parent.at.map((value, i) => value+offset[i]), scale: parent.scale*scale[0] };
    if (world.at.some(value => !Number.isFinite(value)) || !Number.isFinite(world.scale) || world.scale < 1e-8) fail('Rig world transforms exceed finite bounds.');
    result[index] = world;
    return world;
  }
  for (let index = 0; index < locals.length; index++) visit(index);
  return result;
}

export function jointMap(source, target, mapping) {
  if (!mapping || typeof mapping !== 'object' || Array.isArray(mapping) || Object.keys(mapping).length > 128) fail('Review an explicit source-to-target joint map.');
  const result = new Map(), destinations = new Set();
  for (const [key, to] of Object.entries(mapping)) {
    const from = Number(key);
    if (!/^(0|[1-9]\d*)$/.test(key) || !source.joints.has(from) || !target.joints.has(to) || destinations.has(to)) fail('Joint mapping must be unique and belong to both rigs.');
    result.set(from, to); destinations.add(to);
  }
  if (!result.size) fail('Choose at least one mapped joint.');
  const nearest = (parents, node, allowed) => {
    for (let at = parents.get(node); at !== undefined; at = parents.get(at)) if (allowed.has(at)) return at;
    return undefined;
  };
  const roots = [];
  for (const [from, to] of result) {
    const a = nearest(source.parents, from, result), b = nearest(target.parents, to, destinations);
    if (a === undefined ? b !== undefined : result.get(a) !== b) fail('Mapped joint chains must have the same ancestor order; unmapped helper bones may remain between them.');
    if (a === undefined) roots.push(from);
  }
  if (roots.length !== 1) fail('Map one connected body hierarchy, including its root.');
  return { mapping: result, sourceRoot: roots[0], targetRoot: result.get(roots[0]) };
}

function animationTracks(model, index) {
  const animation = model.document.animations?.[index];
  if (!animation || animation.extensions || !Array.isArray(animation.channels) || !animation.channels.length || animation.channels.length > 512 || !Array.isArray(animation.samplers) || animation.samplers.length > 512) fail('Choose a bounded plain animation.');
  const tracks = [], seen = new Set();
  for (const channel of animation.channels) {
    const node = channel.target?.node, path = channel.target?.path, sampler = animation.samplers[channel.sampler];
    if (!Number.isSafeInteger(node) || !model.document.nodes[node] || !['translation','rotation','scale'].includes(path) || !sampler || !['LINEAR','STEP',undefined].includes(sampler.interpolation) || channel.extensions || channel.target?.extensions || sampler.extensions) fail('Only finite linear/step TRS animation tracks can be retargeted.');
    const key = `${node}:${path}`;
    if (seen.has(key)) fail('Duplicate animation channels for a joint transform.');
    seen.add(key);
    const input = floats(model, sampler.input, 'SCALAR'), output = floats(model, sampler.output, path === 'rotation' ? 'VEC4' : 'VEC3');
    if (output.accessor.count !== input.accessor.count || input.values.some((time, i) => time < 0 || i > 0 && time <= input.values[i-1])) fail('Action times must increase and match output values.');
    if (path === 'rotation') for (let i = 0; i < output.values.length; i += 4) if (Math.abs(Math.hypot(...output.values.slice(i, i+4))-1) > 1e-3) fail('Action rotations must be unit quaternions.');
    tracks.push({ node, path, times: input.values, values: output.values, step: sampler.interpolation === 'STEP', width: path === 'rotation' ? 4 : 3 });
  }
  return { tracks, name: animation.name ?? `Clip ${index+1}` };
}
function sampleTrack(track, time) {
  const { times, values, width } = track;
  let low = 0, high = times.length-1;
  while (low < high) { const middle = Math.ceil((low+high)/2); if (times[middle] <= time) low = middle; else high = middle-1; }
  const a = values.slice(low*width, (low+1)*width);
  if (track.step || low === times.length-1 || time <= times[0]) return a;
  const b = values.slice((low+1)*width, (low+2)*width), alpha = (time-times[low])/(times[low+1]-times[low]);
  return width === 4 ? blendTurns(a, b, alpha) : a.map((value, i) => value+(b[i]-value)*alpha);
}

/** A writer shared by imported clips and the bundled CC0 world-pose library. */
export function retargetWorldClips(target, source, clips, mapping, rootMotionScale = 1, boneAlignments = new Map()) {
  if (!Number.isFinite(rootMotionScale) || rootMotionScale < .001 || rootMotionScale > 1000) fail('Root motion scale must be between 0.001 and 1000.');
  const checked = jointMap(source, target, mapping), map = checked.mapping;
  if (!Array.isArray(clips) || !clips.length || clips.length > 24) fail('Choose one to 24 actions.');
  const targetRest = rigWorld(target), sourceRest = rigWorld(source), sourceParent = source.parents.get(checked.sourceRoot), targetParent = target.parents.get(checked.targetRoot);
  const basis = multiplyTurns(targetParent === undefined ? IDENTITY : targetRest[targetParent].turn,
    inverseTurn(sourceParent === undefined ? IDENTITY : sourceRest[sourceParent].turn));
  const doc = structuredClone(target.document);
  doc.animations ??= []; doc.accessors ??= []; doc.bufferViews ??= [];
  let bin = Buffer.from(target.bin.subarray(0, target.document.buffers[0].byteLength)), samples = 0;
  function append(values, type) {
    const width = type === 'SCALAR' ? 1 : type === 'VEC3' ? 3 : 4, padding = (4-bin.length%4)%4;
    if (bin.length+padding+values.length*4 > LIMIT || doc.accessors.length >= 4096 || doc.bufferViews.length >= 4096 || values.some(value => !Number.isFinite(value) || Math.abs(value) > 3.4e38)) fail('The resulting retargeted model exceeds bounded output limits.');
    const bytes = Buffer.alloc(values.length*4);
    values.forEach((value, index) => bytes.writeFloatLE(value, index*4));
    const view = doc.bufferViews.length;
    doc.bufferViews.push({ buffer: 0, byteOffset: bin.length+padding, byteLength: bytes.length });
    bin = Buffer.concat([bin, Buffer.alloc(padding), bytes]);
    const accessor = doc.accessors.length, record = { bufferView: view, componentType: 5126, count: values.length/width, type };
    if (type === 'SCALAR') { record.min = [values[0]]; record.max = [values.at(-1)]; }
    doc.accessors.push(record);
    return accessor;
  }
  for (const clip of clips) {
    if (typeof clip.name !== 'string' || !clip.name.length || clip.name.length > 160 || doc.animations.some(existing => existing.name === clip.name)) fail('Action names must be unique; existing actions are never overwritten.');
    if (!Array.isArray(clip.times) || clip.times.length < 2 || clip.times.length > 4000 || clip.times.some((time, i) => !Number.isFinite(time) || time < 0 || i > 0 && time <= clip.times[i-1])) fail('Retarget sample times must increase within bounded limits.');
    samples += clip.times.length*map.size;
    if (samples > 200000) fail('The selected retargeted actions exceed 200,000 bone samples.');
    const rotations = new Map([...map.values()].map(to => [to, []])), positions = [];
    for (let frame = 0; frame < clip.times.length; frame++) {
      const pose = clip.world(frame), desired = new Map();
      for (const [from, to] of map) {
        const turn = pose[from]?.turn;
        if (!Array.isArray(turn) || turn.length !== 4 || turn.some(value => !Number.isFinite(value))) fail('Invalid sampled world pose.');
        const delta = multiplyTurns(turn, inverseTurn(sourceRest[from].turn));
        const alignment = boneAlignments.get(from) ?? basis;
        desired.set(to, unitTurn(multiplyTurns(multiplyTurns(multiplyTurns(alignment, delta), inverseTurn(alignment)), targetRest[to].turn)));
      }
      const worldTurns = [];
      function worldTurn(index) {
        if (worldTurns[index]) return worldTurns[index];
        const parent = target.parents.get(index), parentTurn = parent === undefined ? IDENTITY : worldTurn(parent);
        const wanted = desired.get(index);
        const local = wanted ? unitTurn(multiplyTurns(inverseTurn(parentTurn), wanted)) : doc.nodes[index].rotation ?? IDENTITY;
        if (rotations.has(index)) rotations.get(index).push(...local);
        return worldTurns[index] = unitTurn(multiplyTurns(parentTurn, local));
      }
      for (const to of map.values()) worldTurn(to);
      const displacement = subtract(pose[checked.sourceRoot].at, sourceRest[checked.sourceRoot].at);
      const moved = turnVector(basis, displacement).map(value => value*rootMotionScale);
      const parentTurn = targetParent === undefined ? IDENTITY : worldTurn(targetParent);
      const localMove = turnVector(inverseTurn(parentTurn), moved).map(value => value/(targetParent === undefined ? 1 : targetRest[targetParent].scale));
      positions.push(...(doc.nodes[checked.targetRoot].translation ?? [0, 0, 0]).map((value, i) => value+localMove[i]));
    }
    const input = append(clip.times, 'SCALAR'), animation = { name: clip.name, channels: [], samplers: [], extras: { cadreRetarget: { version: 1, fps: 30, rootMotionScale } } };
    function track(node, path, values, type) {
      animation.channels.push({ sampler: animation.samplers.length, target: { node, path } });
      animation.samplers.push({ input, output: append(values, type), interpolation: 'LINEAR' });
    }
    for (const [to, values] of rotations) track(to, 'rotation', values, 'VEC4');
    track(checked.targetRoot, 'translation', positions, 'VEC3');
    doc.animations.push(animation);
    if (doc.animations.length > 64) fail('The result exceeds 64 clips.');
  }
  const result = encodeModel(doc, bin);
  parseModel(result);
  return result;
}

/** Sample world motion at30Hz, preserving key times and STEP discontinuities. */
export function retargetActions(targetBytes, sourceBytes, indices, mapping, rootMotionScale = 1) {
  const target = parseModel(targetBytes), source = parseModel(sourceBytes);
  const checked = jointMap(source, target, mapping);
  if (!Array.isArray(indices) || !indices.length || indices.length > 24 || new Set(indices).size !== indices.length || indices.some(index => !Number.isSafeInteger(index))) fail('Choose one to 24 existing action clips.');
  const clips = indices.map(index => {
    const { tracks, name } = animationTracks(source, index), times = new Set([0]);
    let end = 0;
    for (const track of tracks) {
      if (!checked.mapping.has(track.node)) fail('Every animated joint needs an explicit mapping for retargeting.');
      if (track.path !== 'rotation' && track.node !== checked.sourceRoot) {
        const rest = source.document.nodes[track.node][track.path] ?? (track.path === 'scale' ? [1,1,1] : [0,0,0]);
        if (track.values.some((value, i) => Math.abs(value-rest[i%3]) > 1e-5)) fail('Only the mapped root may translate; animated bone scale and changing limb lengths are unsupported.');
      }
      if (track.path === 'scale') {
        const rest = source.document.nodes[track.node].scale ?? [1,1,1];
        if (track.values.some((value, i) => Math.abs(value-rest[i%3]) > 1e-5)) fail('Animated scale is unsupported by rest-pose retargeting.');
      }
      for (const time of track.times) { times.add(time); end = Math.max(end, time); if (track.step && time > 0) times.add(Math.max(0, time-1e-5)); }
    }
    if (!(end > 0) || end > 120) fail('Choose an action longer than zero and no longer than120seconds.');
    for (let frame = 1; frame/30 < end; frame++) times.add(frame/30);
    times.add(end);
    const samples = [...new Set([...times].map(Math.fround))].sort((a,b) => a-b);
    return { name, times: samples, world(frame) {
      const nodes = structuredClone(source.document.nodes);
      for (const track of tracks) nodes[track.node][track.path] = sampleTrack(track, samples[frame]);
      return rigWorld(source, nodes);
    } };
  });
  return retargetWorldClips(target, source, clips, mapping, rootMotionScale);
}
