import { SpriteActions, type SpriteCandidate } from './SpriteActions.js';
import * as React from 'react';
import { CadreBridge, randomId, type Dialogs } from '@cadre/plugin-frame-runtime';
import { PixelEditor } from './pixel/cadre.jsx';
import { imageDocument, imagePixels } from './pixel/document.js';
import { call, put, get, download, source } from './transport.js';
import './studio.css';
import { NATIVE_USAGE, readNative, type NativeJob } from './native-images.js';

type Resource = { path: string; mime: string; size?: number; mtime?: number; editable?: boolean; previewable?: boolean; copyRequired?: boolean; reason?: string; width?: number; height?: number; frames?: number };
type Document = Resource & { fingerprint: string | null; data?: Uint8Array; preview?: string; animated?: boolean; changed: boolean; version: number; generation: number };
type Candidate = { nativeId?: string; id: string; path: string; version: number; generation: number; bytes: Uint8Array; url: string; name: string; selection?: any; frame: number; animation?: any; projectId?: string; versionId?: string; create?: boolean };
const mimeFor = (path: string) => /\.(ase|aseprite)$/i.test(path) ? 'application/octet-stream' : /\.jpe?g$/i.test(path) ? 'image/jpeg' : /\.webp$/i.test(path) ? 'image/webp' : /\.gif$/i.test(path) ? 'image/gif' : 'image/png';
const humanSize = (n = 0) => n > 1048576 ? `${(n / 1048576).toFixed(1)} MiB` : `${Math.ceil(n / 1024)} KiB`;
export function Studio({ bridge, dialogs }: { bridge: CadreBridge; dialogs: Dialogs }) {
  const [spriteOpen, setSpriteOpen] = React.useState(false), [spriteCandidate, setSpriteCandidate] = React.useState<SpriteCandidate>();
  const [files, setFiles] = React.useState<Resource[]>([]), [workspace, setWorkspace] = React.useState(''), [canWrite, setCanWrite] = React.useState<boolean | undefined>();
  const [saveTransfer, setSaveTransfer] = React.useState<AbortController>();
  const [dark, setDark] = React.useState(false);
  const [query, setQuery] = React.useState(''), [filter, setFilter] = React.useState('all'), [scanPhase, setScanPhase] = React.useState<'loading' | 'ready' | 'failed'>('loading');
  const [scanError, setScanError] = React.useState(''), [serviceFailed, setServiceFailed] = React.useState(false), [scanWarnings, setScanWarnings] = React.useState<string[]>([]);
  const scanGeneration = React.useRef(0), [scrollTop, setScrollTop] = React.useState(0);
  const listRef = React.useRef<HTMLDivElement>(null), [listHeight, setListHeight] = React.useState(600);
  const [doc, setDoc] = React.useState<Document>(), current = React.useRef<Document>(), editor = React.useRef<any>(null), sequence = React.useRef(0);
  const [status, setStatus] = React.useState('Loading workspace…'), [error, setError] = React.useState(''), [conflict, setConflict] = React.useState(false), [busy, setBusy] = React.useState(false);
  const [moreHistory, setMoreHistory] = React.useState(false);
  const [history, setHistory] = React.useState<any[]>([]), [candidates, setCandidates] = React.useState<Candidate[]>([]), [projects, setProjects] = React.useState<any[]>([]), [projectId, setProjectId] = React.useState('');
  const [prompt, setPrompt] = React.useState(''), [mode, setMode] = React.useState('edit'), [provider, setProvider] = React.useState('api'), [style, setStyle] = React.useState('hd');
  const [frames, setFrames] = React.useState(4), [fps, setFps] = React.useState(8), [action, setAction] = React.useState('idle'), [direction, setDirection] = React.useState('front'), [assetType, setAssetType] = React.useState('character');
  const [exportFormat, setExportFormat] = React.useState('spritesheet'), [background, setBackground] = React.useState(''), [activeSide, setActiveSide] = React.useState('');
  const [operation, renderOperation] = React.useState<any>(), operationRef = React.useRef<any>();
  const setOperation = (next: any) => { operationRef.current = next; renderOperation(next); };
  const [providerReady, setProviderReady] = React.useState<any>();
  const discardedNative = React.useRef(new Set<string>());
  const [nativeReady, setNativeReady] = React.useState<any>(), [nativeChecking, setNativeChecking] = React.useState(false);
  const [nativeJobs, setNativeJobs] = React.useState<NativeJob[]>([]), [nativeReference, setNativeReference] = React.useState('');
  async function refreshNative() { const answer = await call(bridge, 'nativeImages.list'); if (mounted.current) setNativeJobs(answer.jobs); }
  async function checkNative() { setNativeChecking(true); setNativeReady(undefined); try { const value = await call(bridge, 'nativeImages.readiness'); if (mounted.current) setNativeReady(value); } catch(e) { report(e); } finally { if (mounted.current) setNativeChecking(false); } }
  async function openNative(job: NativeJob) { const bytes = await readNative(offset => call(bridge, 'nativeImages.read', {id:job.id, offset}), job); if (!mounted.current) return; setCandidates(previous => [...previous.filter(c => c.nativeId !== job.id), {id: randomId(), nativeId: discardedNative.current.has(job.id) ? undefined : job.id, path:'',version:-1,generation:-1,frame:0,create:true,bytes,url:blobUrl(bytes),name:job.prompt}]); }
  async function placeNative(candidate: Candidate, kind: 'reference' | 'asset') { if (!candidate.nativeId || !await dialogs.confirm(kind === 'reference' ? 'Copy this result into references/generated? It remains a reference and does not become a shipping asset.' : 'Copy this result into assets/imported for Game Assets? Requirement bindings, Final declarations and runtime integration remain your next explicit steps.')) return; const result = await call(bridge, 'nativeImages.place', {id:candidate.nativeId,kind,game:''}); setStatus(`Copied ${result.path}`); await refresh(); }

  const [keyCheck, setKeyCheck] = React.useState<KeyCheck>(), [checkingKey, setCheckingKey] = React.useState(false), [model, setModel] = React.useState(''), [quote, setQuote] = React.useState<Quote | null>();
  const thumbnails = React.useRef(new Map<string, string>()), urls = React.useRef(new Set<string>()), [thumbTick, setThumbTick] = React.useState(0);
  const paneVisible = React.useRef(true);
  const mounted = React.useRef(true), reading = React.useRef(false), scanning = React.useRef(false), loading = React.useRef(false), saveTail = React.useRef(Promise.resolve()), generation = React.useRef(0);
  const blobUrl = (bytes: Uint8Array, mime = 'image/png') => { const url = URL.createObjectURL(new Blob([new Uint8Array(bytes)], { type: mime })); urls.current.add(url); return url; };
  function update(next: Document) { current.current = next; setDoc(next); }
  const report = (e: unknown) => { if (mounted.current) setError(e instanceof Error ? e.message : String(e)); };
  async function refresh(replace = false) {
    if ((!replace && scanning.current) || document.hidden || !paneVisible.current) return;
    const ticket = ++scanGeneration.current; scanning.current = true; setScanPhase('loading'); setScanError('');
    if (replace) { setFiles([]); setScrollTop(0); if (listRef.current) listRef.current.scrollTop = 0; }
    let cursor: string | undefined; const collected: Resource[] = [], warnings: string[] = [];
    try {
      do {
        const result = await call(bridge, 'resource.list', { query, format: filter, cursor });
        if (!mounted.current || ticket !== scanGeneration.current) return;
        collected.push(...result.files); warnings.push(...(result.warnings ?? []).map((w: any) => `${w.path}: ${w.code}`));
        setFiles([...collected]); setWorkspace(result.workspace); setCanWrite(result.canWrite); setScanWarnings([...warnings]);
        cursor = result.cursor;
      } while (cursor);
      setScanPhase('ready'); if (!current.current) setStatus('Workspace ready');
    } catch (e) {
      if (!mounted.current || ticket !== scanGeneration.current) return;
      const message = e instanceof Error ? e.message : String(e);
      setScanError(message); setServiceFailed((e as { code?: string })?.code === 'SERVICE_UNAVAILABLE'); setScanPhase('failed'); setStatus('Resource scan failed');
    } finally { if (ticket === scanGeneration.current) scanning.current = false; }
  }
  async function rendition(resource: Resource & { fingerprint: string | null }, kind: string, size?: { width: number; height: number }) {
    const token = await call(bridge, 'resource.download', { path: resource.path, fingerprint: resource.fingerprint, rendition: kind, size });
    return { bytes: await download(bridge, token), mime: token.mime };
  }
  async function loadHistory(path: string, more = false) { const result = await call(bridge, 'document.history', { path, offset: more ? history.length : 0 }); if (current.current?.path === path) { setHistory(previous => more ? [...previous, ...result.revisions] : result.revisions); setMoreHistory(Boolean(result.hasMore)); } }
  async function openResource(resource: Resource, force = false) {
    if (busy || loading.current) return;
    loading.current = true; const ticket = ++generation.current; setBusy(true); setError('');
    try {
      await saveTail.current;
      const facts = await call(bridge, 'resource.inspect', { path: resource.path });
      const file = { ...resource, ...facts };
      let saved: any = force ? { empty: true } : await get(bridge, { kind: 'draft', path: file.path, workspace });
      if (!saved.empty && !saved.changed && saved.fingerprint !== file.fingerprint) saved = { empty: true };
      if (saved.empty) {
        const versions = await call(bridge, 'document.history', { path: file.path, fingerprint: file.fingerprint });
        if (versions.match) saved = { bytes: await download(bridge, await call(bridge, 'document.download', { path: file.path, revisionId: versions.match.id })), fingerprint: file.fingerprint, changed: false };
      }
      let data = saved.empty ? undefined : saved.bytes, preview: string | undefined;
      if (saved.empty && file.editable && !file.copyRequired) {
        if (file.animated) data = (await rendition(file, 'document')).bytes;
        else { const original = await source(bridge, resource.path); if (original.fingerprint !== file.fingerprint) throw new Error('The source changed while opening. Retry.'); data = await imageDocument(original.bytes, file.mime); }
      }
      if (!data && file.previewable) { const result = await rendition(file, 'preview'); preview = blobUrl(result.bytes, result.mime); }
      if (!mounted.current || ticket !== generation.current) return;
      const next: Document = { ...file, fingerprint: saved.empty ? file.fingerprint : saved.fingerprint, data, preview, changed: !saved.empty && saved.changed, version: ++sequence.current, generation: ticket };
      if (force) await persistReplacement(next);
      update(next); setActiveSide(''); setConflict(!saved.empty && saved.changed && saved.fingerprint !== file.fingerprint); setStatus(next.changed ? 'Recovered draft · source has unsaved changes' : 'Source loaded');
      await loadHistory(resource.path);
    } catch (e) { report(e); } finally { loading.current = false; setBusy(false); }
  }
  async function editingCopy() {
    const original = current.current; if (!original || busy || !canWrite) return;
    try {
      const frames = original.frames ?? 1;
      const scale = Math.min(1, 4096 / (original.width ?? 1), 4096 / (original.height ?? 1), Math.sqrt(32 * 1024 * 1024 / ((original.width ?? 1) * (original.height ?? 1) * frames)));
      const choice = await dialogs.prompt('Editing copy size: width × height. The original file is preserved.', `${Math.max(1, Math.floor((original.width ?? 256) * scale))} × ${Math.max(1, Math.floor((original.height ?? 256) * scale))}`);
      if (!choice) return;
      const match = /^(\d+)\s*[x×,]\s*(\d+)$/.exec(choice.trim()); if (!match) throw new Error('Enter width × height.');
      const size = { width: Number(match[1]), height: Number(match[2]) };
      if (!size.width || !size.height || size.width > 4096 || size.height > 4096 || frames > 256 || size.width * size.height * frames > 32 * 1024 * 1024) throw new Error('The copy exceeds the editor dimensions or frame budget.');
      setBusy(true);
      let data: Uint8Array;
      if (original.mime === 'image/bmp') {
        const sourceFile = await source(bridge, original.path);
        if (sourceFile.fingerprint !== original.fingerprint) throw new Error('The source changed. Reload before converting.');
        const pixels = await imagePixels(sourceFile.bytes, original.mime, 16384, size);
        // @ts-expect-error internal vendored document model
        const { newSprite } = await import('./pixel/editor.js');
        // @ts-expect-error internal vendored codec
        const { serializeAseprite } = await import('./pixel/ase-codec.js');
        const copy = newSprite(pixels.width, pixels.height); copy.cels.set('0:0', { x: 0, y: 0, w: pixels.width, h: pixels.height, data: pixels.data }); data = serializeAseprite(copy);
      } else data = (await rendition(original, 'document', size)).bytes;
      if (current.current !== original) throw new Error('The document changed during conversion. Try again.');
      const name = original.path.replace(/\.[^.]+$/, '') + '-edited-' + randomId() + (frames > 1 ? '.aseprite' : '.png');
      const next: Document = { path: name, mime: mimeFor(name), fingerprint: null, data, changed: true, version: ++sequence.current, generation: ++generation.current };
      update(next); await persistReplacement(next); setConflict(false); setHistory([]); setStatus('Editing copy ready · original preserved');
    } catch (e) { report(e); } finally { setBusy(false); }
  }
  async function makeNew(data?: Uint8Array, name = `untitled-${randomId().slice(0, 8)}.png`) {
    if (busy) return; await saveTail.current;
    const next: Document = { path: name, mime: mimeFor(name), fingerprint: null, data, changed: true, version: ++sequence.current, generation: ++generation.current };
    update(next); if (data) await persistReplacement(next); setConflict(false); setHistory([]); setStatus('New asset · choose a name when saving');
  }
  async function persistReplacement(next: Document) {
    if (!next.data) { await call(bridge, 'host.draft.clear', { path: next.path, workspace }); return; }
    const pending = put(bridge, next.data, { kind: 'draft', name: next.path, path: next.path, workspace, fingerprint: next.fingerprint, changed: next.changed });
    saveTail.current = pending.then(() => {}); void saveTail.current.catch(() => {}); await pending;
  }
  function onChange(origin: Document, { name, data }: { name: string; data: Uint8Array }): Promise<{ saved: boolean }> {
    const live = current.current;
    if (!live || live.generation !== origin.generation) return Promise.reject(new Error('This document is no longer active.'));
    const next = { ...live, data, changed: true, version: ++sequence.current }; update(next); setStatus('Saving draft…');
    const pending = put(bridge, data, { kind: 'draft', name, path: live.path, workspace, fingerprint: live.fingerprint, changed: true });
    saveTail.current = pending.then(() => {}); void saveTail.current.catch(() => {});
    return pending.then(() => { if (current.current?.version === next.version) setStatus('Draft saved · source has unsaved changes'); return { saved: true }; }, e => { report(e); throw e; });
  }
  async function save(as = false) {
    const original = current.current; if (!original || !canWrite || !editor.current?.ready || busy) return;
    setBusy(true); setError(''); const controller = new AbortController(); setSaveTransfer(controller);
    try {
      let path = original.path;
      if (as || original.fingerprint === null) { const chosen = await dialogs.prompt('Save resource inside the workspace (relative path)', path); if (!chosen) return; path = chosen; }
      if (!/\.(png|jpe?g|webp|gif|ase|aseprite)$/i.test(path)) throw new Error('Choose a PNG, JPEG, WebP, GIF or Aseprite filename.');
      const snapshot = await editor.current.snapshot(['application/octet-stream', 'image/gif'].includes(mimeFor(path)) ? 'image/png' : mimeFor(path), background || undefined);
      if (snapshot.frames > 1 && !['image/gif', 'image/webp', 'application/octet-stream'].includes(mimeFor(path))) throw new Error('Choose GIF, WebP or Aseprite to preserve all animation frames. Use Export frame for a still.');
      await saveTail.current.catch(() => {});
      const native = await put(bridge, snapshot.data, { kind: 'stage' }, controller.signal);
      const revision = await call(bridge, 'document.save', { path, stagedPath: native.stagedPath, sourceFingerprint: original.fingerprint, label: 'Saved edit' });
      const encoded = mimeFor(path) === 'image/gif' || (mimeFor(path) === 'image/webp' && snapshot.frames > 1)
        ? await download(bridge, await call(bridge, 'document.download', { path, revisionId: revision.id, format: mimeFor(path) }))
        : mimeFor(path) === 'application/octet-stream' ? snapshot.data : snapshot.image;
      const output = await put(bridge, encoded, { kind: 'stage' }, controller.signal);
      if (controller.signal.aborted) throw new Error('Transfer cancelled. Your draft is preserved.');
      setSaveTransfer(undefined);
      const result = await call(bridge, 'resource.save', { path, revisionId: revision.id, stagedPath: output.stagedPath, expectedFingerprint: path === original.path ? original.fingerprint : null });
      if (current.current?.version === original.version) {
        const next = { ...original, path, mime: mimeFor(path), data: snapshot.data, fingerprint: result.fingerprint, changed: false }; update(next); setConflict(false);
        await put(bridge, snapshot.data, { kind: 'draft', name: path, path, workspace, fingerprint: result.fingerprint, changed: false });
        setStatus('Source saved'); await loadHistory(path);
      } else setStatus('Snapshot saved · newer edits remain in the draft');
      await refresh();
    } catch (e) { report(e); } finally { setBusy(false); setSaveTransfer(undefined); }
  }
  async function checkSource() {
    const live = current.current; if (!live?.fingerprint || reading.current || loading.current || busy || document.hidden || !paneVisible.current) return; reading.current = true;
    try { const state = await call(bridge, 'resource.state', { path: live.path }); if (current.current?.version !== live.version) return;
      if (state.fingerprint !== live.fingerprint) { if (live.changed) setConflict(true); else await openResource(live, true); }
    } catch (e) { report(e); } finally { reading.current = false; }
  }
  async function ensureProject() {
    if (projectId) return projectId;
    const list = await call(bridge, 'listProjects'), existing = list.find((p: any) => p.name === '2D Asset Studio');
    const project = existing ?? await call(bridge, 'createProject', { name: '2D Asset Studio' }); setProjectId(project.id); setProjects(existing ? list : [project, ...list]); return project.id;
  }
  // What the provider is asked for, shared by the estimate and the generation so they cannot differ.
  function requestSpec(): { kind: 'create' | 'edit' | 'animation'; spec: any } {
    if (mode === 'create') return { kind: 'create', spec: { style, assetType, transparent: true } };
    if (mode === 'animation') return { kind: 'animation', spec: { style, frameCount: frames, columns: frames, rows: 1, fps, loop: true, action, direction, keyframeControl: false, whitespace: 0, centered: true, backgroundRemoval: 'none' } };
    return { kind: 'edit', spec: { style, speed: 'standard', backgroundRemoval: 'none' } };
  }
  // Fail closed: until readiness says the provider is the free placeholder, an image-provider run is paid.
  const paidProvider = provider === 'api' && providerReady?.provider !== 'deterministic';
  async function checkKey() {
    setCheckingKey(true);
    try {
      // A key saved since the studio opened changes readiness too.
      void call(bridge, 'readiness').then(next => { if (mounted.current) setProviderReady(next); }).catch(() => {});
      const answer = await call(bridge, 'providerModels') as KeyCheck; if (!mounted.current) return; setKeyCheck(answer);
      const ids = (answer.models ?? []).map(item => item.id);
      // No models: forget the pick, so a hidden picker never keeps steering generations.
      setModel(previous => !ids.length ? '' : ids.includes(previous) ? previous : ids.includes(answer.configuredModel) ? answer.configuredModel : ids[0]!);
    } catch (e) {
      const code = (e as any)?.code, message = e instanceof Error ? e.message : String(e);
      const outdated = code === 'UNKNOWN_METHOD' || /no handler|not implement|no '?providerModels/i.test(message);
      if (mounted.current) { setModel(''); setKeyCheck({ valid: false, reason: outdated ? 'unavailable' : 'check-failed', message, guidance: outdated ? ['This version of CADRE cannot check keys from here. Update CADRE, or generate and read the error.'] : ['Try Check key again. If it keeps failing, generate once and read the error it reports.'], configuredModel: providerReady?.model ?? '', models: [] }); }
    } finally { if (mounted.current) setCheckingKey(false); }
  }
  async function generate(forcedPrompt?: string, forcedProvider?: string, requestImage?: { data: string }) {
    const live = current.current, text = forcedPrompt ?? prompt; if (!text.trim() || !canWrite || operation || busy) return;
    setBusy(true); setError('');
    try {
      const snapshot = editor.current?.ready ? await editor.current.snapshot() : undefined;
      const origin = { path: live?.path ?? 'new.png', version: live?.version ?? -1, generation: live?.generation ?? -1, selection: mode === 'edit' ? snapshot?.selection : undefined, create: mode === 'create', frame: snapshot?.frame ?? 0 };
      if ((forcedProvider ?? provider) === 'native') {
        if (mode === 'animation') throw new Error('Native Codex images support one static image. Use the animation provider separately.');
        if (mode === 'edit' && !snapshot) throw new Error('Open an editable resource first.');
        if (!nativeReady?.ready) throw new Error('Check native Codex sign-in and image availability first.');
        if (!await dialogs.confirm(`Generate one image with native Codex?\n\n${NATIVE_USAGE}`)) return;
        const staged = mode === 'edit' ? await put(bridge, origin.selection ? decode(editor.current.selectionImage().split(',')[1]) : snapshot.image, {kind:'stage'}) : undefined;
        const job = await call(bridge, 'nativeImages.start', {prompt: `${style === 'pixel' ? 'Pixel art. ' : ''}${text}`, confirmed:true, ...(staged ? {referencePath: staged.stagedPath} : nativeReference ? {referenceId:nativeReference} : {})});
        setOperation({type:'native',id:job.id,origin}); await refreshNative(); return;
      }
      if ((forcedProvider ?? provider) === 'agent') {
        const staged = requestImage || snapshot ? await put(bridge, requestImage ? decode(requestImage.data) : snapshot.image, { kind: 'stage' }) : undefined;
        const output = `cadre-2d-candidate-${randomId()}.png`;
        const result = await call(bridge, 'host.sendAgent', { text: `2D Asset Studio request: ${text}\n${staged ? `Reference PNG: ${staged.stagedPath}\n` : ''}${origin.selection ? `Selection in source pixels: ${JSON.stringify(origin.selection)}. Return a PNG exactly ${origin.selection.width} x ${origin.selection.height} pixels.\n` : snapshot ? `Return a PNG exactly ${snapshot.width} x ${snapshot.height} pixels.\n` : ''}Write the candidate PNG to ${output} in the current workspace. Preserve the original resource. The user will review and accept the candidate in Studio.` });
        if (!result.sent) throw new Error('The session could not accept the request.'); setOperation({ type: 'agent', output, origin }); return;
      }
      if (mode !== 'create' && !snapshot) throw new Error('Open an editable resource first.');
      const { kind, spec } = requestSpec(), chosen = model || undefined;
      if (paidProvider) {
        const priced = await call(bridge, 'estimate', { kind, model: chosen, spec }).catch(() => null) as Quote | null;
        if (!priced || priced.confirm) {
          if (!await dialogs.confirm(costQuestion(priced))) { setStatus('Generation cancelled · nothing was charged'); return; }
        }
      }
      const id = await ensureProject(); let versionId: string | undefined;
      if (mode !== 'create') {
        const image = origin.selection ? decode(editor.current.selectionImage().split(',')[1]) : snapshot.image;
        const uploaded = await put(bridge, image, { kind: 'stage' });
        const project = await call(bridge, 'importPath', { projectId: id, path: uploaded.stagedPath, label: origin.path });
        versionId = project.operations.find((op: any) => op.kind === 'import')?.resultVersionId;
        if (!versionId) throw new Error('The source image was not imported.');
      }
      const result = kind === 'create' ? await call(bridge, 'createAsset', { projectId: id, prompt: text, spec, model: chosen })
        : kind === 'animation' ? await call(bridge, 'startOperation', { projectId: id, sourceVersionId: versionId, prompt: text, spec, mode: 'generate', model: chosen })
        : await call(bridge, 'editAsset', { projectId: id, versionId, prompt: text, spec, model: chosen });
      setOperation({ type: 'api', id: result.id, projectId: id, origin, ...(kind === 'animation' ? { animation: spec } : {}) });
    } catch (e) { report(e); } finally { setBusy(false); }
  }
  async function pollOperation(op: any) {
    try {
      let bytes: Uint8Array, versionId: string | undefined;
      if (op.type === 'native') {
        const result = await call(bridge, 'nativeImages.get', {id:op.id}) as NativeJob;
        await refreshNative();
        if (result.status === 'running') return;
        if (result.status !== 'completed') throw new Error(result.error ?? `Native generation ${result.status}`);
        bytes = await readNative(offset => call(bridge, 'nativeImages.read', {id:result.id, offset}), result);
      } else if (op.type === 'agent') {
        try { bytes = (await source(bridge, op.output)).bytes; } catch (error) { if ((error as any)?.code === 'ENOENT') return; throw error; }
      } else {
        const result = await call(bridge, 'getOperation', { projectId: op.projectId, operationId: op.id });
        if (['queued', 'running'].includes(result.status)) return;
        if (result.status !== 'completed') throw new Error(result.error?.message ?? `Generation ${result.status}`);
        versionId = result.resultVersionId; bytes = await download(bridge, await call(bridge, 'downloadToken', { projectId: op.projectId, versionId }));
      }
      if (!mounted.current || operationRef.current !== op) return;
      setCandidates(previous => [...previous, { ...op.origin, id: randomId(), nativeId: op.type === 'native' && !discardedNative.current.has(op.id) ? op.id : undefined, bytes, url: blobUrl(bytes), name: op.type === 'agent' ? op.output : 'Generated candidate', projectId: op.projectId, versionId, animation: op.animation }]); setOperation(undefined); setStatus('Candidate ready for review');
    } catch (e) { if (operationRef.current === op) { report(e); setOperation(undefined); } }
  }
  async function accept(candidate: Candidate, asNew = false) {
    try {
      if (asNew || candidate.create || !current.current) { await makeNew(candidate.animation ? await animationDocument(candidate.bytes, candidate.animation) : await imageDocument(candidate.bytes, 'image/png'), `candidate-${candidate.id.slice(0, 8)}.png`); return; }
      const live = current.current;
      if (live.path !== candidate.path || live.version !== candidate.version || live.generation !== candidate.generation) throw new Error('This candidate belongs to an earlier document state. Open it as a new asset to preserve your current edits.');
      if (candidate.animation) { const data = await animationDocument(candidate.bytes, candidate.animation); if (current.current !== live) throw new Error('The document changed while decoding the candidate. Your edits were preserved.'); const next = { ...live, data, changed: true, version: ++sequence.current, generation: ++generation.current }; update(next); await persistReplacement(next); }
      else await editor.current.apply(candidate.bytes, candidate.selection, candidate.frame, () => current.current === live);
      setCandidates(previous => previous.filter(item => item.id !== candidate.id));
    } catch (e) { report(e); }
  }
  async function exportGenerated(candidate: Candidate) {
    try { const token = await call(bridge, exportFormat === 'godot-pack' ? 'exportPack' : 'export', { projectId: candidate.projectId, versionId: candidate.versionId, format: exportFormat }); await saveDownload(await download(bridge, token), token.filename, token.mime); } catch (e) { report(e); }
  }
  async function saveDownload(bytes: Uint8Array, name: string, mime: string) { return put(bridge, bytes, { kind: 'export', name: name.split(/[\\/]/).at(-1), mime }); }
  React.useEffect(() => { void call(bridge, 'host.appearance').then(result => setDark(result.dark)).catch(report);
    return () => { mounted.current = false; ++generation.current; ++scanGeneration.current; for (const url of urls.current) URL.revokeObjectURL(url); };
  }, []);
  React.useEffect(() => { if (workspace && provider === 'native') { void refreshNative().catch(report); const timer=setInterval(() => void refreshNative().catch(report), 3000); return () => clearInterval(timer); } }, [workspace,provider]);
  React.useEffect(() => { if (workspace) { void call(bridge, 'listProjects').then(setProjects).catch(report); void call(bridge, 'readiness').then(setProviderReady).catch(report); } }, [workspace]);
  // A key that is set is checked once on open, which also fills the model picker; a check spends nothing.
  React.useEffect(() => { if (provider === 'api' && providerReady?.ready && providerReady.provider !== 'deterministic' && canWrite && !keyCheck) void checkKey(); }, [providerReady, canWrite, provider]);
  React.useEffect(() => {
    if (!paidProvider) { setQuote(undefined); return; }
    let live = true; const { kind, spec } = requestSpec();
    void call(bridge, 'estimate', { kind, model: model || undefined, spec }).then(value => { if (live) setQuote(value); }, () => { if (live) setQuote(null); });
    return () => { live = false; };
  }, [paidProvider, mode, style, model, assetType, frames, fps, action, direction]);
  React.useEffect(() => {
    if (!workspace || current.current || loading.current) return;
    void (async () => {
      const latest = await get(bridge, { kind: 'latest', workspace });
      if (!mounted.current || current.current) return;
      if (latest.empty) { const resource = files.find(item => item.path === latest.path) ?? files[0]; if (resource) await openResource(resource); return; }
      const next: Document = { path: latest.path, mime: mimeFor(latest.path), fingerprint: latest.fingerprint, data: latest.bytes, changed: latest.changed, version: ++sequence.current, generation: ++generation.current };
      update(next); setStatus('Recovered last edited resource'); await loadHistory(next.path);
    })().catch(report);
  }, [workspace, files.length > 0]);
  React.useEffect(() => { const timer = setTimeout(() => void refresh(true), 150); return () => clearTimeout(timer); }, [query, filter]);
  React.useEffect(() => {
    const focus = () => { void refresh(); void checkSource(); };
    const observer = new IntersectionObserver(([entry]) => { const wasVisible = paneVisible.current; paneVisible.current = Boolean(entry?.isIntersecting); if (paneVisible.current && !wasVisible) focus(); });
    observer.observe(document.documentElement);
    const timer = setInterval(() => { if (files.length <= 100) void refresh(); }, 5000);
    window.addEventListener('focus', focus); document.addEventListener('visibilitychange', focus);
    return () => { observer.disconnect(); clearInterval(timer); window.removeEventListener('focus', focus); document.removeEventListener('visibilitychange', focus); };
  }, [workspace, busy, query, filter, files.length]);
  React.useEffect(() => { const timer = setInterval(() => void checkSource(), 2000); return () => clearInterval(timer); }, [busy, workspace]);
  React.useEffect(() => { if (!operation) return; let active = true, pending = false; const tick = async () => { if (!active || pending || document.hidden || !paneVisible.current) return; pending = true; try { await pollOperation(operation); } finally { pending = false; } }; const timer = setInterval(() => void tick(), 2000); return () => { active = false; clearInterval(timer); }; }, [operation]);
  React.useEffect(() => { let active = true; void (async () => { for (const file of files.filter(f => ['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(f.mime) && (f.size ?? 0) < 2 * 1024 * 1024).slice(0, 24)) { const key = `${file.path}:${file.mtime}`; if (!active || thumbnails.current.has(key)) continue; try { const result = await source(bridge, file.path); if (!active) return; thumbnails.current.set(key, blobUrl(result.bytes, file.mime)); setThumbTick(n => n + 1); } catch { /* A removed thumbnail does not hide the resource. */ } } })(); return () => { active = false; }; }, [files.map(f => `${f.path}:${f.mtime}`).join('|')]);
  React.useEffect(() => {
    const valid = new Set(files.filter(f => ['image/png', 'image/jpeg', 'image/gif', 'image/webp'].includes(f.mime) && (f.size ?? 0) < 2 * 1024 * 1024).slice(0, 24).map(f => `${f.path}:${f.mtime}`));
    for (const key of thumbnails.current.keys()) if (!valid.has(key)) thumbnails.current.delete(key);
    const retained = new Set([...thumbnails.current.values(), ...candidates.map(item => item.url), doc?.preview]);
    for (const url of urls.current) if (!retained.has(url)) { URL.revokeObjectURL(url); urls.current.delete(url); }
  }, [files, candidates, doc?.preview, thumbTick]);
  const visible = files.filter(file => file.path.toLowerCase().includes(query.toLowerCase()) && (filter === 'all' || (filter === 'ase' ? /\.(ase|aseprite)$/i.test(file.path) : file.mime === (filter === 'svg' ? 'image/svg+xml' : `image/${filter}`))));
  React.useEffect(() => { const element = listRef.current; if (!element) return; const observer = new ResizeObserver(() => setListHeight(element.clientHeight)); observer.observe(element); return () => observer.disconnect(); }, []);
  const startRow = Math.max(0, Math.floor(scrollTop / 60) - 3), windowFiles = visible.slice(startRow, startRow + Math.ceil(listHeight / 60) + 6);
  return <main data-testid="asset-studio" className={`studio2d${dark ? " dark" : ""}`} data-side={activeSide} onKeyDownCapture={event => { if (spriteOpen) return; if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 's') { event.preventDefault(); event.stopPropagation(); void save(event.shiftKey); } }}>
    <header className="studio2d-top"><strong>2D Asset Studio</strong><button disabled={busy} onClick={() => { setSpriteCandidate(undefined); setSpriteOpen(true); }}>Sprite actions</button><button onClick={() => void bridge.call('host.catalogue.open', {target:'catalogue'}).catch(report)}>Game Assets</button><button onClick={() => listRef.current?.parentElement?.querySelector('input')?.focus()}>Resources</button><button disabled={busy || !canWrite} onClick={() => void (async () => { const size = await dialogs.prompt('New canvas size: width × height (1–4096)', '256 × 256'); if (!size) return; const match = /^(\d+)\s*[x×,]\s*(\d+)$/.exec(size.trim()); if (!match) throw new Error('Enter width × height, for example 256 × 256.'); await makeNew(await blankDocument(Number(match[1]), Number(match[2]))); })().catch(report)}>New</button><button disabled={busy || !canWrite} onClick={() => editor.current?.example()}>Example</button><button disabled={busy || !doc?.data} onClick={() => editor.current?.workflow()}>Workflow</button><span className="studio2d-path" title={workspace}>{workspace || (scanPhase === 'failed' ? (serviceFailed ? 'Service unavailable' : 'Resource scan failed') : 'Connecting…')}</span><button onClick={() => setActiveSide(activeSide === 'tools' ? '' : 'tools')}>AI & History</button></header>
    {scanError && <div className="studio2d-alert" role="alert">{scanError}<button onClick={() => void refresh(true)}>Retry resource scan</button></div>}
    {error && <div className="studio2d-alert" role="alert">{error}<button aria-label="Dismiss error" onClick={() => setError('')}>×</button></div>}
    {conflict && <div className="studio2d-alert" role="alert">The source changed outside Studio. Your draft is preserved.<button disabled={busy} onClick={() => { if (doc) void dialogs.confirm('Discard the local draft and reload the source?').then(ok => { if (ok) void openResource(doc, true); }); }}>Reload source</button><button disabled={busy || !canWrite} onClick={() => void save(true)}>Save as…</button></div>}
    <div className="studio2d-body"><aside className="studio2d-resources"><div className="studio2d-panelhead"><b>Assets</b><button aria-label="Refresh resources" onClick={() => void refresh()}>↻</button></div><input aria-label="Search resources" placeholder="Search files…" value={query} onChange={event => setQuery(event.target.value)} /><select aria-label="Resource format" value={filter} onChange={event => setFilter(event.target.value)}>{['all', 'png', 'jpeg', 'webp', 'gif', 'ase', 'svg', 'bmp', 'tiff', 'avif'].map(value => <option key={value}>{value}</option>)}</select>
      <p className="studio2d-scan-status" role="status">{scanPhase === 'loading' ? `Scanning… ${files.length} found` : scanPhase === 'failed' ? 'Scan unavailable' : `${files.length} resources`}</p>
      {scanWarnings.length > 0 && <details><summary>Some directories could not be read ({scanWarnings.length})</summary>{scanWarnings.map((warning, i) => <p key={i}>{warning}</p>)}</details>}
      <div ref={listRef} className="studio2d-filelist" role="listbox" aria-label="2D resources" onScroll={event => setScrollTop(event.currentTarget.scrollTop)}><div style={{ height: startRow * 60 }} />{windowFiles.map(file => <button role="option" aria-selected={doc?.path === file.path} title={file.path} key={file.path} disabled={busy} onClick={() => void openResource(file)}><span className="studio2d-thumb">{thumbnails.current.get(`${file.path}:${file.mtime}`) ? <img src={thumbnails.current.get(`${file.path}:${file.mtime}`)} alt="" /> : '▧'}</span><span><b>{file.path.split('/').at(-1)}</b><small>{file.path.includes('/') ? file.path.slice(0, file.path.lastIndexOf('/')) : './'} · {humanSize(file.size)}</small></span></button>)}<div style={{ height: Math.max(0, visible.length - startRow - windowFiles.length) * 60 }} /></div>
      {scanPhase === 'ready' && !visible.length && <p>{query || filter !== 'all' ? 'No resources match this search.' : 'No supported 2D resources in this workspace.'}</p>}
      <button disabled={busy} onClick={() => void get(bridge, { kind: 'legacy' }).then(async result => { if (result.empty) { setStatus('No legacy Pixel Studio draft'); return; } await makeNew(result.bytes, `${result.name}.aseprite`); }).catch(report)}>Recover Pixel Studio draft</button>
    </aside><section className="studio2d-center"><div className="studio2d-savebar"><span title={doc?.path}>{doc?.path ?? 'No resource selected'}{doc?.changed ? ' ●' : ''}</span><button disabled={busy || !doc?.data} onClick={() => editor.current?.undo()}>Undo</button><button disabled={busy || !doc?.data} onClick={() => editor.current?.redo()}>Redo</button><button disabled={busy || !canWrite || !doc?.data || !doc} onClick={() => void save()}>Save</button><button disabled={busy || !canWrite || !doc?.data || !doc} onClick={() => void save(true)}>Save as…</button><button disabled={busy || !doc || !doc.data} onClick={() => void editor.current.snapshot().then((snapshot: any) => saveDownload(snapshot.data, doc!.path.replace(/\.[^.]+$/, '') + '.aseprite', 'application/octet-stream')).catch(report)}>Export .aseprite</button></div>
      {doc && !doc.data ? <div className="studio2d-preview">{doc.preview && <img src={doc.preview} alt={doc.path} />}<p>{doc.reason ?? 'Create an editable copy to modify this resource.'}</p>{doc.previewable && <button disabled={!canWrite || busy} onClick={() => void editingCopy()}>Create editing copy…</button>}</div> : doc ? <PixelEditor key={doc.generation} embedded editorRef={editor} initialDocument={doc.data} initialName={doc.path} initialDemo={false} readOnly={!canWrite || busy || spriteOpen} onChange={change => onChange(doc, change)} onAsk={canWrite ? request => generate(request.prompt, 'agent', request.image) : undefined} onDownload={file => saveDownload(decode(file.data), file.name, file.mimeType)} /> : <div className="studio2d-empty"><span>▧</span><h1>{scanPhase === 'failed' ? (serviceFailed ? 'Resource service unavailable' : 'Resource scan failed') : scanPhase === 'loading' ? 'Loading workspace resources…' : 'Your 2D assets, ready to edit'}</h1><p>{scanPhase === 'failed' ? 'Retry the resource scan to reconnect.' : 'Select a resource on the left, or create an image with AI.'}</p></div>}
    </section><aside className="studio2d-tools"><h2>AI & versions</h2><label>Action<select aria-label="Generation mode" value={mode} onChange={event => setMode(event.target.value)}><option value="edit">Modify current image / selection</option><option value="create">Generate new asset</option><option value="animation">Generate animation</option></select></label><label>Run with<select value={provider} onChange={event => setProvider(event.target.value)}><option value="api">Image provider</option><option value="native">Native Codex · ChatGPT limits</option><option value="agent">Session Agent</option></select></label><textarea aria-label="AI prompt" placeholder="Describe the change…" rows={4} value={prompt} onChange={event => setPrompt(event.target.value)} /><label>Style<select value={style} onChange={event => setStyle(event.target.value)}><option value="hd">Original resolution / HD</option><option value="pixel">Pixel art</option></select></label>
      {mode === 'create' && <label>Asset type<select value={assetType} onChange={event => setAssetType(event.target.value)}>{['character', 'prop', 'tileset', 'environment', 'ui'].map(value => <option key={value}>{value}</option>)}</select></label>}
      {mode === 'animation' && <div className="studio2d-animation"><label>Frames<select value={frames} onChange={event => setFrames(Number(event.target.value))}>{[4, 6, 8, 10, 12, 16].map(value => <option key={value}>{value}</option>)}</select></label><label>FPS<input type="number" min={1} max={60} value={fps} onChange={event => setFps(Number(event.target.value))} /></label><label>Action<select value={action} onChange={event => setAction(event.target.value)}>{['idle', 'walk', 'run', 'jump', 'attack', 'hit', 'fall'].map(value => <option key={value}>{value}</option>)}</select></label><label>Direction<select value={direction} onChange={event => setDirection(event.target.value)}>{['front', 'back', 'left', 'right'].map(value => <option key={value}>{value}</option>)}</select></label></div>}
      {provider === 'native' && <section className="studio2d-native" aria-label="Native Codex images"><p>{NATIVE_USAGE}</p><p>One static PNG · macOS / Linux · 16 retained requests per workspace. Reopening resumes result downloads; interrupted generations are never replayed. Discard removes only Cadre’s retained copy; native Codex originals remain in its own storage.</p><button disabled={!canWrite || nativeChecking} onClick={() => void checkNative()}>{nativeChecking ? 'Checking native Codex…' : 'Check native Codex'}</button><span role="status">{nativeReady?.ready ? `Available · ${nativeReady.plan ?? 'ChatGPT'}` : 'Availability not checked'}</span><label>Reference for new image<select aria-label="Native image reference" value={nativeReference} onChange={e => setNativeReference(e.target.value)}><option value="">None</option>{nativeJobs.filter(j => j.status === 'completed').map(j => <option key={j.id} value={j.id}>{j.prompt.slice(0,60)}</option>)}</select></label><h3>Retained native requests</h3>{nativeJobs.map(job => <article key={job.id}><strong>{job.prompt.slice(0,100)}</strong><p>{job.status}{job.result ? ` · ${job.result.width} × ${job.result.height} · ${humanSize(job.result.bytes)}` : ''}</p>{job.error && <p role="alert">{job.error}</p>}{job.status === 'completed' && <button onClick={() => void openNative(job).catch(report)}>Review retained image</button>}{job.status === 'running' ? <button disabled={!canWrite} onClick={() => void call(bridge,'nativeImages.cancel',{id:job.id}).then(refreshNative).catch(report)}>Cancel native request</button> : <button disabled={!canWrite} onClick={() => void dialogs.confirm('Discard Cadre’s retained native result? Native Codex originals and copies already placed in the project are kept.').then(async ok => {if(ok){await call(bridge,'nativeImages.discard',{id:job.id});discardedNative.current.add(job.id);setCandidates(previous => previous.map(candidate => candidate.nativeId === job.id ? {...candidate,nativeId:undefined} : candidate));if(nativeReference === job.id)setNativeReference('');await refreshNative();}}).catch(report)}>Discard retained request</button>}</article>)}</section>}
      {provider === 'api' && providerReady && <ProviderPanel ready={providerReady} paid={paidProvider} check={keyCheck} checking={checkingKey} canCheck={Boolean(canWrite)} model={model} onModel={setModel} onCheck={() => void checkKey()} quote={quote} />}
      <button className="studio2d-primary" disabled={!canWrite || busy || Boolean(operation) || !prompt.trim()} onClick={() => void generate()}>Create candidate</button>{operation && <div role="status">{operation.type === 'agent' ? 'Waiting for Agent output…' : 'Generating…'}<button onClick={() => { if (operation.type === 'native') void call(bridge, 'nativeImages.cancel', {id:operation.id}).then(refreshNative).catch(report); if (operation.type === 'api') void call(bridge, 'cancelOperation', { projectId: operation.projectId, operationId: operation.id }).catch(report); setOperation(undefined); }}>Cancel</button></div>}
      <h3>Candidates</h3>{candidates.length === 0 && <p>AI results appear here before you accept them.</p>}{candidates.map(candidate => <article key={candidate.id} className="studio2d-candidate"><img src={candidate.url} alt="AI candidate" /><small>{candidate.name}</small><div><button disabled={busy || !canWrite} onClick={() => void accept(candidate)}>Accept</button><button disabled={busy || !canWrite} onClick={() => void accept(candidate, true)}>Open as new</button><button onClick={() => setCandidates(previous => previous.filter(item => item.id !== candidate.id))}>Discard</button></div>{candidate.animation && <button disabled={busy || !canWrite} onClick={() => { setSpriteCandidate({ id: candidate.id, bytes: candidate.bytes, name: candidate.name, columns: candidate.animation.columns, rows: candidate.animation.rows, count: candidate.animation.frameCount, fps: candidate.animation.fps }); setSpriteOpen(true); }}>Prepare sprite action</button>}{candidate.nativeId && <div><button disabled={!canWrite} onClick={() => {setProvider('native');setNativeReference(candidate.nativeId!);setMode('create');}}>Use as next reference</button><button disabled={!canWrite} onClick={() => void placeNative(candidate,'reference').catch(report)}>Place as reference</button><button disabled={!canWrite} onClick={() => void placeNative(candidate,'asset').catch(report)}>Import into Game Assets</button></div>}{candidate.projectId && <button onClick={() => void exportGenerated(candidate)}>Export candidate</button>}</article>)}
      <h3>History</h3>{history.map(item => <button className="studio2d-history" disabled={busy} key={item.id} onClick={() => void (async () => { if (!doc) return; const original = doc; const bytes = await download(bridge, await call(bridge, 'document.download', { path: doc.path, revisionId: item.id })); if (current.current?.version !== original.version) return; const next = { ...original, data: bytes, changed: true, version: ++sequence.current, generation: ++generation.current }; update(next); await persistReplacement(next); setStatus('Historical version restored · save to update source'); })().catch(report)}>{item.preview && <RevisionPreview bridge={bridge} path={doc!.path} id={item.id} />}{item.label}<small>{new Date(item.createdAt).toLocaleString()}</small></button>)}
      {moreHistory && <button onClick={() => doc && void loadHistory(doc.path, true).catch(report)}>More history</button>}<h3>Existing projects</h3><select aria-label="Existing projects" value={projectId} onChange={event => { setProjectId(event.target.value); if (event.target.value) void call(bridge, 'getProject', { projectId: event.target.value }).then(async result => { const project = result.project ?? result; const added: Candidate[] = []; for (const version of Object.values(project.versions) as any[]) { const bytes = await download(bridge, await call(bridge, 'downloadToken', { projectId: project.id, versionId: version.id })); added.push({ id: randomId(), path: '', version: -1, generation: -1, frame: 0, bytes, url: '', name: version.prompt ?? version.id, projectId: project.id, versionId: version.id, animation: version.kind === 'spritesheet' ? version.spec : undefined }); } setCandidates(added.map(item => ({ ...item, url: blobUrl(item.bytes) }))); }).catch(report); }}><option value="">Choose a project…</option>{projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}</select>
      <label>Generated export<select value={exportFormat} onChange={event => setExportFormat(event.target.value)}>{['spritesheet', 'frames', 'gif', 'webp', 'godot', 'godot-pack'].map(value => <option key={value}>{value}</option>)}</select></label><label>JPEG background<select value={background} onChange={event => setBackground(event.target.value)}><option value="">Require opaque pixels</option><option value="#ffffff">White</option><option value="#000000">Black</option></select></label>
    </aside></div><footer className="studio2d-footer" role="status">{busy ? 'Working…' : status}{saveTransfer && <button onClick={() => saveTransfer.abort()}>Cancel transfer</button>}<span>{canWrite === undefined ? 'Checking permissions…' : canWrite ? 'Manual source save' : 'Read-only workspace'}</span></footer>
  {spriteOpen && <SpriteActions bridge={bridge} dialogs={dialogs} writable={Boolean(canWrite)} candidate={spriteCandidate} onClose={() => setSpriteOpen(false)} onEdit={makeNew} />}
  </main>;
}
function decode(data: string): Uint8Array { const text = atob(data); return Uint8Array.from(text, char => char.charCodeAt(0)); }
async function animationDocument(bytes: Uint8Array, spec: any): Promise<Uint8Array> {
  const { imagePixels } = await import('./pixel/document.js');
  // @ts-expect-error internal vendored document model
  const { newSprite } = await import('./pixel/editor.js');
  // @ts-expect-error internal vendored codec
  const { serializeAseprite } = await import('./pixel/ase-codec.js');
  const image = await imagePixels(bytes), width = image.width / spec.columns, height = image.height / spec.rows;
  if (!Number.isInteger(width) || !Number.isInteger(height)) throw new Error('Spritesheet dimensions do not match the frame grid.');
  const doc = newSprite(width, height, spec.frameCount);
  for (let frame = 0; frame < spec.frameCount; frame++) { const data = new Uint8ClampedArray(width * height * 4), x = frame % spec.columns * width, y = Math.floor(frame / spec.columns) * height; for (let row = 0; row < height; row++) data.set(image.data.subarray(((y + row) * image.width + x) * 4, ((y + row) * image.width + x + width) * 4), row * width * 4); doc.cels.set(`${frame}:0`, { x: 0, y: 0, w: width, h: height, data }); doc.frames[frame].duration = 1000 / spec.fps; }
  return serializeAseprite(doc);
}

function RevisionPreview({ bridge, path, id }: { bridge: CadreBridge; path: string; id: string }) {
  const [url, setUrl] = React.useState<string>();
  React.useEffect(() => {
    let active = true, preview: string | undefined;
    void call(bridge, 'document.download', { path, revisionId: id, preview: true }).then(token => download(bridge, token)).then(bytes => {
      if (!active) return;
      preview = URL.createObjectURL(new Blob([new Uint8Array(bytes)], { type: 'image/png' })); setUrl(preview);
    }).catch(() => {});
    return () => { active = false; if (preview) URL.revokeObjectURL(preview); };
  }, [path, id]);
  return url ? <img src={url} alt="Version preview" width={40} height={40} /> : null;
}

async function blankDocument(width: number, height: number): Promise<Uint8Array> {
  // @ts-expect-error internal vendored document model
  const { newSprite } = await import('./pixel/editor.js');
  // @ts-expect-error internal vendored codec
  const { serializeAseprite } = await import('./pixel/ase-codec.js');
  return serializeAseprite(newSprite(width, height));
}

type ModelInfo = { id: string; name: string; version: string | null; positioning: string; usd: { low: number; medium: number; high: number } | null; retires?: string; retired?: boolean };
type KeyCheck = { valid: boolean; reason?: string; message?: string; guidance?: string[]; models: ModelInfo[]; configuredModel: string; configuredAvailable?: boolean; prices?: { checked: string; basis: string; source: string } };
type Quote = { paid: boolean; model?: string; name?: string; quality?: string; usd: number | null; known: boolean; confirm: boolean; confirmAboveUsd: number; note?: string; prices?: { checked: string; basis: string } };
const SETTINGS_PATH = 'Plugin Store → 2D Asset Studio → Settings';
const dollars = (usd: number) => usd === 0 ? '$0' : `$${usd < 0.1 ? usd.toFixed(3) : usd.toFixed(2)}`;
function priceLine(model: ModelInfo) {
  if (!model.usd) return 'price unknown';
  return `≈${dollars(model.usd.low)} low · ${dollars(model.usd.medium)} medium · ${dollars(model.usd.high)} high per image`;
}
/** The question asked before a paid generation starts. An unknown price is said plainly, never guessed. */
function costQuestion(quote: Quote | null): string {
  if (!quote) return `Generate with the image provider?\n\nThe cost could not be estimated. The provider bills your account for every image.`;
  const head = `Generate with ${quote.name ?? quote.model}?`;
  const cost = quote.known && quote.usd !== null
    ? `Estimated cost: about ${dollars(quote.usd)} (${quote.quality} quality, ${quote.prices?.basis ?? 'per image'}). ${quote.note ?? ''}`.trim()
    : `CADRE has no price for ${quote.model}, so it cannot estimate the cost. Check your provider's price list.`;
  const dated = quote.prices ? `Prices are CADRE's estimate as of ${quote.prices.checked}, not a quote; your provider bills your account.` : '';
  const threshold = `Generations estimated at or below ${dollars(quote.confirmAboveUsd)} start without asking. Change that in ${SETTINGS_PATH}.`;
  return [head, cost, dated, threshold].filter(Boolean).join('\n\n');
}
type ProviderRow = { id: string; name: string; signIn: 'api-key' | 'none'; supported: boolean; selected: boolean; configured: boolean; message?: string; guidance?: string[] };
/**
 * One provider's sign-in, as far as it is known: a saved key is only "works" or "not working" once
 * the key check has answered for it, and a provider that is not in use is never claimed to work.
 */
function signInState(row: ProviderRow, check: KeyCheck | undefined, checking: boolean): { text: string; state: 'ok' | 'problem' | 'idle' | 'off' } {
  if (row.signIn === 'none') return { text: row.selected ? 'In use · no sign-in needed, free' : 'No sign-in needed, free', state: row.selected ? 'ok' : 'idle' };
  if (!row.supported) return { text: row.message ?? 'Not supported yet', state: 'off' };
  if (!row.configured) return { text: 'Not set up · no API key saved', state: row.selected ? 'problem' : 'idle' };
  if (!row.selected) return { text: 'API key saved · not in use, so not checked', state: 'idle' };
  if (checking) return { text: 'API key saved · checking…', state: 'idle' };
  if (!check) return { text: 'API key saved · not checked yet', state: 'idle' };
  if (!check.valid) return { text: `API key saved · not working: ${check.message ?? 'refused'}`, state: 'problem' };
  return check.reason === 'no-image-models' ? { text: 'Signed in with API key · no image models for it', state: 'problem' } : { text: 'Signed in with API key · key works', state: 'ok' };
}
function SignInStatus({ rows, check, checking }: { rows: ProviderRow[]; check?: KeyCheck; checking: boolean }) {
  return <div className="studio2d-signin"><b>Sign-in status</b><ul aria-label="Sign-in status">{rows.map(row => {
    const status = signInState(row, check, checking);
    return <li key={row.id} data-provider={row.id} data-state={status.state}><span>{row.name}{row.selected ? ' (selected)' : ''}</span><span>{status.text}</span></li>;
  })}</ul></div>;
}
/** The plain answer to "can it use the account I am logged in to on 即梦's website?": no, and the official route. */
function WebsiteLogin({ row }: { row?: ProviderRow }) {
  if (!row?.guidance?.length) return null;
  return <details className="studio2d-weblogin"><summary>Can I use my 即梦 (Jimeng) website login?</summary>
    <p><b>No.</b> Why, and the official route instead:</p>
    <ol>{row.guidance.map(line => <li key={line}>{line}</li>)}</ol></details>;
}
function ProviderPanel({ ready, paid, check, checking, canCheck, model, onModel, onCheck, quote }: { ready: any; paid: boolean; check?: KeyCheck; checking: boolean; canCheck: boolean; model: string; onModel(id: string): void; onCheck(): void; quote?: Quote | null }) {
  const rows: ProviderRow[] = Array.isArray(ready?.providers) ? ready.providers : [];
  const signIn = rows.length > 0 && <SignInStatus rows={rows} check={paid ? check : undefined} checking={paid && checking} />;
  const website = <WebsiteLogin row={rows.find(row => row.id === 'jimeng')} />;
  if (!paid) return <section className="studio2d-provider" aria-label="Image provider setup">
    <div className="studio2d-provider-head"><span role="status" data-state="ok">Built-in placeholder · free, no key needed</span></div>
    <p><small>It draws a placeholder sprite, not an AI image. To generate real images, choose a provider in {SETTINGS_PATH}.</small></p>
    {signIn}{website}
  </section>;
  const selected = check?.models.find(item => item.id === model);
  const problem: { message?: string; guidance?: string[] } | undefined = check && !check.valid ? check : !ready?.ready ? { message: ready?.message ?? 'No API key is set.', guidance: ready?.guidance ?? [] } : check?.reason === 'no-image-models' ? check : undefined;
  const state = checking ? 'Checking key…' : !ready?.ready ? 'No API key set' : !check ? 'Key not checked yet' : check.valid ? `Key works · ${check.models.length} image model${check.models.length === 1 ? '' : 's'} available` : 'Key problem';
  return <section className="studio2d-provider" aria-label="Image provider setup">
    <div className="studio2d-provider-head"><span role="status" data-state={check?.valid ? 'ok' : problem ? 'problem' : 'idle'}>{state}</span><button disabled={checking || !canCheck} onClick={onCheck}>Check key</button></div>
    {problem && <div className="studio2d-provider-problem" role="alert"><b>{problem.message}</b>{(problem.guidance?.length ?? 0) > 0 && <ol>{problem.guidance!.map((line: string) => <li key={line}>{line}</li>)}</ol>}</div>}
    {check?.valid && check.models.length > 0 && <label>Image model<select aria-label="Image model" value={model} onChange={event => onModel(event.target.value)}>{check.models.map((item, index) => <option key={item.id} value={item.id}>{item.name}{item.version ? ` · v${item.version}` : ''}{index === 0 ? ' · best available' : ''}{item.retired ? ' · retired' : ''}</option>)}</select></label>}
    {selected && <p className="studio2d-model-facts">{selected.positioning} {priceLine(selected)}.{selected.retires ? ` ${selected.retired ? 'Retired' : 'Retires'} ${selected.retires}.` : ''}</p>}
    {check?.valid && check.configuredAvailable === false && model !== check.configuredModel && <p>Your default model, {check.configuredModel}, is not offered to this key; {model} is selected instead.</p>}
    {quote?.paid && <p className="studio2d-estimate" aria-label="Estimated cost">{quote.known && quote.usd !== null ? <>Estimated cost: <b>about {dollars(quote.usd)}</b> per candidate ({quote.quality} quality). </> : <>Estimated cost: <b>unknown</b> for {quote.model}. </>}{quote.confirm ? 'You will be asked before it starts.' : `Starts without asking (at or below ${dollars(quote.confirmAboveUsd)}).`}</p>}
    {check?.prices && <p><small>Prices: {check.prices.basis}; {check.prices.source}. Check your provider's price list before large batches.</small></p>}
    <details><summary>What do I need?</summary><ol>
      <li>Image generation is billed by an image provider such as OpenAI, to your own account. CADRE does not charge for it.</li>
      <li>Create a key at platform.openai.com → API keys and add billing credit there.</li>
      <li>Paste the key into {SETTINGS_PATH} → API key and save. It stays on this machine and is never shown again.</li>
      <li>Press Check key. If it fails, the reason and what to do appear here.</li>
      <li>OpenRouter, a service that resells many AI models under one key, is not supported here yet.</li>
      <li>A website login, such as being logged in to 即梦 (Jimeng), cannot be used; see below.</li>
    </ol></details>
    {signIn}{website}
  </section>;
}
