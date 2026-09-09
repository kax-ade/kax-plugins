import { randomUUID } from 'node:crypto'
import { mkdir, open, readFile, readdir, rm, stat } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

import { validatePatch } from '../shared/operations.js'
import { validateScreenDesign } from '../shared/screen-design.js'
import type {
  GodotLayoutPatchV1,
  GodotScreenDesignV1,
  LayoutVersionV1,
  ProjectLayoutDocumentV1,
  ProjectLayoutPayloadV1,
  ProjectLayoutRecordV1,
  ProjectLayoutSummaryV1,
} from '../shared/types.js'
import { PROJECT_LAYOUT_SCHEMA_VERSION } from '../shared/types.js'
import { allVisualAssets } from './asset-catalog.js'
import { PluginError } from './errors.js'
import { atomicWriteJson, readJsonIfExists, sha256 } from './fs.js'
import type { DiscoveredProject } from './projects.js'

const LAYOUT_ID = /^(?:design|scene|layout)-[a-z0-9-]{3,100}$/i
const LOCK_STALE_MS = 30_000
const LOCK_WAIT_MS = 2_000

function layoutRoot(project: DiscoveredProject): string {
  return path.join(project.root, '.ui-studio', 'layouts')
}

function layoutFile(project: DiscoveredProject, id: string): string {
  if (!LAYOUT_ID.test(id)) throw new PluginError('LAYOUT_ID_INVALID', 'The selected layout ID is invalid.')
  return path.join(layoutRoot(project), `${id}.json`)
}

function documentEtag(source: string | Buffer): string {
  return sha256(source)
}

function validateDocument(project: DiscoveredProject, value: unknown): asserts value is ProjectLayoutDocumentV1 {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Layout document must be an object.')
  const document = value as ProjectLayoutDocumentV1
  if (document.schemaVersion !== PROJECT_LAYOUT_SCHEMA_VERSION || !LAYOUT_ID.test(document.id)) throw new Error('Unsupported layout document.')
  if (document.projectId !== project.id) throw new Error('Layout belongs to a different project.')
  if (!document.name || typeof document.name !== 'string' || !Number.isInteger(document.revision) || document.revision < 1) throw new Error('Layout metadata is invalid.')
  if (!document.payload || typeof document.payload !== 'object') throw new Error('Layout payload is missing.')
  if (document.payload.kind === 'scene-patch') {
    validatePatch(document.payload.patch)
    if (document.payload.scenePath !== document.payload.patch.scenePath || document.payload.patch.projectId !== project.id) throw new Error('Scene layout target does not match the project.')
  } else if (document.payload.kind === 'screen-design') {
    validateScreenDesign(document.payload.design)
    if (document.payload.design.projectId !== project.id) throw new Error('Screen design target does not match the project.')
  } else throw new Error('Unknown layout kind.')
}

async function readRecord(project: DiscoveredProject, id: string): Promise<ProjectLayoutRecordV1 | undefined> {
  const file = layoutFile(project, id)
  let source: string
  try { source = await readFile(file, 'utf8') } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined
    throw error
  }
  let value: unknown
  try { value = JSON.parse(source) } catch (error) { throw new PluginError('LAYOUT_UNREADABLE', 'A shared layout is not valid JSON.', [String(error)]) }
  try { validateDocument(project, value) } catch (error) { throw new PluginError('LAYOUT_INVALID', 'A shared layout is incompatible with this plugin version.', [String(error)]) }
  return { document: value, version: { revision: value.revision, etag: documentEtag(source) } }
}

async function withLayoutLock<T>(project: DiscoveredProject, id: string, action: () => Promise<T>): Promise<T> {
  const directory = path.join(project.root, '.ui-studio', '.locks')
  const file = path.join(directory, `${id}.lock`)
  await mkdir(directory, { recursive: true })
  const deadline = Date.now() + LOCK_WAIT_MS
  let handle: Awaited<ReturnType<typeof open>> | undefined
  while (!handle) {
    try {
      handle = await open(file, 'wx')
      await handle.writeFile(`${process.pid} ${Date.now()} ${randomUUID()}\n`)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error
      const age = Date.now() - ((await stat(file).catch(() => undefined))?.mtimeMs ?? Date.now())
      if (age > LOCK_STALE_MS) { await rm(file, { force: true }); continue }
      if (Date.now() >= deadline) throw new PluginError('LAYOUT_BUSY', 'Another editor is saving this layout. Try again.')
      await delay(30)
    }
  }
  try { return await action() } finally {
    await handle.close().catch(() => undefined)
    await rm(file, { force: true }).catch(() => undefined)
  }
}

