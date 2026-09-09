import { readdir, readFile, stat } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

import type { PreviewContextCatalogV1, PreviewContextMode, PreviewContextPreferenceV1, PreviewContextV1 } from '../shared/types.js'
import { assertRealPathInside, atomicWriteJson, portablePath, readJsonIfExists, safeRelativePath, sha256 } from './fs.js'
import { PluginError } from './errors.js'
import { SKIPPED_DIRECTORIES, type DiscoveredProject } from './projects.js'

const IMAGE_EXTENSIONS = new Set(['.png', '.jpg', '.jpeg', '.webp', '.svg'])
const DEFAULT_SOLID = '#263044'
const MAX_CONTEXT_BYTES = 64 * 1024 * 1024

interface ManifestAsset { path?: unknown }
interface ManifestShape { assets?: Record<string, ManifestAsset> }

function preferenceFile(project: DiscoveredProject, scenePath: string): string {
  const dshHome = process.env.DSH_HOME || path.join(os.homedir(), '.dsh')
  return path.join(dshHome, 'ui-studio', 'contexts', project.id, `${sha256(scenePath)}.json`)
}

function validColor(value: unknown): string {
  return typeof value === 'string' && /^#[0-9a-fA-F]{6}$/.test(value) ? value.toLowerCase() : DEFAULT_SOLID
}

function validMode(value: unknown): PreviewContextMode {
  if (value === 'auto' || value === 'transparent' || value === 'solid') return value
  throw new PluginError('CONTEXT_INVALID', 'Preview background mode must be auto, transparent, or solid.')
}

function validatePreference(value: unknown): PreviewContextPreferenceV1 {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new PluginError('CONTEXT_INVALID', 'Preview background preference is invalid.')
  const input = value as Record<string, unknown>
  const contextId = typeof input.contextId === 'string' && input.contextId ? input.contextId : undefined
  return {
    mode: validMode(input.mode),
    ...(contextId ? { contextId } : {}),
    solidColor: validColor(input.solidColor),
    updatedAt: typeof input.updatedAt === 'string' ? input.updatedAt : new Date().toISOString(),
  }
}

async function walkText(project: DiscoveredProject): Promise<Array<{ path: string; source: string }>> {
  const files: Array<{ path: string; source: string }> = []
  async function visit(directory: string): Promise<void> {
    const entries = await readdir(directory, { withFileTypes: true })
    await Promise.all(entries.map(async (entry) => {
      if (entry.isDirectory() && !entry.isSymbolicLink()) {
        if (!SKIPPED_DIRECTORIES.has(entry.name)) await visit(path.join(directory, entry.name))
        return
      }
      if (!entry.isFile() || entry.isSymbolicLink()) return
      const extension = path.extname(entry.name).toLowerCase()
      if (extension !== '.gd' && extension !== '.tscn' && entry.name !== 'MANIFEST.json') return
      const absolute = path.join(directory, entry.name)
      files.push({ path: portablePath(path.relative(project.root, absolute)), source: await readFile(absolute, 'utf8') })
    }))
  }
  await visit(project.root)
  return files
}

function manifestAssets(files: Array<{ path: string; source: string }>): Map<string, string> {
  const assets = new Map<string, string>()
  for (const file of files.filter((item) => item.path.endsWith('MANIFEST.json'))) {
    let parsed: ManifestShape
    try { parsed = JSON.parse(file.source) as ManifestShape } catch { continue }
    for (const [id, info] of Object.entries(parsed.assets ?? {})) {
      if (typeof info?.path !== 'string' || !info.path.startsWith('res://')) continue
      let relative: string
      try { relative = safeRelativePath(info.path.slice('res://'.length)) } catch { continue }
      if (IMAGE_EXTENSIONS.has(path.posix.extname(relative).toLowerCase())) assets.set(id, relative)
    }
  }
  return assets
}

function semanticScore(value: string): number {
  const normalized = value.toLowerCase()
  let score = 0
  if (/(?:^|[\/_-])(background|bg)(?:$|[\/_-])/.test(normalized)) score += 45
  if (/(?:arena|world|map|menu|backdrop|floor)/.test(normalized)) score += 20
  if (/(?:icon|glyph|portrait|character|enemy|skill|effect|fx)/.test(normalized)) score -= 35
  return score
}

