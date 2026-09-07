import { inspectImage, decodeDocument, previewImage, encodeDocument } from './images.mjs';
import { cleanupStaged, historyPage, assembleStaged, listResources, boundedRead, workspacePath, resourceState, resourceFacts, resourceDownload, documentFacts, documentDownload, documentHistory, saveDocument, saveResource } from './workspace.mjs';
/**
 * The Node half of the 2D Asset Studio plugin: one long-lived child the daemon drives over a
 * length-prefixed frame on stdin/stdout (`u32 BE json_len | u32 BE blob_len | json | blob`). It
 * calls the versioned upstream package's `core` directly; the daemon has already authorised every
 * request and hands over the workspace, a write bit and, for provider calls, the credential.
 * stdout is the protocol, so anything else goes to stderr.
 */
import { createHash, randomUUID } from "node:crypto";
import { open, readFile, realpath, stat, unlink } from "node:fs/promises";
import { extname, isAbsolute, relative, resolve, sep } from "node:path";
import {
  AssetStudioError, DeterministicAnimationProvider, OpenAICompatibleAnimationProvider,
  ProjectRepository, compileAnimationPrompt, compileCreatePrompt, compileEditPrompt, exportAnimation,
  exportGodotPack, pixelateImage, removeFlatBackground, splitSpritesheet, validateAndNormalizeImage,
  validateAnimationSpec, validateCreateSpec, validateEditSpec,
} from "dsh-game-asset-studio/core";
import { STORAGE_DIR, migrateLegacyStore } from "./storage.mjs";

// Three helpers the upstream `core` entry point uses but does not export, transcribed from it.
const sha256 = (value) => createHash("sha256").update(value).digest("hex");
const animationDirection = (spec) => spec.direction ?? "front";
async function fencedWorkspacePath(workspace, input) {
  if (!input || input.includes("\0")) throw new AssetStudioError("INVALID_PATH", "A local image path is required.");
  const root = await realpath(workspace);
  const candidate = isAbsolute(input) ? resolve(input) : resolve(root, input);
  let target;
  try { target = await realpath(candidate); } catch { throw new AssetStudioError("FILE_NOT_FOUND", "The source image does not exist."); }
  const rel = relative(root, target);
  if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel)) {
    throw new AssetStudioError("PATH_OUTSIDE_WORKSPACE", "Import is restricted to images inside the current workspace.");
  }
  if (!(await stat(target)).isFile()) throw new AssetStudioError("FILE_NOT_FOUND", "The source image does not exist.");
  return target;
}

const MAX_JSON = 8 * 1024 * 1024;
const MAX_BLOB = 24 * 1024 * 1024;
const repos = new Map();
const controllers = new Map();
const pending = [];
let running = 0;
let input = Buffer.alloc(0);

