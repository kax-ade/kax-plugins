import { createHash } from 'node:crypto';
import { dirname } from 'node:path';
import { readdirSync } from 'node:fs';
import { ModelActionsStore } from './model-actions.mjs';
import { parseModel, inspectModel } from './model-glb.mjs';
import { libraryMapping, motionLibrary } from './model-motion-library.mjs';
import { FBX_LIMIT, FBX_CONVERTER, inspectFbx, fbxImage } from './model-fbx-budget.mjs';

const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const fail = message => { throw new Error(message); };
const json = value => Buffer.from(JSON.stringify(value,null,2)+'\n');
function sourcePath(path) {
  if (typeof path !== 'string' || path.length > 512 || !/^(?:assets|public\/assets)\/.+\.fbx$/i.test(path)) fail('Choose a workspace FBX in assets or public/assets.');
  return path;
}
function outputModel(bytes) {
  const model = parseModel(bytes), { document, bin } = model;
  // Implicit zero-filled and repeatedly referenced accessors can be much larger than the file.
  // Bound materialization too, before the result can become a file the renderer opens.
  const widths = {SCALAR:1,VEC2:2,VEC3:3,VEC4:4,MAT2:4,MAT3:9,MAT4:16};
  const sizes = {5120:1,5121:1,5122:2,5123:2,5125:4,5126:4};
  const accessorBytes = (document.accessors ?? []).map(accessor => accessor.count * widths[accessor.type] * sizes[accessor.componentType]);
  if (accessorBytes.reduce((sum,size) => sum + size,0) > 8 * 1024 * 1024) fail('Converted accessors exceed the 8 MiB decoded-data budget.');
  let referenced = 0, primitives = 0;
  const consume = index => { referenced += accessorBytes[index] ?? 0; if (referenced > 8 * 1024 * 1024) fail('Converted mesh/clip expansion exceeds the 8 MiB decoded-data budget.'); };
  if ((document.meshes?.length ?? 0) > 128) fail('The converted GLB exceeds 128 meshes.');
  for (const mesh of document.meshes ?? []) for (const primitive of mesh.primitives) {
    if (++primitives > 512) fail('The converted GLB exceeds 512 mesh primitives.');
    for (const index of Object.values(primitive.attributes)) consume(index);
    if (primitive.indices !== undefined) consume(primitive.indices);
    for (const target of primitive.targets ?? []) for (const index of Object.values(target)) consume(index);
  }
  for (const animation of document.animations ?? []) for (const sampler of animation.samplers) { consume(sampler.input); consume(sampler.output); }
  const mapping = libraryMapping(model), bones = motionLibrary().index.bones;
  const required = ['hips','spine','chest','head','upper-arm-l','forearm-l','hand-l','upper-arm-r','forearm-r','hand-r','thigh-l','calf-l','foot-l','thigh-r','calf-r','foot-r'];
  if (required.some(name => mapping[bones.findIndex(bone => bone.name === name)] === undefined)) fail('The converted GLB needs a recognizable skinned humanoid body; general rig creation is not supported.');
  if (!(document.meshes?.length > 0) || !document.nodes.some(node => Number.isSafeInteger(node.mesh) && document.meshes[node.mesh] && Number.isSafeInteger(node.skin) && document.skins?.[node.skin])) fail('The converted humanoid needs a skinned mesh.');
  if ((document.images?.length ?? 0) > 8 || (document.textures?.length ?? 0) > 8) fail('The converted GLB exceeds the texture count budget.');
  let pixels = 0, encoded = 0;
  for (const image of document.images ?? []) {
    const view = document.bufferViews?.[image?.bufferView];
    if (image?.uri !== undefined || !Number.isSafeInteger(image?.bufferView) || !view || !['image/png','image/jpeg'].includes(image.mimeType)) fail('Converted textures must be embedded PNG/JPEG buffer views.');
    const info = fbxImage(bin.subarray(view.byteOffset ?? 0,(view.byteOffset ?? 0) + view.byteLength));
    if (info.mime !== image.mimeType) fail('The converted texture MIME/header disagree.');
    pixels += info.pixels; encoded += view.byteLength;
  }
  if (pixels > 8000000 || encoded > FBX_LIMIT) fail('The converted GLB exceeds the image byte/pixel budget.');
  for (const texture of document.textures ?? []) if (!Number.isSafeInteger(texture?.source) || !document.images?.[texture.source]) fail('Converted textures need valid embedded images.');
  return inspectModel(bytes);
}