async function candidate(project: DiscoveredProject, sourcePath: string, reason: string, score: number): Promise<PreviewContextV1 | undefined> {
  const relative = safeRelativePath(sourcePath)
  if (!IMAGE_EXTENSIONS.has(path.posix.extname(relative).toLowerCase())) return undefined
  const absolute = path.join(project.root, ...relative.split('/'))
  const resolved = await assertRealPathInside(project.root, absolute).catch(() => undefined)
  if (!resolved) return undefined
  const info = await stat(resolved).catch(() => undefined)
  if (!info?.isFile() || info.size <= 0 || info.size > MAX_CONTEXT_BYTES) return undefined
  const digest = sha256(await readFile(resolved))
  return {
    id: sha256(`asset:${relative}`),
    mode: 'asset',
    label: path.posix.basename(relative),
    sourcePath: relative,
    reason,
    confidence: score >= 100 ? 'high' : score >= 70 ? 'medium' : 'low',
    sha256: digest,
    fit: 'cover',
    locked: true,
  }
}

/** Builds a conservative, non-executing relationship graph. */
export async function discoverPreviewContexts(project: DiscoveredProject, scenePath: string): Promise<PreviewContextV1[]> {
  const files = await walkText(project)
  const manifest = manifestAssets(files)
  const sceneReference = `res://${scenePath}`
  const targetScene = files.find((file) => file.path === scenePath)?.source ?? ''
  const attachedScript = [...targetScene.matchAll(/^\[ext_resource\s[^\]]*type="Script"[^\]]*path="res:\/\/([^"]+)"[^\]]*\]/gm)][0]?.[1]
    ?? [...targetScene.matchAll(/^\[ext_resource\s[^\]]*path="res:\/\/([^"]+)"[^\]]*type="Script"[^\]]*\]/gm)][0]?.[1]
  const hosts = files.filter((file) => file.path.endsWith('.gd') && (file.source.includes(sceneReference) || file.path === attachedScript))
  const nominations = new Map<string, { score: number; reason: string }>()
  const nominate = (resourcePath: string, score: number, reason: string): void => {
    const previous = nominations.get(resourcePath)
    if (!previous || score > previous.score) nominations.set(resourcePath, { score, reason })
  }

  for (const host of hosts) {
    for (const match of host.source.matchAll(/(?:preload|load)\(\s*"res:\/\/([^"\n]+\.(?:png|jpe?g|webp|svg))"\s*\)/gi)) {
      const resourcePath = match[1]
      nominate(resourcePath, 70 + semanticScore(resourcePath), `${host.path} references both the selected scene and this image.`)
    }
    for (const [id, resourcePath] of manifest) {
      const escaped = id.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
      if (!new RegExp(`["']${escaped}["']`).test(host.source)) continue
      nominate(resourcePath, 70 + semanticScore(id) + semanticScore(resourcePath), `${host.path} uses asset id ${id}, resolved through a project manifest.`)
    }
  }

  const resolved = (await Promise.all([...nominations].map(([resourcePath, value]) => candidate(project, resourcePath, value.reason, value.score))))
    .filter((value): value is PreviewContextV1 => Boolean(value))
  return resolved.sort((a, b) => {
    const rank = { high: 3, medium: 2, low: 1 }
    return rank[b.confidence] - rank[a.confidence]
      || (nominations.get(b.sourcePath!)?.score ?? 0) - (nominations.get(a.sourcePath!)?.score ?? 0)
      || a.sourcePath!.localeCompare(b.sourcePath!)
  })
}

const candidateCache = new Map<string, { expires: number; value: PreviewContextV1[] }>()

async function cachedContexts(project: DiscoveredProject, scenePath: string, fresh: boolean): Promise<PreviewContextV1[]> {
  const key = `${project.id}:${scenePath}`
  const cached = candidateCache.get(key)
  if (!fresh && cached && cached.expires > Date.now()) return cached.value
  const value = await discoverPreviewContexts(project, scenePath)
  // Drag/typing previews arrive every 250ms. The selected passive asset is
  // still loaded live by the mirror, while context.list/save/export force a
  // fresh graph; a longer cache avoids rescanning every project scene after
  // each short pause in editing.
  candidateCache.set(key, { expires: Date.now() + 30_000, value })
  return value
}

