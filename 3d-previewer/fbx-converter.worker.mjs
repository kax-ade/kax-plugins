import { FBXLoader } from 'three/examples/jsm/loaders/FBXLoader.js';
import { GLTFExporter } from 'three/examples/jsm/exporters/GLTFExporter.js';
import { LoadingManager, Texture } from 'three';
import { FBX_LIMIT, inspectFbx, fbxImage } from '../game-design/model-fbx-budget.mjs';
import { fbxImages } from './fbx-images.mjs';

// One bounded conversion per worker. No host handles, account credentials or network URLs.
self.onmessage = async event => {
  const bitmaps = [];
  try {
    if (typeof OffscreenCanvas !== 'function' || typeof createImageBitmap !== 'function' || typeof FileReader !== 'function') throw new Error('This browser cannot convert textured FBX in an isolated worker.');
    const source = new Uint8Array(event.data.source), inspected = inspectFbx(source), siblings = new Map(), embedded = new Map(), pending = [], warnings = [];
    let bytes = source.length, pixels = inspected.pixels;
    if (!Array.isArray(event.data.resources) || event.data.resources.length !== inspected.references.length) throw new Error('The exact sibling texture snapshot set changed.');
    for (const resource of event.data.resources) {
      if (!inspected.references.includes(resource.name) || siblings.has(resource.name)) throw new Error('Unmapped or duplicate FBX sibling texture.');
      const content = new Uint8Array(resource.bytes), info = fbxImage(content);
      bytes += content.length; pixels += info.pixels;
      if (bytes > FBX_LIMIT || pixels > 8000000) throw new Error('FBX texture snapshots exceed their aggregate budget.');
      siblings.set(resource.name,new Blob([content],{type:info.mime}));
    }
    // Public FBXLoader only uses window for this URL call. A private map replaces real URLs:
    // even an embedded image cannot become a network request or an unbudgeted decoder input.
    globalThis.window = {URL:{createObjectURL(blob) { const token = `blob:cadre-fbx-${embedded.size}`; embedded.set(token,blob); return token; }}};
    globalThis.fetch = () => Promise.reject(new Error('FBX conversion cannot fetch network resources.'));
    console.warn = (...items) => { warnings.push(items.map(String).join(' ').slice(0,500)); if (warnings.length > 16) throw new Error('FBX conversion reported too many unsupported features.'); };
    console.error = (...items) => { throw new Error(items.map(String).join(' ').slice(0,500)); };
    const manager = new LoadingManager();
    const image = fbxImages(createImageBitmap,bitmaps);
    const handler = {path:'',setPath(path) { this.path = path; return this; },load(name) {
      const texture = new Texture();
      pending.push((async () => {
        const blob = embedded.get(name) ?? siblings.get(name);
        if (!blob) throw new Error('An FBX texture requested an unchecked path or URL.');
        texture.image = await image(blob); texture.needsUpdate = true;
      })());
      return texture;
    }};
    manager.addHandler(/.*/,handler);
    const object = new FBXLoader(manager).parse(source.buffer,'');
    await Promise.all(pending);
    let nodes = 0, meshes = 0, geometryBytes = 0, joints = 0;
    const geometry = new Set(), textures = new Set();
    object.traverse(node => {
      if (++nodes > 512) throw new Error('The FBX exceeds 512 scene nodes.');
      node.userData = {};
      if (!node.isMesh) return;
      meshes++;
      if (node.isSkinnedMesh) { if (node.skeleton.bones.length > 128 || ++joints > 8) throw new Error('The FBX exceeds bounded skin/joint limits.'); }
      const attributes = Object.values(node.geometry.attributes);
      if (!geometry.has(node.geometry)) {
        geometry.add(node.geometry);
        for (const attribute of [...attributes,...Object.values(node.geometry.morphAttributes).flat(),...(node.geometry.index ? [node.geometry.index] : [])]) {
          geometryBytes += attribute.array.byteLength;
          if (geometryBytes > 3 * 1024 * 1024) throw new Error('Converted geometry exceeds the 3 MiB pre-export data budget.');
          for (const value of attribute.array) if (!Number.isFinite(value)) throw new Error('FBX geometry must be finite.');
        }
      }
      for (const material of Array.isArray(node.material) ? node.material : [node.material]) {
        material.userData = {};
        for (const key of ['bumpMap','lightMap','envMap','specularMap','alphaMap','displacementMap']) if (material[key]) throw new Error(`FBX ${key} cannot be retained by this GLB conversion; no texture was dropped.`);
        for (const value of Object.values(material)) if (value?.isTexture) { if (!value.image) throw new Error('An FBX texture was not decoded.'); textures.add(value); }
      }
    });
    if (!meshes || !joints || textures.size > 8 || object.animations.length > 64) throw new Error('Choose a bounded skinned model with at most 64 clips and 8 textures.');
    for (const clip of object.animations) for (const track of clip.tracks) {
      geometryBytes += track.times.byteLength + track.values.byteLength;
      if (geometryBytes > 3 * 1024 * 1024) throw new Error('Converted geometry and clips exceed the pre-export budget.');
      for (const value of [...track.times,...track.values]) if (!Number.isFinite(value)) throw new Error('FBX clip values must be finite.');
    }
    const output = await new GLTFExporter().parseAsync(object,{binary:true,trs:true,onlyVisible:false,animations:object.animations,maxTextureSize:2048});
    const unsupported = warnings.filter(message => message !== 'GLTFExporter: Use MeshStandardMaterial or MeshBasicMaterial for best results.');
    if (unsupported.length) throw new Error(`Unsupported FBX/export feature: ${unsupported[0]}`);
    if (!(output instanceof ArrayBuffer) || output.byteLength > FBX_LIMIT) throw new Error('The converted GLB exceeds 4 MiB.');
    self.postMessage({ok:true,bytes:output},[output]);
  } catch (error) {
    self.postMessage({ok:false,error:error instanceof Error ? error.message : 'FBX conversion failed.'});
  } finally { for (const bitmap of bitmaps) bitmap.close(); }
};