function now(): string { return new Date().toISOString() }

function makeDocument(project: DiscoveredProject, id: string, name: string, payload: ProjectLayoutPayloadV1): ProjectLayoutDocumentV1 {
  const timestamp = now()
  return { schemaVersion: PROJECT_LAYOUT_SCHEMA_VERSION, id, projectId: project.id, name, createdAt: timestamp, updatedAt: timestamp, revision: 1, payload }
}

export async function createLayout(project: DiscoveredProject, input: { id?: string; name: string; payload: ProjectLayoutPayloadV1 }): Promise<ProjectLayoutRecordV1> {
  const id = input.id ?? `layout-${randomUUID()}`
  const existing = await readRecord(project, id)
  if (existing) return existing
  return withLayoutLock(project, id, async () => {
    const raced = await readRecord(project, id)
    if (raced) return raced
    const document = makeDocument(project, id, input.name, input.payload)
    try { validateDocument(project, document) } catch (error) { throw new PluginError('LAYOUT_INVALID', 'The layout cannot be saved.', [String(error)]) }
    const file = layoutFile(project, id)
    await atomicWriteJson(file, document)
    return { document, version: { revision: 1, etag: documentEtag(await readFile(file)) } }
  })
}

export async function saveLayout(project: DiscoveredProject, input: {
  id: unknown
  name?: unknown
  payload: unknown
  expectedRevision: unknown
  expectedEtag: unknown
}): Promise<ProjectLayoutRecordV1> {
  if (typeof input.id !== 'string') throw new PluginError('LAYOUT_ID_INVALID', 'Select a layout first.')
  const id = input.id
  const expectedRevision = Number(input.expectedRevision)
  if (!Number.isInteger(expectedRevision) || expectedRevision < 0 || typeof input.expectedEtag !== 'string') {
    throw new PluginError('LAYOUT_VERSION_REQUIRED', 'A layout revision and etag are required to prevent overwriting another editor.')
  }
  const expectedEtag = input.expectedEtag
  return withLayoutLock(project, id, async () => {
    const current = await readRecord(project, id)
    if (current && (current.version.revision !== expectedRevision || current.version.etag !== expectedEtag)) {
      throw new PluginError('LAYOUT_CONFLICT', 'This layout changed in another editor.', [], {
        currentRevision: current.version.revision,
        currentEtag: current.version.etag,
      })
    }
    if (!current && expectedRevision !== 0) throw new PluginError('LAYOUT_CONFLICT', 'This layout was removed or replaced in another editor.')
    const payload = input.payload as ProjectLayoutPayloadV1
    const timestamp = now()
    const document: ProjectLayoutDocumentV1 = current
      ? { ...current.document, name: typeof input.name === 'string' && input.name.trim() ? input.name.trim() : current.document.name, payload, revision: current.document.revision + 1, updatedAt: timestamp }
      : makeDocument(project, id, typeof input.name === 'string' && input.name.trim() ? input.name.trim() : id, payload)
    try { validateDocument(project, document) } catch (error) { throw new PluginError('LAYOUT_INVALID', 'The layout cannot be saved.', [String(error)]) }
    const file = layoutFile(project, id)
    await atomicWriteJson(file, document)
    return { document, version: { revision: document.revision, etag: documentEtag(await readFile(file)) } }
  })
}

function summary(record: ProjectLayoutRecordV1): ProjectLayoutSummaryV1 {
  const payload = record.document.payload
  return {
    id: record.document.id,
    name: record.document.name,
    kind: payload.kind,
    scenePath: payload.kind === 'scene-patch' ? payload.scenePath : payload.design.targetScene ?? payload.design.createScenePath,
    updatedAt: record.document.updatedAt,
    ...record.version,
    ...(record.legacy ? { legacy: true } : {}),
  }
}

function legacyHome(kind: 'drafts' | 'designs', project: DiscoveredProject): string {
  const dshHome = process.env.DSH_HOME || path.join(os.homedir(), '.dsh')
  return path.join(dshHome, 'ui-studio', kind, sha256(project.root))
}

async function jsonFiles(directory: string): Promise<Array<{ file: string; value: unknown; source: string }>> {
  const entries = await readdir(directory, { withFileTypes: true }).catch(() => [])
  const results: Array<{ file: string; value: unknown; source: string }> = []
  for (const entry of entries) {
    if (!entry.isFile() || !entry.name.endsWith('.json')) continue
    const file = path.join(directory, entry.name)
    try {
      const source = await readFile(file, 'utf8')
      results.push({ file, value: JSON.parse(source), source })
    } catch { /* Existing legacy quarantine remains the recovery owner. */ }
  }
  return results
}

