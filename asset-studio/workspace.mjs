import { parseAseprite } from './pixel/ase-codec.js';
/** Workspace files and editable revisions. Paths are always relative to the authorised workspace. */
import { createHash, randomUUID } from 'node:crypto';
import { constants } from 'node:fs';
import { open, readFile, readdir, opendir, realpath, stat, mkdir, writeFile, rename, unlink, link } from 'node:fs/promises';
import { resolve, relative, isAbsolute, dirname, extname, sep, basename } from 'node:path';
export const DOCUMENT_LIMIT = 160 * 1024 * 1024;
export const formats = { '.svg': 'image/svg+xml', '.bmp': 'image/bmp', '.tif': 'image/tiff', '.tiff': 'image/tiff', '.avif': 'image/avif', '.png': 'image/png', '.jpg': 'image/jpeg', '.jpeg': 'image/jpeg', '.webp': 'image/webp', '.gif': 'image/gif', '.ase': 'application/octet-stream', '.aseprite': 'application/octet-stream' };
const skip = new Set(['node_modules', 'target', 'dist', 'build']);
const hash = bytes => createHash('sha256').update(bytes).digest('hex');
const fail = (code, message) => { throw Object.assign(new Error(message), { code, recoverable: true }); };
const inside = (root, path) => { const rel = relative(root, path); return rel !== '..' && !rel.startsWith('..' + sep) && !isAbsolute(rel); };
const locks = new Map();
async function serial(key, work) {
  const previous = locks.get(key) ?? Promise.resolve();
  const next = previous.catch(() => {}).then(work); locks.set(key, next);
  try { return await next; } finally { if (locks.get(key) === next) locks.delete(key); }
}
export async function workspacePath(workspace, name, missing = false, internal = false) {
  if (typeof name !== 'string' || !name || name.includes('\0') || name.includes('\\') || isAbsolute(name) || /^[a-z]:/i.test(name)
    || name.split('/').some(part => part === '..' || part === '.' || !part) || (!internal && name.split('/').some(part => part.startsWith('.')))) fail('INVALID_PATH', 'Choose a relative resource path inside this workspace.');
  const root = await realpath(workspace), path = resolve(root, name);
  if (!inside(root, path) || path === root) fail('INVALID_PATH', 'Path is outside this workspace.');
  let canonical;
  try { canonical = await realpath(path); }
  catch (error) { if (!missing || error.code !== 'ENOENT') throw error; canonical = resolve(await realpath(dirname(path)), basename(path)); }
  if (!inside(root, canonical)) fail('INVALID_PATH', 'Symlink escapes this workspace.');
  return canonical;
}
async function directory(workspace, suffix) {
  const root = await realpath(workspace); let current = root;
  for (const part of ['.cadre', 'asset-studio', ...suffix]) {
    current = resolve(current, part); await mkdir(current).catch(error => { if (error.code !== 'EEXIST') throw error; });
    const canonical = await realpath(current);
    if (!inside(root, canonical) || !(await stat(canonical)).isDirectory()) fail('INVALID_STORAGE', 'Studio storage escapes the workspace.');
    current = canonical;
  }
  return current;
}
export async function boundedRead(path) {
  const file = await open(path, constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0));
  try { const info = await file.stat(); if (!info.isFile() || info.size > DOCUMENT_LIMIT || !info.size) fail('TOO_LARGE', 'The resource is empty or exceeds 160 MiB.');
    const bytes = await file.readFile(); if (bytes.length > DOCUMENT_LIMIT) fail('TOO_LARGE', 'The resource exceeds 160 MiB.'); return bytes;
  } finally { await file.close(); }
}
// A cursor owns an incremental iterator, not an eagerly collected project-wide file list.
const scans = new Map();
async function* scanDirectory(root, name = '') {
  let dir;
  try {
    const path = name ? await workspacePath(root, name) : root;
    dir = await opendir(path);
  } catch (error) {
    if (!name) throw error;
    yield { warning: { path: name, code: error.code ?? 'READ_FAILED' } }; return;
  }
  for await (const entry of dir) {
    yield null; // Budget every entry, including unrelated and ignored files.
    if (entry.name.startsWith('.') || entry.isSymbolicLink()) continue;
    const path = name ? `${name}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      if (!skip.has(entry.name.toLowerCase())) yield* scanDirectory(root, path);
    } else if (entry.isFile() && formats[extname(path).toLowerCase()]) {
      try {
        const info = await stat(await workspacePath(root, path));
        yield { file: { path, size: info.size, mtime: info.mtimeMs, mime: formats[extname(path).toLowerCase()] } };
      } catch (error) { yield { warning: { path, code: error.code ?? 'READ_FAILED' } }; }
    }
  }
}
export async function listResources(workspace, params = {}) {
  const root = await realpath(workspace), query = params.query ?? '', format = params.format ?? 'all';
  if (typeof query !== 'string' || query.length > 1024 || !['all', 'png', 'jpeg', 'webp', 'gif', 'ase', 'svg', 'bmp', 'tiff', 'avif'].includes(format)) fail('INVALID_SCAN', 'Invalid resource search.');
  for (const [key, scan] of scans) if (scan.expires < Date.now()) { scans.delete(key); await scan.iterator.return(); }
  let scan;
  if (params.cursor != null) {
    scan = scans.get(params.cursor);
    if (!scan || scan.root !== root || scan.query !== query || scan.format !== format) fail('SCAN_EXPIRED', 'This scan expired. Refresh resources to start again.');
    scans.delete(params.cursor); // A continuation is consumed once; concurrent calls cannot duplicate a page.
  } else {
    if (scans.size >= 32) { const [key, old] = scans.entries().next().value; scans.delete(key); await old.iterator.return(); }
    scan = { root, query, format, iterator: scanDirectory(root), scanned: 0 };
  }
  const files = [], warnings = []; let done = false, bytes = 0;
  try {
    for (let count = 0; count < 1000 && files.length < 100 && bytes < 28000; count++) {
      const next = await scan.iterator.next();
      if (next.done) { done = true; break; }
      if (!next.value) { scan.scanned++; continue; }
      if (next.value.warning) { warnings.push(next.value.warning); bytes += JSON.stringify(next.value).length * 3; continue; }
      const file = next.value.file;
      if (!file.path.toLowerCase().includes(query.toLowerCase()) || (format !== 'all' && file.mime !== (format === 'ase' ? 'application/octet-stream' : format === 'svg' ? 'image/svg+xml' : `image/${format}`))) continue;
      files.push(file); bytes += Buffer.byteLength(JSON.stringify(file));
    }
  } catch (error) { await scan.iterator.return(); throw error; }
  const cursor = done ? null : randomUUID();
  if (cursor) { scan.expires = Date.now() + 120000; scans.set(cursor, scan); }
  return { workspace: root, files, cursor, scanning: !done, scanned: scan.scanned, warnings, truncated: false };
}
export async function resourceState(workspace, name) {
  const path = await workspacePath(workspace, name);
  if (!formats[extname(path).toLowerCase()]) fail('UNSUPPORTED', 'This is not a supported 2D resource.');
  const bytes = await boundedRead(path);
  return { path: name, fingerprint: hash(bytes), size: bytes.length, mime: formats[extname(path).toLowerCase()] };
}
export async function resourceFacts(workspace, params) {
  const state = await resourceState(workspace, params.path);
  if (params.fingerprint && params.fingerprint !== state.fingerprint) fail('CONFLICT', 'The source file changed. Reload it before continuing.');
  return { target: { kind: 'workspace', path: state.path, fingerprint: state.fingerprint }, filename: basename(state.path), mime: state.mime, byteLength: state.size };
}
export async function resourceDownload(workspace, target) {
  const state = await resourceState(workspace, target.path);
  if (state.fingerprint !== target.fingerprint) fail('CONFLICT', 'The file changed during the download. Retry.');
  return workspacePath(workspace, target.path);
}
export async function readStaged(workspace, path) {
  const root = await realpath(workspace), candidate = await realpath(path);
  const staging = await directory(root, ['.import-tmp']);
  if (!inside(staging, candidate) || candidate === staging) fail('INVALID_PATH', 'Only a staged Studio transfer can be committed.');
  return { path: candidate, bytes: await boundedRead(candidate) };
}
async function validateDocument(bytes) {
  if (bytes.length < 128 || bytes.readUInt32LE(0) !== bytes.length || bytes.readUInt16LE(4) !== 0xa5e0) fail('INVALID_DOCUMENT', 'The editable document is not a valid Aseprite file.');
  const frames = bytes.readUInt16LE(6), width = bytes.readUInt16LE(8), height = bytes.readUInt16LE(10);
  if (!frames || frames > 256 || !width || !height || width > 4096 || height > 4096 || width * height * frames > 32 * 1024 * 1024) fail('TOO_LARGE', 'The document exceeds the editor dimensions or frame budget.');
  return parseAseprite(new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength));
}
async function atomic(path, bytes) {
  const temporary = `${path}.${randomUUID()}.tmp`;
  try { await writeFile(temporary, bytes, { flag: 'wx' }); await rename(temporary, path); } finally { await unlink(temporary).catch(() => {}); }
}
export async function documentHistory(workspace, name) {
  // Browsing does not create a project, directory or history record.
  const path = `.cadre/asset-studio/documents/${hash(name)}/index.json`;
  try { return JSON.parse(await readFile(await workspacePath(workspace, path, false, true), 'utf8')); }
  catch (error) { if (error.code === 'ENOENT') return { path: name, revisions: [] }; throw error; }
}
export async function historyPage(workspace, params) {
  const history = await documentHistory(workspace, params.path), offset = params.offset ?? 0;
  if (!Number.isSafeInteger(offset) || offset < 0) fail('INVALID_HISTORY', 'Invalid history page.');
  const revisions = history.revisions.slice(offset, offset + 50);
  return { path: params.path, revisions, hasMore: offset + revisions.length < history.revisions.length,
    match: typeof params.fingerprint === 'string' ? history.revisions.find(item => item.renderedFingerprint === params.fingerprint) : undefined };
}
export async function saveDocument(workspace, params, preview) {
  const target = await workspacePath(workspace, params.path, true);
  return serial(target, async () => {
    const staged = await readStaged(workspace, params.stagedPath);
    try {
      const document = await validateDocument(staged.bytes);
      const doc = await documentHistory(workspace, params.path), dir = await directory(workspace, ['documents', hash(params.path)]);
      const revision = { id: randomUUID(), fingerprint: hash(staged.bytes), sourceFingerprint: params.sourceFingerprint ?? null, label: String(params.label ?? 'Edited').slice(0, 120), createdAt: new Date().toISOString() };
      await atomic(resolve(dir, `${revision.id}.aseprite`), staged.bytes);
      if (preview) { await atomic(resolve(dir, `${revision.id}.png`), await preview(document)); revision.preview = true; }
      doc.revisions.unshift(revision); await atomic(resolve(dir, 'index.json'), JSON.stringify(doc)); return revision;
    } finally { await unlink(staged.path).catch(() => {}); }
  });
}
export async function documentFacts(workspace, params) {
  const history = await documentHistory(workspace, params.path);
  if (!history.revisions.some(revision => revision.id === params.revisionId)) fail('NOT_FOUND', 'This document revision does not exist.');
  const extension = params.preview ? 'png' : 'aseprite';
  const name = `.cadre/asset-studio/documents/${hash(params.path)}/${params.revisionId}.${extension}`;
  const path = await workspacePath(workspace, name, false, true), info = await stat(path);
  return { target: { kind: 'document', path: name }, filename: `${basename(params.path)}.${extension}`, mime: params.preview ? 'image/png' : 'application/octet-stream', byteLength: info.size };
}
export async function documentDownload(workspace, target) {
  if (!/^\.cadre\/asset-studio\/documents\/[a-f0-9]{64}\/[a-f0-9-]{36}\.(aseprite|png)$/.test(target.path)) fail('INVALID_PATH', 'Invalid document revision.');
  return workspacePath(workspace, target.path, false, true);
}
export async function saveResource(workspace, params, validateImage) {
  const target = await workspacePath(workspace, params.path, true), mime = formats[extname(target).toLowerCase()];
  if (!['image/png', 'image/jpeg', 'image/webp', 'image/gif', 'application/octet-stream'].includes(mime)) fail('UNSUPPORTED', 'Choose PNG, JPEG, WebP, GIF or Aseprite for saving.');
  return serial(target, async () => {
    const staged = await readStaged(workspace, params.stagedPath); let temporary;
    try {
      if (mime === 'application/octet-stream') await validateDocument(staged.bytes); else await validateImage(staged.bytes, mime);
      // An immutable revision is persisted before the source is changed.
      const history = await documentHistory(workspace, params.documentPath ?? params.path);
      const revision = history.revisions.find(item => item.id === params.revisionId);
      if (!revision) fail('INVALID_DOCUMENT', 'Save an editable revision before writing the source file.');
      let existing;
      try { existing = await boundedRead(target); } catch (error) { if (error.code !== 'ENOENT') throw error; }
      if ((existing ? hash(existing) : null) !== params.expectedFingerprint) fail('CONFLICT', 'The source changed outside Studio. Reload or save under a new name.');
      temporary = `${target}.${randomUUID()}.tmp`; await writeFile(temporary, staged.bytes, { flag: 'wx', ...(existing ? { mode: (await stat(target)).mode } : {}) });
      // Recheck after staging, immediately before replacing. All Studio writers share this lock.
      if (existing && hash(await boundedRead(target)) !== params.expectedFingerprint) fail('CONFLICT', 'The source changed while saving. Your draft is preserved.');
      // This is the revision's rendered content, not a claim that the source has been written.
      // Persist metadata first: an index failure must leave the original source untouched.
      revision.renderedFingerprint = hash(staged.bytes);
      const indexPath = await workspacePath(workspace, `.cadre/asset-studio/documents/${hash(params.documentPath ?? params.path)}/index.json`, false, true);
      await atomic(indexPath, JSON.stringify(history));
      if (existing && hash(await boundedRead(target)) !== params.expectedFingerprint) fail('CONFLICT', 'The source changed while saving. Your draft is preserved.');
      if (existing) await rename(temporary, target); else await link(temporary, target); // create-only: never clobber a new external file
      return { path: params.path, fingerprint: revision.renderedFingerprint, revisionId: params.revisionId, saved: true };
    } finally { await unlink(staged.path).catch(() => {}); if (temporary) await unlink(temporary).catch(() => {}); }
  });
}
/** Assemble individually bounded filesystem writes; the daemon's general 64 MiB limit is unchanged. */
export async function assembleStaged(workspace, parts) {
  if (!Array.isArray(parts) || !parts.length || parts.length > 5 || new Set(parts).size !== parts.length) fail('INVALID_TRANSFER', 'Invalid document parts.');
  const inputs = []; let output;
  try {
    let total = 0;
    for (const path of parts) { const part = await readStaged(workspace, path); total += part.bytes.length; if (total > DOCUMENT_LIMIT) fail('TOO_LARGE', 'Document exceeds the transfer budget.'); inputs.push(part); }
    const dir = await directory(workspace, ['.import-tmp']); output = resolve(dir, randomUUID()); const file = await open(output, 'wx');
    try { for (const part of inputs) await file.writeFile(part.bytes); } finally { await file.close(); }
    return { stagedPath: output };
  } catch (error) { if (output) await unlink(output).catch(() => {}); throw error; }
  finally { for (const part of inputs) await unlink(part.path).catch(() => {}); }
}

const sweptAt = new Map();
export async function cleanupStaged(workspace) {
  const root = await realpath(workspace), now = Date.now();
  if (now - (sweptAt.get(root) ?? 0) < 300000) return;
  sweptAt.set(root, now);
  let dir;
  try { dir = await workspacePath(root, '.cadre/asset-studio/.import-tmp', false, true); }
  catch (error) { if (error.code === 'ENOENT') return; throw error; }
  for (const entry of (await readdir(dir, { withFileTypes: true })).slice(0, 1000)) {
    if (!entry.isFile() || !/^[a-f0-9-]{32,36}(\.part[0-4])?$/.test(entry.name)) continue;
    const path = resolve(dir, entry.name), info = await stat(path).catch(() => undefined);
    if (info && now - info.mtimeMs > 3600000) await unlink(path).catch(() => {});
  }
}
