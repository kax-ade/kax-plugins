import test from 'node:test';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import { mkdtemp, mkdir, writeFile, readFile, readdir, symlink, rm, chmod } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { listResources, resourceState, documentHistory, saveDocument, saveResource, workspacePath, historyPage } from './workspace.mjs';
async function fixture(t) { const root = await mkdtemp(join(tmpdir(), 'cadre-2d-')); t.after(() => rm(root, { recursive: true, force: true })); return root; }
async function stage(root, name, bytes) { const dir = join(root,'.cadre/asset-studio/.import-tmp'); await mkdir(dir,{recursive:true});const file=join(dir,name);await writeFile(file,bytes);return file; }
function ase(size=32) { const bytes=Buffer.alloc(144); bytes.writeUInt32LE(144); bytes.writeUInt16LE(0xa5e0,4); bytes.writeUInt16LE(1,6); bytes.writeUInt16LE(size,8); bytes.writeUInt16LE(size,10); bytes.writeUInt16LE(32,12); bytes.writeUInt32LE(16,128); bytes.writeUInt16LE(0xf1fa,132); bytes.writeUInt16LE(100,136); return bytes; }

test('opening the catalogue and history creates no project and excludes dependencies',async t=>{const root=await fixture(t);await writeFile(join(root,'sprite.png'),'png');await mkdir(join(root,'node_modules'));await writeFile(join(root,'node_modules','ignore.png'),'no');assert.deepEqual((await listResources(root)).files.map(f=>f.path),['sprite.png']);assert.deepEqual((await documentHistory(root,'sprite.png')).revisions,[]);assert.equal((await readdir(root)).includes('.cadre'),false);});
test('save preserves editable revisions and refuses changed source bytes',async t=>{const root=await fixture(t);await writeFile(join(root,'sprite.aseprite'),ase());const state=await resourceState(root,'sprite.aseprite');const changed=ase(64);const revision=await saveDocument(root,{path:'sprite.aseprite',stagedPath:await stage(root,'document',changed),sourceFingerprint:state.fingerprint});const result=await saveResource(root,{path:'sprite.aseprite',revisionId:revision.id,expectedFingerprint:state.fingerprint,stagedPath:await stage(root,'export',changed)});assert.equal(result.saved,true);assert.deepEqual(await readFile(join(root,'sprite.aseprite')),changed);await assert.rejects(saveResource(root,{path:'sprite.aseprite',revisionId:revision.id,expectedFingerprint:state.fingerprint,stagedPath:await stage(root,'conflict',ase())}),{code:'CONFLICT'});assert.deepEqual(await readFile(join(root,'sprite.aseprite')),changed);assert.equal((await documentHistory(root,'sprite.aseprite')).revisions.length,1);});
test('paths and staged input cannot escape the workspace',async t=>{const root=await fixture(t);await assert.rejects(workspacePath(root,'../outside.png'));await symlink(tmpdir(),join(root,'escape'));await assert.rejects(workspacePath(root,'escape/image.png',true));await writeFile(join(root,'source.aseprite'),ase());await assert.rejects(saveDocument(root,{path:'new.aseprite',stagedPath:join(root,'source.aseprite')}),{code:'INVALID_PATH'});assert.deepEqual(await readFile(join(root,'source.aseprite')),ase());});
test('4K document is accepted; dimensions beyond 4K leave history empty',async t=>{const root=await fixture(t);await saveDocument(root,{path:'large.aseprite',stagedPath:await stage(root,'large',ase(4096))});await assert.rejects(saveDocument(root,{path:'bad.aseprite',stagedPath:await stage(root,'bad',ase(4097))}),{code:'TOO_LARGE'});assert.equal((await documentHistory(root,'bad.aseprite')).revisions.length,0);});

test('large histories are paged and fingerprint matching reaches older pages', async t => {
  const root = await fixture(t), path = 'sprite.png', key = createHash('sha256').update(path).digest('hex');
  const directory = join(root, '.cadre/asset-studio/documents', key); await mkdir(directory, { recursive: true });
  const revisions = Array.from({ length: 900 }, (_, i) => ({ id: String(i), label: 'x'.repeat(120), renderedFingerprint: String(i) }));
  await writeFile(join(directory, 'index.json'), JSON.stringify({ path, revisions }));
  const page = await historyPage(root, { path, fingerprint: '899' });
  assert.equal(page.revisions.length, 50); assert.equal(page.match.id, '899'); assert.equal(page.hasMore, true);
  assert.ok(Buffer.byteLength(JSON.stringify(page)) < 44000);
  assert.equal((await historyPage(root, { path, offset: 850 })).hasMore, false);
});
test('history metadata failure leaves the source bytes unchanged', { skip: process.platform === 'win32' }, async t => {
  const root = await fixture(t), path = 'source.aseprite', original = ase(); await writeFile(join(root, path), original);
  const revision = await saveDocument(root, { path, stagedPath: await stage(root, 'doc', ase(64)) });
  const state = await resourceState(root, path), key = createHash('sha256').update(path).digest('hex'), directory = join(root, '.cadre/asset-studio/documents', key);
  const stagedPath = await stage(root, 'output', ase(64)); await chmod(directory, 0o555);
  try { await assert.rejects(saveResource(root, { path, revisionId: revision.id, stagedPath, expectedFingerprint: state.fingerprint })); assert.deepEqual(await readFile(join(root, path)), original); }
  finally { await chmod(directory, 0o755); }
});

test('pagination finds resources beyond 300 entries and six directories; search runs over the whole scan', async t => {
  const root = await fixture(t), deep = 'a/b/c/d/e/f/g'; await mkdir(join(root, deep), { recursive: true });
  await Promise.all(Array.from({ length: 320 }, (_, i) => writeFile(join(root, `sprite-${i}.png`), 'png')));
  await writeFile(join(root, deep, 'last.svg'), '<svg/>');
  const files = []; let cursor;
  do { const page = await listResources(root, { cursor }); files.push(...page.files); cursor = page.cursor; } while (cursor);
  assert.equal(files.length, 321); assert.equal(new Set(files.map(f => f.path)).size, 321);
  const matches = []; cursor = undefined;
  do { const page = await listResources(root, { cursor, query: 'last', format: 'svg' }); matches.push(...page.files); cursor = page.cursor; } while (cursor);
  assert.deepEqual(matches.map(f => f.path), [`${deep}/last.svg`]);
});

test('scan cursors are bound to workspace and filters, and resume past 5000 non-image entries', async t => {
  const root = await fixture(t), other = await fixture(t);
  await mkdir(join(root, 'noise'));
  await Promise.all(Array.from({length: 5200}, (_, i) => writeFile(join(root, 'noise', `${i}.txt`), 'x')));
  await writeFile(join(root, 'match.svg'), '<svg/>');
  let page = await listResources(root, { query: 'match' }), count = page.files.length;
  assert.ok(page.cursor);
  await assert.rejects(listResources(other, { cursor: page.cursor, query: 'match' }), { code: 'SCAN_EXPIRED' });
  await assert.rejects(listResources(root, { cursor: page.cursor, query: 'different' }), { code: 'SCAN_EXPIRED' });
  while (page.cursor) { page = await listResources(root, { cursor: page.cursor, query: 'match' }); count += page.files.length; }
  assert.equal(count, 1); assert.ok(page.scanned > 5000);
});
