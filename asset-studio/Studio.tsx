import * as React from 'react';
import { CadreBridge, randomId, type Dialogs } from '@cadre/plugin-frame-runtime';
import { PixelEditor } from './pixel/cadre.jsx';
import { imageDocument, isAnimated } from './pixel/document.js';
import { call, checked, put, get, download, source } from './transport.js';
import './studio.css';

type Resource = { path: string; mime: string; size?: number; mtime?: number };
type Document = Resource & { fingerprint: string | null; data?: Uint8Array; preview?: string; animated?: boolean; changed: boolean; version: number; generation: number };
type Candidate = { id: string; path: string; version: number; generation: number; bytes: Uint8Array; url: string; name: string; selection?: any; frame: number; animation?: any; projectId?: string; versionId?: string; create?: boolean };
const mimeFor = (path: string) => /\.(ase|aseprite)$/i.test(path) ? 'application/octet-stream' : /\.jpe?g$/i.test(path) ? 'image/jpeg' : /\.webp$/i.test(path) ? 'image/webp' : 'image/png';
const humanSize = (n = 0) => n > 1048576 ? `${(n / 1048576).toFixed(1)} MiB` : `${Math.ceil(n / 1024)} KiB`;
export function Studio({ bridge, dialogs }: { bridge: CadreBridge; dialogs: Dialogs }) {
  const [files, setFiles] = React.useState<Resource[]>([]), [workspace, setWorkspace] = React.useState(''), [canWrite, setCanWrite] = React.useState(false);
  const [saveTransfer, setSaveTransfer] = React.useState<AbortController>();
  const [dark, setDark] = React.useState(false);
  const [query, setQuery] = React.useState(''), [filter, setFilter] = React.useState('all'), [truncated, setTruncated] = React.useState(false);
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
  const thumbnails = React.useRef(new Map<string, string>()), urls = React.useRef(new Set<string>()), [thumbTick, setThumbTick] = React.useState(0);
  const paneVisible = React.useRef(true);
  const mounted = React.useRef(true), reading = React.useRef(false), scanning = React.useRef(false), loading = React.useRef(false), saveTail = React.useRef(Promise.resolve()), generation = React.useRef(0);
  const blobUrl = (bytes: Uint8Array, mime = 'image/png') => { const url = URL.createObjectURL(new Blob([new Uint8Array(bytes)], { type: mime })); urls.current.add(url); return url; };
  function update(next: Document) { current.current = next; setDoc(next); }
  const report = (e: unknown) => { if (mounted.current) setError(e instanceof Error ? e.message : String(e)); };
  async function refresh() {
    if (scanning.current || document.hidden || !paneVisible.current) return; scanning.current = true;
    try { const appearance = await call(bridge, 'host.appearance'); if (mounted.current) setDark(appearance.dark); const result = await call(bridge, 'resource.list'); if (!mounted.current) return; setFiles(result.files); setWorkspace(result.workspace); setCanWrite(result.canWrite); setTruncated(result.truncated); if (!current.current) setStatus('Workspace ready'); }
    catch (e) { report(e); } finally { scanning.current = false; }
  }
  async function loadHistory(path: string, more = false) { const result = await call(bridge, 'document.history', { path, offset: more ? history.length : 0 }); if (current.current?.path === path) { setHistory(previous => more ? [...previous, ...result.revisions] : result.revisions); setMoreHistory(Boolean(result.hasMore)); } }
  async function openResource(resource: Resource, force = false) {
    if (busy || loading.current) return;
    loading.current = true; const ticket = ++generation.current; setBusy(true); setError('');
    try {
      await saveTail.current;
      const file = await source(bridge, resource.path);
      let saved: any = force ? { empty: true } : await get(bridge, { kind: 'draft', path: file.path, workspace });
      if (!saved.empty && !saved.changed && saved.fingerprint !== file.fingerprint) saved = { empty: true };
      if (saved.empty) {
        const versions = await call(bridge, 'document.history', { path: file.path, fingerprint: file.fingerprint });
        const revision = versions.match;
        if (revision) saved = { bytes: await download(bridge, await call(bridge, 'document.download', { path: file.path, revisionId: revision.id })), fingerprint: file.fingerprint, changed: false };
      }
      const animated = isAnimated(file.bytes, file.mime);
      let data = saved.empty ? undefined : saved.bytes;
      if (saved.empty && !animated) { try { data = await imageDocument(file.bytes, file.mime); } catch (e) { if (file.mime === 'application/octet-stream') throw e; report(e); } }
      if (!mounted.current || ticket !== generation.current) return;
      const next: Document = { ...resource, fingerprint: saved.empty ? file.fingerprint : saved.fingerprint, data, animated, preview: !data ? blobUrl(file.bytes, file.mime) : undefined, changed: !saved.empty && saved.changed, version: ++sequence.current, generation: ticket };
      if (force) await persistReplacement(next);
      update(next); setActiveSide(''); setConflict(!saved.empty && saved.changed && saved.fingerprint !== file.fingerprint); setStatus(next.changed ? 'Recovered draft · source has unsaved changes' : 'Source loaded');
      await loadHistory(resource.path);
    } catch (e) { report(e); } finally { loading.current = false; setBusy(false); }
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
      if (!/\.(png|jpe?g|webp|ase|aseprite)$/i.test(path)) throw new Error('Choose a PNG, JPEG, WebP or Aseprite filename.');
      const snapshot = await editor.current.snapshot(mimeFor(path) === 'application/octet-stream' ? 'image/png' : mimeFor(path), background || undefined);
      await saveTail.current.catch(() => {});
      const native = await put(bridge, snapshot.data, { kind: 'stage' }, controller.signal);
      const revision = await call(bridge, 'document.save', { path, stagedPath: native.stagedPath, sourceFingerprint: original.fingerprint, label: 'Saved edit' });
      const output = await put(bridge, mimeFor(path) === 'application/octet-stream' ? snapshot.data : snapshot.image, { kind: 'stage' }, controller.signal);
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
  async function generate(forcedPrompt?: string, forcedProvider?: string, requestImage?: { data: string }) {
    const live = current.current, text = forcedPrompt ?? prompt; if (!text.trim() || !canWrite || operation || busy) return;
    setBusy(true); setError('');
    try {
      const snapshot = editor.current?.ready ? await editor.current.snapshot() : undefined;
      const origin = { path: live?.path ?? 'new.png', version: live?.version ?? -1, generation: live?.generation ?? -1, selection: mode === 'edit' ? snapshot?.selection : undefined, create: mode === 'create', frame: snapshot?.frame ?? 0 };
      if ((forcedProvider ?? provider) === 'agent') {
        const staged = requestImage || snapshot ? await put(bridge, requestImage ? decode(requestImage.data) : snapshot.image, { kind: 'stage' }) : undefined;
        const output = `cadre-2d-candidate-${randomId()}.png`;
        const result = await call(bridge, 'host.sendAgent', { text: `2D Asset Studio request: ${text}\n${staged ? `Reference PNG: ${staged.stagedPath}\n` : ''}${origin.selection ? `Selection in source pixels: ${JSON.stringify(origin.selection)}. Return a PNG exactly ${origin.selection.width} x ${origin.selection.height} pixels.\n` : snapshot ? `Return a PNG exactly ${snapshot.width} x ${snapshot.height} pixels.\n` : ''}Write the candidate PNG to ${output} in the current workspace. Preserve the original resource. The user will review and accept the candidate in Studio.` });
        if (!result.sent) throw new Error('The session could not accept the request.'); setOperation({ type: 'agent', output, origin }); return;
      }
      const id = await ensureProject(); let versionId: string | undefined;
      if (mode !== 'create') {
        if (!snapshot) throw new Error('Open an editable resource first.');
        const image = origin.selection ? decode(editor.current.selectionImage().split(',')[1]) : snapshot.image;
        const uploaded = await put(bridge, image, { kind: 'stage' });
        const project = await call(bridge, 'importPath', { projectId: id, path: uploaded.stagedPath, label: origin.path });
        versionId = project.operations.find((op: any) => op.kind === 'import')?.resultVersionId;
        if (!versionId) throw new Error('The source image was not imported.');
      }
      const animation = { style, frameCount: frames, columns: frames, rows: 1, fps, loop: true, action, direction, keyframeControl: false, whitespace: 0, centered: true, backgroundRemoval: 'none' };
      const result = mode === 'create' ? await call(bridge, 'createAsset', { projectId: id, prompt: text, spec: { style, assetType, transparent: true } })
        : mode === 'animation' ? await call(bridge, 'startOperation', { projectId: id, sourceVersionId: versionId, prompt: text, spec: animation, mode: 'generate' })
        : await call(bridge, 'editAsset', { projectId: id, versionId, prompt: text, spec: { style, speed: 'standard', backgroundRemoval: 'none' } });
      setOperation({ type: 'api', id: result.id, projectId: id, origin, ...(mode === 'animation' ? { animation } : {}) });
    } catch (e) { report(e); } finally { setBusy(false); }
  }
  async function pollOperation(op: any) {
    try {
      let bytes: Uint8Array, versionId: string | undefined;
      if (op.type === 'agent') {
        try { bytes = (await source(bridge, op.output)).bytes; } catch (error) { if ((error as any)?.code === 'ENOENT') return; throw error; }
      } else {
        const result = await call(bridge, 'getOperation', { projectId: op.projectId, operationId: op.id });
        if (['queued', 'running'].includes(result.status)) return;
        if (result.status !== 'completed') throw new Error(result.error?.message ?? `Generation ${result.status}`);
        versionId = result.resultVersionId; bytes = await download(bridge, await call(bridge, 'downloadToken', { projectId: op.projectId, versionId }));
      }
      if (!mounted.current || operationRef.current !== op) return;
      setCandidates(previous => [...previous, { ...op.origin, id: randomId(), bytes, url: blobUrl(bytes), name: op.type === 'agent' ? op.output : 'Generated candidate', projectId: op.projectId, versionId, animation: op.animation }]); setOperation(undefined); setStatus('Candidate ready for review');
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
  React.useEffect(() => { void refresh(); void call(bridge, 'listProjects').then(setProjects).catch(report); void call(bridge, 'readiness').then(setProviderReady).catch(report);
    return () => { mounted.current = false; ++generation.current; for (const url of urls.current) URL.revokeObjectURL(url); };
  }, []);
  React.useEffect(() => {
    if (!workspace || current.current || loading.current) return;
    void (async () => {
      const latest = await get(bridge, { kind: 'latest', workspace });
      if (!mounted.current || current.current) return;
      if (latest.empty) { const resource = files.find(item => item.path === latest.path) ?? files[0]; if (resource) await openResource(resource); return; }
      const next: Document = { path: latest.path, mime: mimeFor(latest.path), fingerprint: latest.fingerprint, data: latest.bytes, changed: latest.changed, version: ++sequence.current, generation: ++generation.current };
      update(next); setStatus('Recovered last edited resource'); await loadHistory(next.path);
    })().catch(report);
  }, [workspace]);
  React.useEffect(() => {
    const focus = () => { void refresh(); void checkSource(); };
    const observer = new IntersectionObserver(([entry]) => { const wasVisible = paneVisible.current; paneVisible.current = Boolean(entry?.isIntersecting); if (paneVisible.current && !wasVisible) focus(); });
    observer.observe(document.documentElement);
    const timer = setInterval(() => void refresh(), 5000);
    window.addEventListener('focus', focus); document.addEventListener('visibilitychange', focus);
    return () => { observer.disconnect(); clearInterval(timer); window.removeEventListener('focus', focus); document.removeEventListener('visibilitychange', focus); };
  }, [workspace, busy]);
  React.useEffect(() => { const timer = setInterval(() => void checkSource(), 2000); return () => clearInterval(timer); }, [busy, workspace]);
  React.useEffect(() => { if (!operation) return; let active = true, pending = false; const tick = async () => { if (!active || pending || document.hidden || !paneVisible.current) return; pending = true; try { await pollOperation(operation); } finally { pending = false; } }; const timer = setInterval(() => void tick(), 2000); return () => { active = false; clearInterval(timer); }; }, [operation]);
  React.useEffect(() => { let active = true; void (async () => { for (const file of files.filter(f => f.mime !== 'application/octet-stream' && (f.size ?? 0) < 2 * 1024 * 1024).slice(0, 24)) { const key = `${file.path}:${file.mtime}`; if (!active || thumbnails.current.has(key)) continue; try { const result = await source(bridge, file.path); if (!active) return; thumbnails.current.set(key, blobUrl(result.bytes, file.mime)); setThumbTick(n => n + 1); } catch { /* A removed thumbnail does not hide the resource. */ } } })(); return () => { active = false; }; }, [files.map(f => `${f.path}:${f.mtime}`).join('|')]);
  React.useEffect(() => {
    const valid = new Set(files.filter(f => f.mime !== 'application/octet-stream' && (f.size ?? 0) < 2 * 1024 * 1024).slice(0, 24).map(f => `${f.path}:${f.mtime}`));
    for (const key of thumbnails.current.keys()) if (!valid.has(key)) thumbnails.current.delete(key);
    const retained = new Set([...thumbnails.current.values(), ...candidates.map(item => item.url), doc?.preview]);
    for (const url of urls.current) if (!retained.has(url)) { URL.revokeObjectURL(url); urls.current.delete(url); }
  }, [files, candidates, doc?.preview, thumbTick]);
  const visible = files.filter(file => file.path.toLowerCase().includes(query.toLowerCase()) && (filter === 'all' || (filter === 'ase' ? /\.(ase|aseprite)$/i.test(file.path) : file.mime === `image/${filter}`)));
  return <main data-testid="asset-studio" className={`studio2d${dark ? " dark" : ""}`} data-side={activeSide} onKeyDownCapture={event => { if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 's') { event.preventDefault(); event.stopPropagation(); void save(event.shiftKey); } }}>
    <header className="studio2d-top"><strong>2D Asset Studio</strong><button onClick={() => setActiveSide(activeSide === 'resources' ? '' : 'resources')}>Resources</button><button disabled={busy || !canWrite} onClick={() => void (async () => { const size = await dialogs.prompt('New canvas size: width × height (1–4096)', '256 × 256'); if (!size) return; const match = /^(\d+)\s*[x×,]\s*(\d+)$/.exec(size.trim()); if (!match) throw new Error('Enter width × height, for example 256 × 256.'); await makeNew(await blankDocument(Number(match[1]), Number(match[2]))); })().catch(report)}>New</button><button disabled={busy || !canWrite} onClick={() => editor.current?.example()}>Example</button><button disabled={busy || !doc?.data} onClick={() => editor.current?.workflow()}>Workflow</button><span className="studio2d-path" title={workspace}>{workspace || 'Connecting…'}</span><button onClick={() => setActiveSide(activeSide === 'tools' ? '' : 'tools')}>AI & History</button></header>
    {error && <div className="studio2d-alert" role="alert">{error}<button aria-label="Dismiss error" onClick={() => setError('')}>×</button></div>}
    {conflict && <div className="studio2d-alert" role="alert">The source changed outside Studio. Your draft is preserved.<button disabled={busy} onClick={() => { if (doc) void dialogs.confirm('Discard the local draft and reload the source?').then(ok => { if (ok) void openResource(doc, true); }); }}>Reload source</button><button disabled={busy || !canWrite} onClick={() => void save(true)}>Save as…</button></div>}
    <div className="studio2d-body"><aside className="studio2d-resources"><div className="studio2d-panelhead"><b>Workspace resources</b><button aria-label="Refresh resources" onClick={() => void refresh()}>↻</button></div><input aria-label="Search resources" placeholder="Search files…" value={query} onChange={event => setQuery(event.target.value)} /><select aria-label="Resource format" value={filter} onChange={event => setFilter(event.target.value)}>{['all', 'png', 'jpeg', 'webp', 'gif', 'ase'].map(value => <option key={value}>{value}</option>)}</select>
      {truncated && <p role="status">Scan limit reached; some files may be missing.</p>}
      <div className="studio2d-filelist" role="listbox" aria-label="2D resources">{visible.map(file => <button role="option" aria-selected={doc?.path === file.path} key={file.path} disabled={busy} onClick={() => void openResource(file)}><span className="studio2d-thumb">{thumbnails.current.get(`${file.path}:${file.mtime}`) ? <img src={thumbnails.current.get(`${file.path}:${file.mtime}`)} alt="" /> : '▧'}</span><span><b>{file.path.split('/').at(-1)}</b><small>{file.path.includes('/') ? file.path.slice(0, file.path.lastIndexOf('/')) : './'} · {humanSize(file.size)}</small></span></button>)}</div>
      {!visible.length && <p>No matching 2D resources. Add a file to this workspace or create one.</p>}
      <button disabled={busy} onClick={() => void get(bridge, { kind: 'legacy' }).then(async result => { if (result.empty) { setStatus('No legacy Pixel Studio draft'); return; } await makeNew(result.bytes, `${result.name}.aseprite`); }).catch(report)}>Recover Pixel Studio draft</button>
    </aside><section className="studio2d-center"><div className="studio2d-savebar"><span title={doc?.path}>{doc?.path ?? 'No resource selected'}{doc?.changed ? ' ●' : ''}</span><button disabled={busy || !doc?.data} onClick={() => editor.current?.undo()}>Undo</button><button disabled={busy || !doc?.data} onClick={() => editor.current?.redo()}>Redo</button><button disabled={busy || !canWrite || Boolean(doc?.preview) || !doc} onClick={() => void save()}>Save</button><button disabled={busy || !canWrite || Boolean(doc?.preview) || !doc} onClick={() => void save(true)}>Save as…</button><button disabled={busy || !doc || Boolean(doc.preview)} onClick={() => void editor.current.snapshot().then((snapshot: any) => saveDownload(snapshot.data, doc!.path.replace(/\.[^.]+$/, '') + '.aseprite', 'application/octet-stream')).catch(report)}>Export .aseprite</button></div>
      {doc?.preview ? <div className="studio2d-preview"><img src={doc.preview} alt={doc.path} />{doc.animated ? <p>Animation preview · use generation exports for animated output.</p> : <button disabled={!canWrite || busy} onClick={() => void (async () => { const image = new Image(); image.src = doc.preview!; await image.decode(); const size = Math.min(4096 / image.width, 4096 / image.height, 1); const canvas = document.createElement('canvas'); canvas.width = Math.max(1, Math.round(image.width * size)); canvas.height = Math.max(1, Math.round(image.height * size)); canvas.getContext('2d')!.drawImage(image, 0, 0, canvas.width, canvas.height); const blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve)); if (!blob) throw new Error('Could not create a smaller copy.'); await makeNew(await imageDocument(new Uint8Array(await blob.arrayBuffer()), 'image/png'), doc.path.replace(/\.[^.]+$/, '') + '-4k.png'); })().catch(report)}>Create a 4K editing copy</button>}</div> : doc ? <PixelEditor key={doc.generation} embedded editorRef={editor} initialDocument={doc.data} initialName={doc.path} initialDemo={false} readOnly={!canWrite || busy} onChange={change => onChange(doc, change)} onAsk={canWrite ? request => generate(request.prompt, 'agent', request.image) : undefined} onDownload={file => saveDownload(decode(file.data), file.name, file.mimeType)} /> : <div className="studio2d-empty"><span>▧</span><h1>Your 2D assets, ready to edit</h1><p>Select a resource on the left, or create an image with AI.</p></div>}
    </section><aside className="studio2d-tools"><h2>AI & versions</h2><label>Action<select aria-label="Generation mode" value={mode} onChange={event => setMode(event.target.value)}><option value="edit">Modify current image / selection</option><option value="create">Generate new asset</option><option value="animation">Generate animation</option></select></label><label>Run with<select value={provider} onChange={event => setProvider(event.target.value)}><option value="api">Image provider</option><option value="agent">Session Agent</option></select></label><textarea aria-label="AI prompt" placeholder="Describe the change…" rows={4} value={prompt} onChange={event => setPrompt(event.target.value)} /><label>Style<select value={style} onChange={event => setStyle(event.target.value)}><option value="hd">Original resolution / HD</option><option value="pixel">Pixel art</option></select></label>
      {mode === 'create' && <label>Asset type<select value={assetType} onChange={event => setAssetType(event.target.value)}>{['character', 'prop', 'tileset', 'environment', 'ui'].map(value => <option key={value}>{value}</option>)}</select></label>}
      {mode === 'animation' && <div className="studio2d-animation"><label>Frames<select value={frames} onChange={event => setFrames(Number(event.target.value))}>{[4, 6, 8, 10, 12, 16].map(value => <option key={value}>{value}</option>)}</select></label><label>FPS<input type="number" min={1} max={60} value={fps} onChange={event => setFps(Number(event.target.value))} /></label><label>Action<select value={action} onChange={event => setAction(event.target.value)}>{['idle', 'walk', 'run', 'jump', 'attack', 'hit', 'fall'].map(value => <option key={value}>{value}</option>)}</select></label><label>Direction<select value={direction} onChange={event => setDirection(event.target.value)}>{['front', 'back', 'left', 'right'].map(value => <option key={value}>{value}</option>)}</select></label></div>}
      {provider === 'api' && providerReady?.ready === false && <p>Configure an image provider in this machine’s plugin settings, or use Session Agent.</p>}
      <button className="studio2d-primary" disabled={!canWrite || busy || Boolean(operation) || !prompt.trim()} onClick={() => void generate()}>Create candidate</button>{operation && <div role="status">{operation.type === 'agent' ? 'Waiting for Agent output…' : 'Generating…'}<button onClick={() => { if (operation.type === 'api') void call(bridge, 'cancelOperation', { projectId: operation.projectId, operationId: operation.id }).catch(report); setOperation(undefined); }}>Cancel</button></div>}
      <h3>Candidates</h3>{candidates.length === 0 && <p>AI results appear here before you accept them.</p>}{candidates.map(candidate => <article key={candidate.id} className="studio2d-candidate"><img src={candidate.url} alt="AI candidate" /><small>{candidate.name}</small><div><button disabled={busy || !canWrite} onClick={() => void accept(candidate)}>Accept</button><button disabled={busy || !canWrite} onClick={() => void accept(candidate, true)}>Open as new</button><button onClick={() => setCandidates(previous => previous.filter(item => item.id !== candidate.id))}>Discard</button></div>{candidate.projectId && <button onClick={() => void exportGenerated(candidate)}>Export candidate</button>}</article>)}
      <h3>History</h3>{history.map(item => <button className="studio2d-history" disabled={busy} key={item.id} onClick={() => void (async () => { if (!doc) return; const original = doc; const bytes = await download(bridge, await call(bridge, 'document.download', { path: doc.path, revisionId: item.id })); if (current.current?.version !== original.version) return; const next = { ...original, data: bytes, changed: true, version: ++sequence.current, generation: ++generation.current }; update(next); await persistReplacement(next); setStatus('Historical version restored · save to update source'); })().catch(report)}>{item.preview && <RevisionPreview bridge={bridge} path={doc!.path} id={item.id} />}{item.label}<small>{new Date(item.createdAt).toLocaleString()}</small></button>)}
      {moreHistory && <button onClick={() => doc && void loadHistory(doc.path, true).catch(report)}>More history</button>}<h3>Existing projects</h3><select aria-label="Existing projects" value={projectId} onChange={event => { setProjectId(event.target.value); if (event.target.value) void call(bridge, 'getProject', { projectId: event.target.value }).then(async result => { const project = result.project ?? result; const added: Candidate[] = []; for (const version of Object.values(project.versions) as any[]) { const bytes = await download(bridge, await call(bridge, 'downloadToken', { projectId: project.id, versionId: version.id })); added.push({ id: randomId(), path: '', version: -1, generation: -1, frame: 0, bytes, url: '', name: version.prompt ?? version.id, projectId: project.id, versionId: version.id, animation: version.kind === 'spritesheet' ? version.spec : undefined }); } setCandidates(added.map(item => ({ ...item, url: blobUrl(item.bytes) }))); }).catch(report); }}><option value="">Choose a project…</option>{projects.map(project => <option key={project.id} value={project.id}>{project.name}</option>)}</select>
      <label>Generated export<select value={exportFormat} onChange={event => setExportFormat(event.target.value)}>{['spritesheet', 'frames', 'gif', 'webp', 'godot', 'godot-pack'].map(value => <option key={value}>{value}</option>)}</select></label><label>JPEG background<select value={background} onChange={event => setBackground(event.target.value)}><option value="">Require opaque pixels</option><option value="#ffffff">White</option><option value="#000000">Black</option></select></label>
    </aside></div><footer className="studio2d-footer" role="status">{busy ? 'Working…' : status}{saveTransfer && <button onClick={() => saveTransfer.abort()}>Cancel transfer</button>}<span>{canWrite ? 'Manual source save' : 'Read-only workspace'}</span></footer>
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