async function loadPreference(project: DiscoveredProject, scenePath: string): Promise<PreviewContextPreferenceV1> {
  const fallback: PreviewContextPreferenceV1 = { mode: 'auto', solidColor: DEFAULT_SOLID, updatedAt: new Date().toISOString() }
  const raw = await readJsonIfExists<unknown>(preferenceFile(project, scenePath)).catch(() => undefined)
  if (raw === undefined) return fallback
  try { return validatePreference(raw) } catch { return fallback }
}

export async function contextCatalog(project: DiscoveredProject, scenePath: string, fresh = false): Promise<PreviewContextCatalogV1> {
  const [candidates, preference] = await Promise.all([cachedContexts(project, scenePath, fresh), loadPreference(project, scenePath)])
  const selected = preference.mode === 'auto'
    ? candidates.find((item) => item.id === preference.contextId) ?? candidates.find((item) => item.confidence === 'high')
    : preference.mode === 'solid'
      ? { id: 'solid', mode: 'solid', label: preference.solidColor, reason: 'Designer-selected solid background.', confidence: 'high', fit: 'cover', locked: true } satisfies PreviewContextV1
      : undefined
  return { candidates, preference, ...(selected ? { selected } : {}) }
}

export async function saveContextPreference(project: DiscoveredProject, scenePath: string, value: unknown): Promise<PreviewContextCatalogV1> {
  const input = validatePreference(value)
  const candidates = await cachedContexts(project, scenePath, true)
  if (input.mode === 'auto' && input.contextId && !candidates.some((item) => item.id === input.contextId)) {
    throw new PluginError('CONTEXT_NOT_FOUND', 'The selected preview background is no longer a valid project asset.')
  }
  // A removed asset must not trap the designer in Auto mode: switching to a
  // transparent/solid background is always allowed and drops a stale id.
  const contextId = input.contextId && candidates.some((item) => item.id === input.contextId) ? input.contextId : undefined
  const { contextId: _staleContextId, ...safeInput } = input
  const preference: PreviewContextPreferenceV1 = {
    ...safeInput,
    ...(contextId ? { contextId } : {}),
    updatedAt: new Date().toISOString(),
  }
  await atomicWriteJson(preferenceFile(project, scenePath), preference)
  return contextCatalog(project, scenePath, true)
}

export function workerContext(catalog: PreviewContextCatalogV1): { mode: 'asset' | 'solid'; resourcePath?: string; color?: string; onlyWhenSparse: true } | undefined {
  if (catalog.preference.mode === 'transparent' || !catalog.selected) return undefined
  if (catalog.selected.mode === 'solid') return { mode: 'solid', color: catalog.preference.solidColor, onlyWhenSparse: true }
  return { mode: 'asset', resourcePath: catalog.selected.sourcePath, onlyWhenSparse: true }
}

/** Applies an optional wire override without ever accepting a resource path. */
export function applyContextSelection(catalog: PreviewContextCatalogV1, contextId: unknown): PreviewContextCatalogV1 {
  if (contextId === undefined || contextId === null || contextId === '') return catalog
  if (typeof contextId !== 'string') throw new PluginError('CONTEXT_INVALID', 'Preview context id must be a Host-issued string.')
  if (catalog.preference.mode !== 'auto') return catalog
  const selected = catalog.candidates.find((item) => item.id === contextId)
  if (!selected) throw new PluginError('CONTEXT_NOT_FOUND', 'The requested preview context is not a valid candidate for this scene.')
  return { ...catalog, preference: { ...catalog.preference, contextId }, selected }
}

export function assertContextFingerprint(catalog: PreviewContextCatalogV1, expected: unknown): void {
  if (typeof expected !== 'string' || !catalog.selected?.sha256) return
  if (catalog.selected.sha256 !== expected) throw new PluginError('CONTEXT_CHANGED', 'The preview background changed after the last render. Reload the scene before exporting.')
}