export class FbxModelStore extends ModelActionsStore {
  snapshotFbx(root, path) {
    const manifest = this.manifest(root), source = this.file(root,sourcePath(path),FBX_LIMIT);
    if (!source.bytes) fail('The selected FBX source is missing.');
    const inspected = inspectFbx(source.bytes), resources = [];
    let total = source.bytes.length, pixels = inspected.pixels, imageBytes = inspected.imageBytes;
    for (const name of inspected.references) {
      const resource = this.file(root,`${dirname(source.path)}/${name}`,FBX_LIMIT);
      if (!resource.bytes) fail(`Missing sibling texture: ${name}.`);
      const info = fbxImage(resource.bytes);
      total += resource.bytes.length; pixels += info.pixels; imageBytes += resource.bytes.length;
      if (total > FBX_LIMIT || pixels > 8000000 || imageBytes > FBX_LIMIT) fail('FBX plus sibling textures exceed the aggregate 4 MiB/8M pixel budget.');
      resources.push(resource);
    }
    this.check(root,manifest.file); this.check(root,source); for (const resource of resources) this.check(root,resource);
    return { manifest, source, resources };
  }
  sourceFbx(input) {
    const root = this.root(input.game ?? ''), {manifest,source,resources} = this.snapshotFbx(root,input.path);
    return { gameId:manifest.manifest.id, path:source.path, sourceVersion:source.version, size:source.bytes.length, base64:source.bytes.toString('base64'),
      resources:resources.map(file => ({path:file.path,version:file.version,size:file.bytes.length,base64:file.bytes.toString('base64')})) };
  }
  historyFbx(input) {
    const root = this.root(input.game ?? ''), manifest = this.manifest(root), path = sourcePath(input.path);
    let names;
    try { names = readdirSync(this.path(root,'.cadre/fbx-imports',true)); }
    catch (error) { if (error.code === 'ENOENT') return {gameId:manifest.manifest.id,imports:[],truncated:false}; throw error; }
    if (names.length > 128) fail('The FBX receipt directory exceeds 128 entries. Inspect retained files outside the viewer.');
    const matching = [];
    for (const name of names.sort()) {
      if (!/^[a-f0-9]{64}\.json$/.test(name)) continue;
      const file = this.file(root,`.cadre/fbx-imports/${name}`,8192);
      if (!file.bytes || hash(file.bytes) !== name.slice(0,-5)) fail('A retained FBX receipt changed. Inspect it outside the viewer.');
      let receipt; try { receipt = JSON.parse(file.bytes); } catch { fail('Invalid retained FBX receipt.'); }
      if (receipt.version !== 1 || receipt.gameId !== manifest.manifest.id || receipt.sourcePath !== path) continue;
      if (!/^[a-f0-9]{64}$/.test(receipt.outputVersion) || receipt.path !== `assets/imported/models/${receipt.outputVersion}.glb` || !/^[a-f0-9]{64}$/.test(receipt.sourceVersion)) fail('Invalid retained FBX receipt identity.');
      matching.push(receipt);
    }
    const imports = matching.slice(-8).map(receipt => {
      const output = this.file(root,receipt.path,FBX_LIMIT);
      if (!output.bytes || output.version !== receipt.outputVersion) fail('A retained converted GLB changed or is missing. Inspect its receipt outside the viewer.');
      return {path:receipt.path,version:receipt.outputVersion,sourceVersion:receipt.sourceVersion};
    });
    this.check(root,manifest.file);
    return {gameId:manifest.manifest.id,imports,truncated:matching.length > 8};
  }
  importFbx(input,canWrite) {
    return this.write(input,canWrite,root => {
      this.identity(root,input.expectedGameId);
      const {manifest,source,resources} = this.snapshotFbx(root,input.path);
      if (source.version !== input.expectedSourceVersion) fail('The FBX source changed. Refresh and convert again.');
      const expected = resources.map(({path,version}) => ({path,version}));
      if (!Array.isArray(input.expectedResources) || JSON.stringify(input.expectedResources) !== JSON.stringify(expected)) fail('The exact FBX resource set or versions changed. Refresh and convert again.');
      if (input.converterVersion !== FBX_CONVERTER || typeof input.base64 !== 'string' || input.base64.length > Math.ceil(FBX_LIMIT/3)*4 || input.base64.length % 4 || !/^[A-Za-z0-9+/]*={0,2}$/.test(input.base64)) fail('Unsupported converter or bounded GLB byte payload.');
      const bytes = Buffer.from(input.base64,'base64'), version = hash(bytes);
      if (!Number.isSafeInteger(input.size) || bytes.length !== input.size || bytes.length > FBX_LIMIT || version !== input.sha256) fail('The converted GLB size/fingerprint changed.');
      outputModel(bytes);
      const path = `assets/imported/models/${version}.glb`, output = this.file(root,path,FBX_LIMIT);
      if (output.bytes && !output.bytes.equals(bytes)) fail('The immutable converted-model destination has conflicting bytes.');
      const receipt = {version:1,converter:FBX_CONVERTER,derivation:'unverified source association; browser-supplied GLB independently validated',gameId:input.expectedGameId,sourcePath:source.path,sourceVersion:source.version,resources:expected,path,outputVersion:version};
      const receiptBytes = json(receipt), receiptPath = `.cadre/fbx-imports/${hash(receiptBytes)}.json`, retained = this.file(root,receiptPath,8192);
      if (retained.bytes && !retained.bytes.equals(receiptBytes)) fail('The retained FBX import receipt has conflicting bytes. Inspect it before retrying.');
      if (!retained.bytes) {
        let count = 0;
        try { count = readdirSync(this.path(root,'.cadre/fbx-imports',true)).length; }
        catch (error) { if (error.code !== 'ENOENT') throw error; }
        if (count >= 128) fail('The FBX receipt directory reached its 128-entry limit. Inspect retained files outside the viewer.');
      }
      // Conversion only publishes a separate immutable asset: source/catalogue are never rewritten.
      // A failed receipt write can leave the content-addressed asset for inspection, never an auto-bind.
      this.check(root,manifest.file); this.check(root,source); for (const resource of resources) this.check(root,resource);
      this.ensureDirectory(root,'assets/imported/models');
      if (!output.bytes) this.replace(root,output,bytes);
      this.ensureDirectory(root,'.cadre/fbx-imports');
      if (!retained.bytes) this.replace(root,retained,receiptBytes);
      return {path,version,sourcePath:source.path,sourceVersion:source.version,receipt:receiptPath};
    });
  }
}