async function legacyRecords(project: DiscoveredProject): Promise<ProjectLayoutRecordV1[]> {
  const records: ProjectLayoutRecordV1[] = []
  for (const item of await jsonFiles(legacyHome('drafts', project))) {
    try {
      validatePatch(item.value)
      const patch = { ...item.value, projectId: project.id }
      const id = `scene-${sha256(patch.scenePath).slice(0, 20)}`
      const document = makeDocument(project, id, path.posix.basename(patch.scenePath, '.tscn'), { kind: 'scene-patch', scenePath: patch.scenePath, patch })
      records.push({ document: { ...document, revision: 1, createdAt: patch.createdAt, updatedAt: patch.updatedAt }, version: { revision: 0, etag: `legacy-${documentEtag(item.source)}` }, legacy: true })
    } catch { /* Ignore incompatible convenience drafts. */ }
  }
  const oldProjectId = sha256(project.root)
  const assets = new Map<string, string>()
  let catalogLoaded = false
  for (const item of await jsonFiles(legacyHome('designs', project))) {
    try {
      validateScreenDesign(item.value)
      const source = item.value as GodotScreenDesignV1
      if (!catalogLoaded) {
        for (const asset of await allVisualAssets(project, { allowExpiredCatalog: true })) {
          assets.set(`asset-${sha256(`${oldProjectId}:${asset.canonicalPath}`).slice(0, 20)}`, asset.id)
        }
        catalogLoaded = true
      }
      const mapId = (id: string | undefined) => id ? assets.get(id) ?? id : undefined
      const design: GodotScreenDesignV1 = {
        ...source,
        projectId: project.id,
        elements: source.elements.map(element => ({
          ...element,
          assetId: mapId(element.assetId),
          fontAssetId: mapId(element.fontAssetId),
          stateAssets: Object.fromEntries(Object.entries(element.stateAssets ?? {}).map(([state, id]) => [state, mapId(id)])),
        })),
      }
      const document = makeDocument(project, design.id, design.name, { kind: 'screen-design', design })
      records.push({ document: { ...document, createdAt: design.createdAt, updatedAt: design.updatedAt }, version: { revision: 0, etag: `legacy-${documentEtag(item.source)}` }, legacy: true })
    } catch { /* Ignore incompatible convenience designs. */ }
  }
  return records
}

export async function listLayouts(project: DiscoveredProject): Promise<ProjectLayoutSummaryV1[]> {
  const entries = await readdir(layoutRoot(project), { withFileTypes: true }).catch(() => [])
  const repo = (await Promise.all(entries
    .filter(entry => entry.isFile() && entry.name.endsWith('.json'))
    .map(entry => readRecord(project, entry.name.slice(0, -5)).catch(() => undefined))))
    .filter((record): record is ProjectLayoutRecordV1 => Boolean(record))
  const byId = new Map((await legacyRecords(project)).map(record => [record.document.id, record]))
  for (const record of repo) byId.set(record.document.id, record)
  return [...byId.values()].map(summary).sort((a, b) => b.updatedAt.localeCompare(a.updatedAt) || a.name.localeCompare(b.name))
}

export async function openLayout(project: DiscoveredProject, idValue: unknown): Promise<ProjectLayoutRecordV1 | undefined> {
  if (typeof idValue !== 'string') throw new PluginError('LAYOUT_ID_INVALID', 'Select a layout first.')
  return await readRecord(project, idValue) ?? (await legacyRecords(project)).find(record => record.document.id === idValue)
}

export async function layoutHead(project: DiscoveredProject, id: unknown): Promise<LayoutVersionV1 | undefined> {
  return (await openLayout(project, id))?.version
}

export async function copyLayout(project: DiscoveredProject, id: unknown, nameValue?: unknown): Promise<ProjectLayoutRecordV1> {
  const source = await openLayout(project, id)
  if (!source) throw new PluginError('LAYOUT_NOT_FOUND', 'The selected layout no longer exists.')
  const name = typeof nameValue === 'string' && nameValue.trim() ? nameValue.trim() : `${source.document.name} copy`
  if (source.document.payload.kind === 'screen-design') {
    const design = { ...source.document.payload.design, id: `design-${randomUUID()}`, name, createdAt: now(), updatedAt: now() }
    return createLayout(project, { id: design.id, name, payload: { kind: 'screen-design', design } })
  }
  return createLayout(project, { id: `layout-${randomUUID()}`, name, payload: source.document.payload })
}

export function sceneLayoutId(scenePath: string): string {
  return `scene-${sha256(scenePath).slice(0, 20)}`
}
