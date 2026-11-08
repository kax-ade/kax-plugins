import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as motions from './model-motion-library.mjs';

function synthetic() {
  const index = structuredClone(motions.motionLibrary().index);
  index.bones.forEach(bone => { bone.turn = [0, 0, 0, 1]; });
  const action = { id: 'synthetic', frames: 3, offset: 0 };
  const tracks = Buffer.alloc(3 * (52 * 8 + 12));
  for (let frame = 0; frame < 3; frame++) {
    for (let bone = 0; bone < 52; bone++) {
      // A rigid body quarter-turn at1, much more finger motion at2.
      const angle = frame === 1 && bone < 22 ? Math.PI / 2 : frame === 2 && bone >= 22 ? Math.PI : 0;
      const q = [0, 0, Math.sin(angle / 2), Math.cos(angle / 2)];
      q.forEach((v, c) => tracks.writeInt16LE(Math.round(v * 32767), (frame * 52 + bone) * 8 + c * 2));
    }
    index.bones[0].at.forEach((v, c) => tracks.writeFloatLE(v, 3 * 52 * 8 + frame * 12 + c * 4));
  }
  return { library: { index, tracks }, action };
}

test('representative frame excludes fingers, includes endpoints and treats quaternion signs alike', () => {
  const { library, action } = synthetic();
  const pose = motions.motionPose(library, action);
  assert.equal(pose.frame, 1);
  const opposite = { ...library, tracks: Buffer.from(library.tracks) };
  for (let offset = 0; offset < 3 * 52 * 8; offset += 2) opposite.tracks.writeInt16LE(-opposite.tracks.readInt16LE(offset), offset);
  assert.deepEqual(motions.motionPose(opposite, action), pose);
  // Moving the rigid quarter-turn to the last sample must still select it.
  const end = { ...library, tracks: Buffer.from(library.tracks) };
  library.tracks.copy(end.tracks, 2 * 52 * 8, 52 * 8, 2 * 52 * 8);
  library.tracks.copy(end.tracks, 52 * 8, 0, 52 * 8);
  assert.equal(motions.motionPose(end, action).frame, 2);
});

test('body FK agrees with a rigid quarter-turn geometric oracle, including the head', () => {
  const { library, action } = synthetic(), pose = motions.motionPose(library, action);
  const hips = library.index.bones[0].at;
  const body = library.index.bones.slice(0, 22).map(bone => bone.at);
  body.push(library.index.bones[5].at.map((v, c) => v + (c === 1 ? .18 : 0)));
  // Every parent rotates equally, so FK must collapse to this rigid transform.
  const yaw = Math.PI / 6, tip = Math.PI / 18;
  const seen = body.map(([x, y, z]) => {
    const rx = hips[0] - (y - hips[1]), ry = hips[1] + (x - hips[0]);
    const depth = -rx * Math.sin(yaw) + z * Math.cos(yaw);
    return [rx * Math.cos(yaw) + z * Math.sin(yaw), ry * Math.cos(tip) - depth * Math.sin(tip), ry * Math.sin(tip) + depth * Math.cos(tip)];
  });
  const low = [0, 1, 2].map(c => Math.min(...seen.map(p => p[c])));
  const high = [0, 1, 2].map(c => Math.max(...seen.map(p => p[c])));
  const span = Math.max(1, ...high.map((v, c) => v - low[c])) * 1.28;
  const expected = seen.flatMap(p => p.map((v, c) => Math.round((c === 0 ? .5 + (v - (low[c] + high[c]) / 2) / span : c === 1 ? .5 - (v - (low[c] + high[c]) / 2) / span : (v - (low[c] + high[c]) / 2) / span) * 1000) / 1000));
  assert.deepEqual(pose.points, expected);
});

test('every paged motion has bounded numeric pose data and backflip differs from idle', () => {
  const actions = [];
  for (let offset = 0; offset !== null;) { const page = motions.listLibrary('', offset); actions.push(...page.actions); offset = page.next; }
  assert.equal(actions.length, 252);
  for (const action of actions) {
    assert.equal(action.pose.version, 1);
    assert.equal(action.pose.points.length, 69);
    assert.ok(Number.isSafeInteger(action.pose.frame) && action.pose.frame >= 0 && action.pose.frame < 4000);
    action.pose.points.forEach((v, i) => assert.ok(Number.isFinite(v) && (i % 3 === 2 ? v >= -1 && v <= 1 : v >= 0 && v <= 1), `${action.id}:${i}`));
  }
  assert.notDeepEqual(actions.find(a => a.id === 'ual1-back-flip').pose.points, actions.find(a => /idle/i.test(a.id)).pose.points);
  assert.ok(Buffer.byteLength(JSON.stringify(motions.listLibrary())) < 64000);
});