const now = () => new Date().toISOString();
const versionId = () => `ver-${Date.now().toString(36)}-${randomUUID().slice(0, 8)}`;
const operationId = () => `op-${Date.now().toString(36)}-${randomUUID().slice(0, 8)}`;
const cleanName = (value) => value.replace(/[\r\n"\\/]/g, "-").replace(/[^\p{L}\p{N}._ -]/gu, "").slice(0, 120) || "asset-download";

function studioError(error) {
  return error instanceof AssetStudioError
    ? { code: error.code, message: error.message, recoverable: error.recoverable }
    : { code: error?.code ?? "INTERNAL_ERROR", message: error instanceof Error ? error.message : String(error), recoverable: false };
}

// One repository per workspace, opened once. Opening moves a store an earlier build left under
// the upstream default (`.dsh/asset-studio`) into CADRE's own directory first; a failed move is
// reported on stderr and the new location is used regardless, so a permissions problem on the
// old directory cannot take the plugin down.
function repository(workspace) {
  // Keyed by the resolved path, so two spellings of one directory share one migration and one repository.
  const key = resolve(workspace);
  let repo = repos.get(key);
  if (!repo) {
    repo = migrateLegacyStore(key)
      .catch((error) => { process.stderr.write(`asset-studio: legacy store not migrated: ${error?.message ?? error}\n`); })
      .then(() => new ProjectRepository(key, { storageDir: STORAGE_DIR }));
    repos.set(key, repo);
  }
  return repo;
}

function provider(config, secret) {
  if (config.provider === "deterministic") return new DeterministicAnimationProvider();
  return new OpenAICompatibleAnimationProvider({
    baseUrl: config.baseUrl ?? "https://api.openai.com/v1",
    model: config.model ?? "gpt-image-1",
    maxBytes: config.maxBytes ?? 20 * 1024 * 1024,
    getApiKey: async () => secret,
  });
}

function writeFrame(head, blob = Buffer.alloc(0)) {
  const json = Buffer.from(JSON.stringify(head));
  if (json.length > MAX_JSON || blob.length > MAX_BLOB) throw new Error("service reply exceeds IPC bounds");
  const header = Buffer.allocUnsafe(8);
  header.writeUInt32BE(json.length, 0); header.writeUInt32BE(blob.length, 4);
  process.stdout.write(Buffer.concat([header, json, blob]));
}

function requireWrite(request) {
  if (!request.can_write) throw new AssetStudioError("FORBIDDEN", "This call may not write here.");
}

async function importBuffer(repo, projectId, bytes, label, maxBytes) {
  const normalized = await validateAndNormalizeImage(bytes, maxBytes);
  const id = versionId(); const createdAt = now();
  return repo.addVersion(projectId, {
    id, assetId: `asset-${normalized.sha256.slice(0, 12)}`, kind: "source", file: `${id}.png`,
    mime: "image/png", width: normalized.width, height: normalized.height,
    sha256: normalized.sha256, createdAt,
  }, normalized.data, cleanName(label).replace(/\.[^.]+$/, ""), (project) => {
    project.operations.unshift({ id: operationId(), kind: "import", status: "completed", projectId,
      resultVersionId: id, createdAt, startedAt: createdAt, finishedAt: createdAt });
  });
}

function enqueue(task, maxConcurrent) {
  pending.push({ task, maxConcurrent });
  drain();
}

function drain() {
  const next = pending[0];
  if (!next || running >= next.maxConcurrent) return;
  pending.shift(); running += 1;
  void next.task().catch((error) => console.error("[asset-studio] job failed", studioError(error).code))
    .finally(() => { running -= 1; drain(); });
  drain();
}

async function beginJob(repo, projectId, operation) {
  const controller = new AbortController();
  controllers.set(operation.id, controller);
  try { await repo.mutate(projectId, (project) => { project.operations.unshift(structuredClone(operation)); }); }
  catch (error) { controllers.delete(operation.id); throw error; }
  return controller;
}

async function runJob(repo, projectId, id, controller, work) {
  try {
    const project = await repo.get(projectId);
    const queued = project.operations.find((item) => item.id === id);
    if (!queued || queued.status === "cancelled" || controller.signal.aborted) return;
    await repo.mutate(projectId, (current) => {
      const operation = current.operations.find((item) => item.id === id);
      operation.status = "running"; operation.startedAt = now();
    });
    await work(controller.signal);
  } catch (error) {
    try {
      await repo.mutate(projectId, (project) => {
        const operation = project.operations.find((item) => item.id === id);
        if (!operation || operation.status === "cancelled") return;
        operation.status = controller.signal.aborted ? "cancelled" : "failed";
        operation.error = controller.signal.aborted
          ? { code: "CANCELLED", message: "The operation was cancelled. Retry when ready.", recoverable: true }
          : studioError(error);
        operation.finishedAt = now();
      });
    } catch { /* the original failure is already the useful one */ }
  } finally { controllers.delete(id); }
}

async function createAsset(repo, request, config, secret) {
  const spec = validateCreateSpec(request.spec);
  await repo.get(request.projectId);
  const operation = { id: operationId(), kind: "create", status: "queued", projectId: request.projectId,
    prompt: request.prompt.trim(), createSpec: structuredClone(spec), createdAt: now() };
  const controller = await beginJob(repo, request.projectId, operation);
  enqueue(() => runJob(repo, request.projectId, operation.id, controller, async (signal) => {
    const compiledPrompt = compileCreatePrompt(request.prompt, spec);
    const generated = await provider(config, secret).createImage({ prompt: request.prompt, compiledPrompt, spec }, signal);
    let normalized = await validateAndNormalizeImage(generated.data, config.maxBytes);
    if (spec.style === "pixel" && spec.pixelGrid) {
      const scale = spec.pixelGrid / Math.max(normalized.width, normalized.height);
      normalized = await validateAndNormalizeImage(await pixelateImage(normalized.data,
        Math.max(1, Math.round(normalized.width * scale)), Math.max(1, Math.round(normalized.height * scale))), config.maxBytes);
    }
    const id = versionId();
    await repo.addVersion(request.projectId, {
      id, assetId: `asset-${normalized.sha256.slice(0, 12)}`, kind: "source", file: `${id}.png`, mime: "image/png",
      width: normalized.width, height: normalized.height, sha256: normalized.sha256,
      prompt: request.prompt, compiledPrompt, createdAt: now(),
    }, normalized.data, cleanName(request.prompt).slice(0, 42) || spec.assetType, (project) => {
      const op = project.operations.find((item) => item.id === operation.id);
      op.status = "completed"; op.resultVersionId = id; op.finishedAt = now();
    });
  }), config.maxConcurrent ?? 2);
  return operation;
}

async function editAsset(repo, request, config, secret) {
  const spec = validateEditSpec(request.spec);
  const project = await repo.get(request.projectId);
  const selected = project.versions[request.versionId];
  if (!selected) throw new AssetStudioError("VERSION_NOT_FOUND", "The source version does not exist.", true);
  if (selected.kind !== "source") throw new AssetStudioError("NOT_EDITABLE", "Only single images can be edited; revise animations instead.", true);
  const referenceIds = request.referenceVersionIds ?? [];
  if (referenceIds.length > 2) throw new AssetStudioError("TOO_MANY_REFERENCES", "At most 2 reference images are supported.");
  for (const id of referenceIds) if (!project.versions[id]) throw new AssetStudioError("VERSION_NOT_FOUND", "A reference version does not exist.", true);
  const operation = { id: operationId(), kind: "edit", status: "queued", projectId: request.projectId,
    sourceVersionId: request.versionId, prompt: request.prompt.trim(), editSpec: structuredClone(spec), createdAt: now() };
  const controller = await beginJob(repo, request.projectId, operation);
  enqueue(() => runJob(repo, request.projectId, operation.id, controller, async (signal) => {
    const current = await repo.get(request.projectId); const sourceVersion = current.versions[request.versionId];
    const [source, ...references] = await Promise.all([readFile(repo.versionPath(current, sourceVersion.id)),
      ...referenceIds.map((id) => readFile(repo.versionPath(current, id)))]);
    const compiledPrompt = compileEditPrompt(request.prompt, spec, references.length);
    const edited = await provider(config, secret).editImage({ source, sourceMime: sourceVersion.mime,
      references, prompt: request.prompt, compiledPrompt, spec }, signal);
    let data = edited.data;
    if (spec.backgroundRemoval !== "none") data = await removeFlatBackground(data);
    let normalized = await validateAndNormalizeImage(data, config.maxBytes);
    if (spec.style === "pixel" && spec.pixelGrid) {
      const scale = spec.pixelGrid / Math.max(normalized.width, normalized.height);
      data = await pixelateImage(normalized.data, Math.max(1, Math.round(normalized.width * scale)),
        Math.max(1, Math.round(normalized.height * scale)));
      normalized = await validateAndNormalizeImage(data, config.maxBytes);
    }
    const id = versionId();
    await repo.addVersion(request.projectId, { id, assetId: sourceVersion.assetId, parentVersionId: sourceVersion.id,
      kind: "source", file: `${id}.png`, mime: "image/png", width: normalized.width, height: normalized.height,
      sha256: normalized.sha256, ...(request.prompt.trim() ? { prompt: request.prompt.trim() } : {}), compiledPrompt,
      createdAt: now() }, normalized.data, cleanName(request.prompt).slice(0, 42) || "edited", (next) => {
      const op = next.operations.find((item) => item.id === operation.id);
      op.status = "completed"; op.resultVersionId = id; op.finishedAt = now();
    });
  }), config.maxConcurrent ?? 2);
  return operation;
}

async function startOperation(repo, request, config, secret) {
  const spec = validateAnimationSpec(request.spec);
  const project = await repo.get(request.projectId);
  if (!project.versions[request.sourceVersionId]) throw new AssetStudioError("VERSION_NOT_FOUND", "The source version does not exist.", true);
  const operation = { id: operationId(), kind: request.mode === "revise" ? "revise" : "generate", status: "queued",
    projectId: request.projectId, sourceVersionId: request.sourceVersionId, prompt: request.prompt.trim(),
    spec: structuredClone(spec), createdAt: now() };
  const controller = await beginJob(repo, request.projectId, operation);
  enqueue(() => runJob(repo, request.projectId, operation.id, controller, async (signal) => {
    const currentProject = await repo.get(request.projectId); const selected = currentProject.versions[request.sourceVersionId];
    let root = selected; const seen = new Set();
    while (root.parentVersionId && !seen.has(root.id)) { seen.add(root.id); root = currentProject.versions[root.parentVersionId] ?? root; }
    const [source, current] = await Promise.all([readFile(repo.versionPath(currentProject, root.id)),
      selected.kind === "spritesheet" ? readFile(repo.versionPath(currentProject, selected.id)) : Promise.resolve(undefined)]);
    const compiledPrompt = compileAnimationPrompt(request.prompt, spec);
    const generated = await provider(config, secret).generate({ source, ...(current ? { current } : {}),
      sourceMime: root.mime, prompt: request.prompt, compiledPrompt, spec }, signal);
    let normalized = await validateAndNormalizeImage(generated.data, config.maxBytes);
    if (spec.style === "pixel" && spec.pixelGrid) normalized = await validateAndNormalizeImage(
      await pixelateImage(normalized.data, spec.columns * spec.pixelGrid, spec.rows * spec.pixelGrid), config.maxBytes);
    const split = await splitSpritesheet(normalized.data, spec.columns, spec.rows, spec.frameCount);
    const id = versionId();
    await repo.addVersion(request.projectId, { id, assetId: selected.assetId, parentVersionId: selected.id,
      kind: "spritesheet", file: `${id}.png`, mime: "image/png", width: split.width, height: split.height,
      frameWidth: split.frameWidth, frameHeight: split.frameHeight, sha256: normalized.sha256,
      prompt: request.prompt, compiledPrompt, spec: structuredClone(spec), createdAt: now() }, normalized.data,
    `${animationDirection(spec)} · ${spec.action} · ${spec.frameCount} frames`, (next) => {
      const op = next.operations.find((item) => item.id === operation.id);
      op.status = "completed"; op.resultVersionId = id; op.finishedAt = now();
    });
  }), config.maxConcurrent ?? 2);
  return operation;
}

async function repairInterrupted(repo, project) {
  const stale = new Set(project.operations.filter((op) => ["queued", "running"].includes(op.status) && !controllers.has(op.id)).map((op) => op.id));
  if (!stale.size) return project;
  return repo.mutate(project.id, (next) => {
    for (const operation of next.operations) if (stale.has(operation.id) && ["queued", "running"].includes(operation.status)) {
      operation.status = "interrupted"; operation.finishedAt = now();
      operation.error = { code: "HOST_RESTARTED", message: "2D Asset Studio restarted before this operation finished.", recoverable: true };
    }
  });
}

async function fileFacts(target, path, filename, mime, versionId) {
  const canonical = await realpath(path); const info = await stat(canonical);
  if (!info.isFile()) throw new AssetStudioError("DOWNLOAD_INVALID", "Download is unavailable.");
  return { target, filename: cleanName(filename), mime, byteLength: info.size, ...(versionId ? { versionId } : {}) };
}

async function recordExport(repo, projectId, sourceVersionId, format) {
  const time = now();
  await repo.mutate(projectId, (project) => { project.operations.unshift({ id: operationId(), kind: "export",
    status: "completed", projectId, ...(sourceVersionId ? { sourceVersionId } : {}), exportFormat: format,
    createdAt: time, startedAt: time, finishedAt: time }); });
}

const renditions = new Map();
let renditionBytes = 0;
function cacheRendition(workspace, bytes, mime, filename) {
  if (bytes.length > 160 * 1024 * 1024) throw new AssetStudioError('TOO_LARGE', 'Converted resource exceeds the transfer limit.');
  for (const [key, entry] of renditions) {
    if (entry.expires < Date.now() || renditionBytes + bytes.length > 192 * 1024 * 1024) {
      renditions.delete(key); renditionBytes -= entry.bytes.length;
    }
  }
  const id = randomUUID(); renditions.set(id, { workspace, bytes, expires: Date.now() + 120000 }); renditionBytes += bytes.length;
  return { target: { kind: 'rendition', id }, filename, mime, byteLength: bytes.length };
}

async function dispatch(request, blob) {
  const { op, workspace } = request;
  const body = request.body ?? {}; const config = { maxBytes: 20 * 1024 * 1024, maxConcurrent: 2, ...body.config };
  const params = body.params ?? {};
  if (["resource.save", "document.save", "transfer.assemble"].includes(op)) requireWrite(request);
  if (op === "transfer.assemble") return [await assembleStaged(workspace, params.parts)];
  if (op === "resource.list") { if (request.can_write) await cleanupStaged(workspace); return [{ ...await listResources(workspace, params), canWrite: Boolean(request.can_write) }]; }
  if (op === 'resource.inspect') {
    const state = await resourceState(workspace, params.path);
    try { return [{ ...state, ...await inspectImage(await boundedRead(await workspacePath(workspace, params.path)), state.mime) }]; }
    catch (error) { return [{ ...state, editable: false, previewable: false, reason: error.message, code: error.code ?? 'UNSUPPORTED' }]; }
  }
  if (op === "resource.state") return [await resourceState(workspace, params.path)];
  if (op === 'resource.download' && params.rendition) {
    const state = await resourceState(workspace, params.path);
    if (state.fingerprint !== params.fingerprint) throw new AssetStudioError('CONFLICT', 'The source changed. Reload it before converting.');
    const bytes = await boundedRead(await resourceDownload(workspace, { path: params.path, fingerprint: state.fingerprint }));
    if (sha256(bytes) !== state.fingerprint) throw new AssetStudioError('CONFLICT', 'The source changed during conversion. Retry.');
    if (params.rendition === 'preview') {
      const preview = await previewImage(bytes, state.mime);
      return [cacheRendition(workspace, preview.bytes, preview.mime, cleanName(params.path))];
    }
    if (params.rendition !== 'document') throw new AssetStudioError('INVALID_RENDITION', 'Unknown resource rendition.');
    return [cacheRendition(workspace, await decodeDocument(bytes, state.mime, params.size), 'application/octet-stream', cleanName(params.path) + '.aseprite')];
  }
  if (op === "resource.download") return [await resourceFacts(workspace, params)];
  if (op === "document.history") return [await historyPage(workspace, params)];
  if (op === 'document.download' && params.format) {
    const facts = await documentFacts(workspace, { ...params, preview: false });
    const bytes = await boundedRead(await documentDownload(workspace, facts.target));
    return [cacheRendition(workspace, await encodeDocument(bytes, params.format, params.background), params.format, cleanName(params.path))];
  }
  if (op === "document.download") return [await documentFacts(workspace, params)];
  if (op === "document.save") return [await saveDocument(workspace, params, async document => {
    const [{ default: sharp }, { compositeFrame }] = await Promise.all([import('sharp'), import('./pixel/editor.js')]);
    const pixels = compositeFrame(document, 0, new Uint8ClampedArray(document.width * document.height * 4));
    return sharp(Buffer.from(pixels.buffer), { raw: { width: document.width, height: document.height, channels: 4 } }).resize(256, 256, { fit: 'inside', withoutEnlargement: true }).png().toBuffer();
  })];
  if (op === "resource.save") return [await saveResource(workspace, params, async (bytes, mime) => {
    const sharp = (await import("sharp")).default;
    const info = await sharp(bytes, { animated: true, limitInputPixels: 32 * 1024 * 1024 }).metadata();
    if (`image/${info.format}` !== mime || !info.width || !info.height || info.width > 4096 || (info.pageHeight ?? info.height) > 4096 || (info.pages ?? 1) > 256 || info.width * info.height > 32 * 1024 * 1024) throw new AssetStudioError("INVALID_IMAGE", "The bytes do not match the selected static image format.");
    await sharp(bytes, { animated: true, limitInputPixels: 32 * 1024 * 1024 }).raw().toBuffer();
  })];
  if (op === 'readDownload' && (params.target ?? params).kind === 'rendition') {
    const entry = renditions.get((params.target ?? params).id);
    if (!entry || entry.workspace !== workspace || entry.expires < Date.now()) throw new AssetStudioError('DOWNLOAD_EXPIRED', 'The preview expired. Open the resource again.');
    const offset = params.offset ?? 0, length = params.length ?? 4 * 1024 * 1024;
    if (![offset, length].every(Number.isSafeInteger) || offset < 0 || length < 0) throw new AssetStudioError('DOWNLOAD_INVALID', 'Invalid download range.');
    return [null, entry.bytes.subarray(offset, offset + Math.min(length, 4 * 1024 * 1024))];
  }
  const repo = await repository(workspace);
  const writes = new Set(["createProject", "renameProject", "archiveProject", "saveCanvas", "import", "importPath",
    "accept", "createAsset", "editAsset", "startOperation", "cancelOperation", "export", "exportPack"]);
  if (writes.has(op)) requireWrite(request);
  if (op === "serviceStatus") return [{ busy: running > 0 || pending.length > 0 }];
  if (op === "readiness") return [config.provider === "deterministic"
    ? await new DeterministicAnimationProvider().readiness()
    : { ready: Boolean(config.credentialPresent), provider: "openai-compatible", model: config.model,
      ...(!config.credentialPresent ? { reason: "missing-credential", message: "Set the configured image provider credential." } : {}) }];
  if (op === "listProjects") return [await repo.list(params.includeArchived ?? false)];
  if (op === "createProject") return [await repo.create(params.name)];
  if (op === "renameProject") return [await repo.rename(params.projectId, params.name)];
  if (op === "archiveProject") return [await repo.archive(params.projectId, params.archived)];
  if (op === "saveCanvas") return [await repo.saveCanvas(params.projectId, params.canvas, params.expectedRevision)];
  if (op === "accept") return [await repo.accept(params.projectId, params.versionId)];
  if (op === "import") return [await importBuffer(repo, params.projectId, blob, params.fileName, config.maxBytes)];
  if (op === "importPath") {
    const path = await fencedWorkspacePath(workspace, params.path); const bytes = await readFile(path);
    if (bytes.length > config.maxBytes) throw new AssetStudioError("IMAGE_TOO_LARGE", "Import exceeds the configured image limit.");
    const staged = relative(resolve(workspace, ".cadre", "asset-studio", ".import-tmp"), path);
    const disposable = staged !== "" && staged !== ".." && !staged.startsWith(`..${sep}`) && !isAbsolute(staged);
    try { return [await importBuffer(repo, params.projectId, bytes, params.label ?? path.split(/[\\/]/).pop(), config.maxBytes)]; }
    finally { if (disposable) await unlink(path).catch(() => {}); }
  }
  if (op === "createAsset") return [await createAsset(repo, params, config, request.secret)];
  if (op === "editAsset") return [await editAsset(repo, params, config, request.secret)];
  if (op === "startOperation") return [await startOperation(repo, params, config, request.secret)];
  if (op === "getProject") {
    const project = await repairInterrupted(repo, await repo.get(params.projectId)); const previews = [];
    for (const version of Object.values(project.versions)) previews.push(await fileFacts(
      { kind: "version", projectId: project.id, versionId: version.id }, repo.versionPath(project, version.id),
      `${version.id}${extname(version.file) || ".png"}`, version.mime, version.id));
    return [{ project, previews }];
  }
  if (op === "getOperation") {
    const project = await repairInterrupted(repo, await repo.get(params.projectId));
    const operation = project.operations.find((item) => item.id === params.operationId);
    if (!operation) throw new AssetStudioError("OPERATION_NOT_FOUND", "The operation does not exist.", true);
    return [operation];
  }
  if (op === "cancelOperation") {
    controllers.get(params.operationId)?.abort();
    await repo.mutate(params.projectId, (project) => {
      const operation = project.operations.find((item) => item.id === params.operationId);
      if (!operation) throw new AssetStudioError("OPERATION_NOT_FOUND", "The operation does not exist.", true);
      if (["queued", "running"].includes(operation.status)) { operation.status = "cancelled"; operation.finishedAt = now();
        operation.error = { code: "CANCELLED", message: "The operation was cancelled. Retry when ready.", recoverable: true }; }
    });
    return dispatch({ ...request, op: "getOperation", can_write: false }, blob);
  }
  if (op === "downloadToken") {
    const project = await repo.get(params.projectId); const version = project.versions[params.versionId];
    if (!version) throw new AssetStudioError("VERSION_NOT_FOUND", "The asset version does not exist.", true);
    return [await fileFacts({ kind: "version", projectId: project.id, versionId: version.id },
      repo.versionPath(project, version.id), `${version.id}${extname(version.file) || ".png"}`, version.mime)];
  }
  if (op === "export") {
    const project = await repo.get(params.projectId); const version = project.versions[params.versionId];
    if (!version) throw new AssetStudioError("VERSION_NOT_FOUND", "The asset version does not exist.", true);
    const exported = await exportAnimation(await readFile(repo.versionPath(project, version.id)), version, params.format);
    const key = sha256(`${version.sha256}:${params.format}`).slice(0, 24);
    const path = await repo.writeExport(project.id, key, exported.extension, exported.data);
    await recordExport(repo, project.id, version.id, params.format);
    return [await fileFacts({ kind: "export", projectId: project.id, key, extension: exported.extension }, path, exported.filename, exported.mime)];
  }
  if (op === "exportPack") {
    const project = await repo.get(params.projectId); const seen = new Set(); const entries = [];
    for (const node of project.canvas.nodes) { const version = project.versions[node.versionId];
      if (version?.kind === "spritesheet" && version.spec && !seen.has(version.id)) {
        seen.add(version.id); entries.push({ version, sheet: await readFile(repo.versionPath(project, version.id)) });
      } }
    const exported = await exportGodotPack(entries, project.name);
    const key = sha256(`${entries.map((entry) => entry.version.sha256).sort().join("|")}:godot-pack`).slice(0, 24);
    const path = await repo.writeExport(project.id, key, exported.extension, exported.data);
    await recordExport(repo, project.id, undefined, "godot-pack");
    return [await fileFacts({ kind: "export", projectId: project.id, key, extension: exported.extension }, path, exported.filename, exported.mime)];
  }
  if (op === "readDownload") {
    const target = params.target ?? params; let path;
    if (target.kind === "version") { const project = await repo.get(target.projectId); path = repo.versionPath(project, target.versionId); }
    else if (target.kind === "workspace") path = await resourceDownload(workspace, target);
    else if (target.kind === "document") path = await documentDownload(workspace, target);
    else if (target.kind === "export") path = repo.exportPath(target.projectId, target.key, target.extension);
    else throw new AssetStudioError("DOWNLOAD_INVALID", "Download is unavailable.", true);
    const file = await open(await realpath(path), "r");
    try {
      const requestedLength = Number(params.length ?? 4 * 1024 * 1024);
      const requestedOffset = Number(params.offset ?? 0);
      if (!Number.isSafeInteger(requestedLength) || requestedLength < 0 || !Number.isSafeInteger(requestedOffset) || requestedOffset < 0) {
        throw new AssetStudioError("DOWNLOAD_INVALID", "Download range is invalid.");
      }
      const length = Math.min(requestedLength, 4 * 1024 * 1024); const data = Buffer.alloc(length);
      const { bytesRead } = await file.read(data, 0, length, requestedOffset); return [null, data.subarray(0, bytesRead)];
    }
    finally { await file.close(); }
  }
  throw new AssetStudioError("UNKNOWN_METHOD", `2D Asset Studio does not implement ${op}.`);
}

async function handleFrame(request, blob) {
  try { const [value, responseBlob] = await dispatch(request, blob); writeFrame({ id: request.id, ok: { value } }, responseBlob); }
  catch (error) { writeFrame({ id: request.id, err: studioError(error) }); }
}

process.stdin.on("data", (chunk) => {
  input = Buffer.concat([input, chunk]);
  while (input.length >= 8) {
    const jsonLength = input.readUInt32BE(0); const blobLength = input.readUInt32BE(4);
    if (jsonLength > MAX_JSON || blobLength > MAX_BLOB) process.exit(2);
    const frameLength = 8 + jsonLength + blobLength; if (input.length < frameLength) return;
    const request = JSON.parse(input.subarray(8, 8 + jsonLength).toString("utf8"));
    const blob = input.subarray(8 + jsonLength, frameLength); input = input.subarray(frameLength);
    void handleFrame(request, blob);
  }
});
