import { readFile, readdir, stat } from 'node:fs/promises'
import { createRequire } from 'node:module'
import path from 'node:path'
import { Worker } from 'node:worker_threads'

import type { AssetCatalogV1, AssetCollectionV1, VisualAssetCategory, VisualAssetKind, VisualAssetV1 } from '../shared/types.js'
import { PluginError } from './errors.js'
import { assertRealPathInside, portablePath, safeRelativePath, sha256 } from './fs.js'
import { SKIPPED_DIRECTORIES, type DiscoveredProject } from './projects.js'

const IMAGE_EXTENSIONS = new Set(['.png', '.jpg', '.jpeg', '.webp', '.svg'])
const FONT_EXTENSIONS = new Set(['.ttf', '.otf', '.woff', '.woff2'])
const TEXT_REFERENCE_EXTENSIONS = new Set(['.tscn', '.tres', '.gd', '.godot', '.json'])
// Editing and autosave repeatedly resolve the same opaque IDs. A very short
// expiry turns one save into N full-project scans (one per referenced asset)
// once the catalog ages out. Source fingerprints are still checked at export,
// and an explicit force refresh remains available, so keep the interactive
// catalog warm for a minute.
const CATALOG_TTL_MS = 60_000
// Decoding runs off-thread and cancels immediately for foreground work. Give
// large project art time to finish even while the game/editor is using the CPU.
const THUMBNAIL_TIMEOUT_MS = 5_000
const THUMBNAIL_CACHE_LIMIT = 64
const ASSET_SCAN_READ_CONCURRENCY = 4

interface CachedCatalog { expires: number; assets: VisualAssetV1[]; scannedAt: string }
const cache = new Map<string, CachedCatalog>()
const catalogInFlight = new Map<string, Promise<CachedCatalog>>()
const thumbnailCache = new Map<string, string>()
const require = createRequire(import.meta.url)
const pngjsPath = require.resolve('pngjs')

const PNG_THUMBNAIL_WORKER = String.raw`
const { parentPort, workerData } = require('node:worker_threads')
const { PNG } = require(workerData.pngjsPath)
try {
  const source = PNG.sync.read(Buffer.from(workerData.source))
  const scale = Math.min(1, workerData.maximumDimension / Math.max(source.width, source.height))
  if (scale >= 1) {
    parentPort.postMessage(Buffer.from(workerData.source))
  } else {
    const width = Math.max(1, Math.round(source.width * scale))
    const height = Math.max(1, Math.round(source.height * scale))
    const result = new PNG({ width, height })
    for (let y = 0; y < height; y += 1) {
      const sourceY = Math.min(source.height - 1, Math.floor(y / scale))
      for (let x = 0; x < width; x += 1) {
        const sourceX = Math.min(source.width - 1, Math.floor(x / scale))
        const sourceOffset = (sourceY * source.width + sourceX) * 4
        const targetOffset = (y * width + x) * 4
        result.data[targetOffset] = source.data[sourceOffset]
        result.data[targetOffset + 1] = source.data[sourceOffset + 1]
        result.data[targetOffset + 2] = source.data[sourceOffset + 2]
        result.data[targetOffset + 3] = source.data[sourceOffset + 3]
      }
    }
    parentPort.postMessage(PNG.sync.write(result))
  }
} catch {
  parentPort.postMessage(null)
}
`

function kindFor(relative: string, source?: string): VisualAssetKind | undefined {
  const extension = path.posix.extname(relative).toLowerCase()
  if (IMAGE_EXTENSIONS.has(extension)) return 'image'
  if (FONT_EXTENSIONS.has(extension)) return 'font'
  if (extension === '.tscn') return 'scene'
  if (extension === '.gdshader') return 'shader'
  if (extension === '.tres') {
    const type = source?.match(/^\[gd_resource\s+type="([^"]+)"/m)?.[1]?.toLowerCase() ?? ''
    if (type.includes('theme')) return 'theme'
    if (type.includes('material')) return 'material'
  }
  return undefined
}

function imageDimensions(buffer: Buffer, relative: string): { width?: number; height?: number; hasAlpha?: boolean } {
  const extension = path.posix.extname(relative).toLowerCase()
  if (extension === '.png' && buffer.length >= 26 && buffer.subarray(1, 4).toString() === 'PNG') {
    const colorType = buffer[25]
    return { width: buffer.readUInt32BE(16), height: buffer.readUInt32BE(20), hasAlpha: colorType === 4 || colorType === 6 || buffer.includes(Buffer.from('tRNS')) }
  }
  if ((extension === '.jpg' || extension === '.jpeg') && buffer.length > 4) {
    let offset = 2
    while (offset + 9 < buffer.length) {
      if (buffer[offset] !== 0xff) { offset += 1; continue }
      const marker = buffer[offset + 1]
      const length = buffer.readUInt16BE(offset + 2)
      if (marker >= 0xc0 && marker <= 0xc3 && length >= 7) return { height: buffer.readUInt16BE(offset + 5), width: buffer.readUInt16BE(offset + 7), hasAlpha: false }
      if (length < 2) break
      offset += 2 + length
    }
    return { hasAlpha: false }
  }
  if (extension === '.webp' && buffer.length >= 30 && buffer.toString('ascii', 0, 4) === 'RIFF' && buffer.toString('ascii', 8, 12) === 'WEBP') {
    const chunk = buffer.toString('ascii', 12, 16)
    if (chunk === 'VP8X') {
      const width = 1 + buffer[24] + (buffer[25] << 8) + (buffer[26] << 16)
      const height = 1 + buffer[27] + (buffer[28] << 8) + (buffer[29] << 16)
      return { width, height, hasAlpha: Boolean(buffer[20] & 0x10) }
    }
  }
  if (extension === '.svg') {
    const source = buffer.toString('utf8', 0, Math.min(buffer.length, 64_000))
    const width = Number(source.match(/<svg[^>]*\bwidth=["']([\d.]+)/i)?.[1])
    const height = Number(source.match(/<svg[^>]*\bheight=["']([\d.]+)/i)?.[1])
    const viewBox = source.match(/<svg[^>]*\bviewBox=["'][\d.-]+\s+[\d.-]+\s+([\d.]+)\s+([\d.]+)/i)
    return { width: width || Number(viewBox?.[1]) || undefined, height: height || Number(viewBox?.[2]) || undefined, hasAlpha: true }
  }
  return {}
}

function categoryFor(relative: string, kind: VisualAssetKind): VisualAssetCategory {
  const value = relative.toLowerCase()
  if (kind === 'font' || kind === 'theme') return 'typography'
  if (/(?:^|\/)(?:backgrounds?|bg)(?:\/|_)|main_menu.*bg|arena.*bg/.test(value)) return 'backgrounds'
  if (/skill[_/-]?(?:icons?|orb|ring|slot|frame|well)|\/skill_icons\//.test(value)) return 'skill-icons'
  if (/chest|reward|loot/.test(value)) return 'chest-states'
  if (/character|player|enemy|portrait|hero/.test(value)) return 'characters'
  if (/modal|popup|dialog|tooltip|panel_frame|title_plate|button_/.test(value)) return 'modal'
  if (/hud|vitals|health|shield|coin|run_info|xp|buff/.test(value)) return 'gameplay-hud'
  if (/world|map|terrain|portal|teleporter|pickup/.test(value)) return 'world'
  if (/effects?|\/fx\/|vfx|particle|shader/.test(value)) return 'effects'
  if (kind === 'scene' || /ui|panel|button|card|icon/.test(value)) return 'components'
  return 'other'
}

function stateFor(relative: string): VisualAssetV1['state'] {
  const stem = path.posix.basename(relative, path.posix.extname(relative)).toLowerCase()
  if (/(?:^|_)disabled(?:-v\d+)?$/.test(stem)) return 'disabled'
  if (/(?:^|_)pressed(?:-v\d+)?$/.test(stem)) return 'pressed'
  if (/(?:^|_)hover(?:-v\d+)?$/.test(stem)) return 'hover'
  if (/(?:^|_)normal(?:-v\d+)?$/.test(stem)) return 'normal'
  if (/(?:^|_)opened?(?:-v\d+)?$/.test(stem)) return 'open'
  if (/(?:^|_)closed?(?:-v\d+)?$/.test(stem)) return 'closed'
  return undefined
}

function familyFor(relative: string, state: VisualAssetV1['state']): string | undefined {
  const extension = path.posix.extname(relative)
  const stem = path.posix.basename(relative, extension)
  if (state) return portablePath(path.posix.join(path.posix.dirname(relative), stem.replace(/_(?:normal|hover|pressed|disabled|open|opened|closed)(?:-v\d+)?$/i, '')))
  const folder = path.posix.dirname(relative)
  if (/skill_icons|hud\d?|modal|chest/i.test(relative)) return folder
  return undefined
}

function tagsFor(relative: string, category: VisualAssetCategory, kind: VisualAssetKind): string[] {
  return [...new Set([category, kind, ...relative.toLowerCase().split(/[^a-z0-9\u4e00-\u9fff]+/).filter((part) => part.length > 1)])].slice(0, 16)
}

function parseImporter(source: string): string | undefined {
  return source.match(/^importer="([^"]+)"/m)?.[1]
}

/** @internal Runs scan I/O without creating one live read promise per project file. */
export async function runBounded<T>(items: readonly T[], limit: number, task: (item: T) => Promise<void>): Promise<void> {
  let cursor = 0
  const worker = async () => {
    while (cursor < items.length) await task(items[cursor++])
  }
  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, worker))
}

async function scanProject(project: DiscoveredProject): Promise<CachedCatalog> {
  const candidates: Array<{ relative: string; absolute: string; extension: string }> = []
  const files: Array<{ relative: string; kind: VisualAssetKind; hash: string; byteSize: number; width?: number; height?: number; hasAlpha?: boolean; importer?: string; sceneNodeCount?: number }> = []
  const textSources = new Map<string, string>()
  async function visit(directory: string): Promise<void> {
    const entries = await readdir(directory, { withFileTypes: true })
    await Promise.all(entries.map(async (entry) => {
      const absolute = path.join(directory, entry.name)
      if (entry.isDirectory() && !entry.isSymbolicLink()) {
        if (!SKIPPED_DIRECTORIES.has(entry.name)) await visit(absolute)
        return
      }
      if (!entry.isFile() || entry.isSymbolicLink() || entry.name.endsWith('.import')) return
      const relative = portablePath(path.relative(project.root, absolute))
      const extension = path.posix.extname(relative).toLowerCase()
      if (!IMAGE_EXTENSIONS.has(extension) && !FONT_EXTENSIONS.has(extension) && !['.tscn', '.tres', '.gdshader'].includes(extension) && !TEXT_REFERENCE_EXTENSIONS.has(extension)) return
      candidates.push({ relative, absolute, extension })
    }))
  }
  await visit(project.root)
  await runBounded(candidates, ASSET_SCAN_READ_CONCURRENCY, async (candidate) => {
    const buffer = await readFile(candidate.absolute)
    const textual = TEXT_REFERENCE_EXTENSIONS.has(candidate.extension) || candidate.extension === '.gdshader'
    const source = textual ? buffer.toString('utf8') : undefined
    if (TEXT_REFERENCE_EXTENSIONS.has(candidate.extension)) textSources.set(candidate.relative, source ?? '')
    const kind = kindFor(candidate.relative, source)
    if (!kind) return
    const info = kind === 'image' ? imageDimensions(buffer, candidate.relative) : {}
    const importSource = await readFile(`${candidate.absolute}.import`, 'utf8').catch(() => '')
    files.push({
      relative: candidate.relative,
      kind,
      hash: sha256(buffer),
      byteSize: buffer.byteLength,
      ...info,
      ...(importSource ? { importer: parseImporter(importSource) } : {}),
      ...(kind === 'scene' ? { sceneNodeCount: [...(source ?? '').matchAll(/^\[node\s/gm)].length } : {}),
    })
  })

  const references = new Map<string, Set<string>>()
  const referenceChains = new Map<string, Map<string, string[]>>()
  const remember = (assetPath: string, sourcePath: string, chain?: string[]) => {
    let normalized: string
    try {
      normalized = safeRelativePath(assetPath)
    } catch {
      // Resource text is untrusted input. A malformed or escaping `res://`
      // reference is never a reason to abandon the rest of a safe catalog.
      return
    }
    const set = references.get(normalized) ?? new Set<string>()
    set.add(sourcePath)
    references.set(normalized, set)
    if (chain) {
      const paths = referenceChains.get(normalized) ?? new Map<string, string[]>()
      paths.set(sourcePath, chain)
      referenceChains.set(normalized, paths)
    }
  }
  const manifestIds = new Map<string, string>()
  for (const [sourcePath, source] of textSources) {
    if (!/(?:^|\/)MANIFEST\.json$/i.test(sourcePath)) continue
    try {
      const parsed = JSON.parse(source) as { assets?: Record<string, { path?: unknown }> }
      for (const [id, entry] of Object.entries(parsed.assets ?? {})) {
        if (typeof entry.path !== 'string' || !entry.path.startsWith('res://')) continue
        try { manifestIds.set(id, safeRelativePath(entry.path.slice(6))) } catch { /* omit invalid manifest entries */ }
      }
    } catch { /* malformed manifests remain ordinary indexed text */ }
  }
  for (const [sourcePath, source] of textSources) {
    for (const match of source.matchAll(/res:\/\/([^"'\s)\]]+)/g)) remember(match[1], sourcePath)
    for (const match of source.matchAll(/AssetDB\.tex\(\s*["']([^"']+)["']\s*\)/g)) {
      const assetPath = manifestIds.get(match[1])
      if (assetPath) remember(assetPath, sourcePath, [sourcePath, `AssetDB.tex("${match[1]}")`, 'assets/MANIFEST.json', assetPath])
    }
  }

  const assets: VisualAssetV1[] = []
  for (const file of files) {
    const category = categoryFor(file.relative, file.kind)
    const state = stateFor(file.relative)
    const referencePaths = [...(references.get(file.relative) ?? [])].sort()
    const asset: VisualAssetV1 = {
      id: `asset-${sha256(`${project.id}:${file.relative}`).slice(0, 20)}`,
      path: file.relative,
      canonicalPath: file.relative,
      label: path.posix.basename(file.relative),
      kind: file.kind,
      category,
      availability: file.kind === 'shader' || file.kind === 'material' || (file.kind === 'scene' && file.sceneNodeCount !== undefined && file.sceneNodeCount <= 1) ? 'preview-only' : 'editable',
      sha256: file.hash,
      byteSize: file.byteSize,
      ...(file.width !== undefined ? { width: file.width } : {}),
      ...(file.height !== undefined ? { height: file.height } : {}),
      ...(file.hasAlpha !== undefined ? { hasAlpha: file.hasAlpha } : {}),
      ...(file.importer ? { importer: file.importer } : {}),
      tags: tagsFor(file.relative, category, file.kind),
      family: familyFor(file.relative, state),
      state,
      usageCount: referencePaths.length,
      references: referencePaths.slice(0, 8).map((sourcePath, index) => ({ sourcePath, chain: referenceChains.get(file.relative)?.get(sourcePath) ?? [sourcePath, file.relative], score: Math.max(.2, 1 - index * .08) })),
      ...(file.kind === 'shader' || file.kind === 'material' ? { previewReason: 'Indexed for provenance; generic live material editing is intentionally outside this editor.' } : {}),
      ...(file.kind === 'scene' && file.sceneNodeCount !== undefined && file.sceneNodeCount <= 1 ? { previewReason: 'This scene builds its visible content at runtime; it is reference-only in the script-free canvas.' } : {}),
    }
    assets.push(asset)
  }
  const demotion = (asset: VisualAssetV1) => /(?:^|\/)(?:tests?|demos?|examples?|addons?|_?generated|references?|raw)(?:\/|$)|(?:^|\/)(?:preview|check|source_sheet|ref_)/i.test(asset.path) ? 1 : 0
  assets.sort((a, b) => demotion(a) - demotion(b) || Number(b.usageCount) - Number(a.usageCount) || a.path.localeCompare(b.path))
  return { assets, scannedAt: new Date().toISOString(), expires: Date.now() + CATALOG_TTL_MS }
}

async function fullCatalog(project: DiscoveredProject, force = false, allowExpired = false): Promise<CachedCatalog> {
  const cached = cache.get(project.id)
  if (!force && cached && (allowExpired || cached.expires > Date.now())) return cached
  // bindScreenDesignAssets resolves every referenced opaque ID in parallel.
  // Coalesce all cold/expired callers so this is exactly one project scan,
  // never one scan per element. A force refresh can safely join a scan that is
  // already producing a fresh snapshot.
  const active = catalogInFlight.get(project.id)
  if (active) return active
  const task = scanProject(project).then((next) => {
    cache.set(project.id, next)
    return next
  }).finally(() => {
    if (catalogInFlight.get(project.id) === task) catalogInFlight.delete(project.id)
  })
  catalogInFlight.set(project.id, task)
  return task
}

const COLLECTION_COPY: Record<AssetCollectionV1['id'], [string, string]> = {
  all: ['All visual assets', 'Every supported visual resource in this project.'],
  recent: ['Recently used', 'Assets used in the active design.'],
  'gameplay-hud': ['Gameplay HUD', 'Vitals, currency, run information, inventory and buffs.'],
  modal: ['Modals & controls', 'Panels, tooltips, title plates and button families.'],
  'skill-icons': ['Skill icons', 'Skill art, slots, orbs and cooldown frames.'],
  'chest-states': ['Chest & rewards', 'Chest states, loot cards and reward visuals.'],
  characters: ['Characters', 'Heroes, enemies and portraits.'],
  backgrounds: ['Backgrounds', 'Menus, arenas and world context.'],
  typography: ['Typography', 'Fonts, themes and text styles.'],
  world: ['World', 'Maps, portals and environment sprites.'],
  effects: ['Effects', 'Visual effects and preview-only shaders.'],
  components: ['Components', 'Reusable scenes and general UI components.'],
  other: ['Other', 'Supported visual assets without a stronger semantic match.'],
}

export async function listVisualAssets(project: DiscoveredProject, input: { query?: unknown; category?: unknown; offset?: unknown; limit?: unknown; force?: boolean } = {}): Promise<AssetCatalogV1> {
  const catalog = await fullCatalog(project, input.force)
  const query = typeof input.query === 'string' ? input.query.trim().toLowerCase().slice(0, 120) : ''
  const queryTokens = query.replace(/[^\p{L}\p{N}]+/gu, ' ').trim().split(/\s+/).filter(Boolean)
  const requestedCategory = typeof input.category === 'string' && input.category in COLLECTION_COPY ? input.category as AssetCollectionV1['id'] : 'all'
  const offset = Number.isInteger(input.offset) ? Math.max(0, Number(input.offset)) : 0
  const limit = Number.isInteger(input.limit) ? Math.min(80, Math.max(1, Number(input.limit))) : 48
  const filtered = catalog.assets.filter((asset) => {
    if (requestedCategory !== 'all' && requestedCategory !== 'recent' && asset.category !== requestedCategory) return false
    if (!queryTokens.length) return true
    const searchable = `${asset.path} ${asset.label} ${asset.tags.join(' ')} ${asset.family ?? ''}`.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ')
    return queryTokens.every((token) => searchable.includes(token))
  })
  const collections = (Object.keys(COLLECTION_COPY) as AssetCollectionV1['id'][]).filter((id) => id !== 'recent').map((id) => ({
    id, label: COLLECTION_COPY[id][0], description: COLLECTION_COPY[id][1], count: id === 'all' ? catalog.assets.length : catalog.assets.filter((asset) => asset.category === id).length,
  }))
  return { projectId: project.id, assets: filtered.slice(offset, offset + limit), collections, total: filtered.length, offset, limit, query, category: requestedCategory, scannedAt: catalog.scannedAt }
}

export async function allVisualAssets(project: DiscoveredProject, options: { allowExpiredCatalog?: boolean } = {}): Promise<VisualAssetV1[]> {
  return (await fullCatalog(project, false, options.allowExpiredCatalog === true)).assets
}

export async function resolveVisualAsset(project: DiscoveredProject, assetId: unknown, options: { allowExpiredCatalog?: boolean } = {}): Promise<VisualAssetV1> {
  if (typeof assetId !== 'string' || !assetId) throw new PluginError('ASSET_REQUIRED', 'Select a project asset first.')
  const asset = (await fullCatalog(project, false, options.allowExpiredCatalog === true)).assets.find((candidate) => candidate.id === assetId)
  if (!asset) throw new PluginError('ASSET_NOT_FOUND', 'The selected asset is no longer available. Refresh the asset library.')
  const absolute = path.join(project.root, ...asset.path.split('/'))
  const file = await stat(absolute).catch(() => undefined)
  if (!file?.isFile()) throw new PluginError('ASSET_NOT_FOUND', 'The selected asset is no longer available. Refresh the asset library.')
  await assertRealPathInside(project.root, absolute)
  return asset
}

function placeholderSvg(asset: VisualAssetV1): string {
  const safeLabel = asset.label.replace(/[<>&"']/g, '')
  const safeType = asset.kind.toUpperCase()
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200" viewBox="0 0 320 200"><rect width="320" height="200" rx="18" fill="#18211f"/><rect x="16" y="16" width="288" height="168" rx="14" fill="#22302c" stroke="#45665b"/><text x="28" y="50" fill="#74d6ad" font-family="system-ui" font-size="12" font-weight="700">${safeType}</text><text x="28" y="86" fill="#eef8f3" font-family="system-ui" font-size="16">${safeLabel.slice(0, 27)}</text><text x="28" y="118" fill="#94aaa2" font-family="system-ui" font-size="11">${asset.previewReason?.slice(0, 45) ?? asset.path.slice(0, 45)}</text><path d="M28 151h92" stroke="#d9a84e" stroke-width="4" stroke-linecap="round"/><path d="M28 164h54" stroke="#6d8079" stroke-width="3" stroke-linecap="round"/></svg>`
  return `data:image/svg+xml;base64,${Buffer.from(svg).toString('base64')}`
}

async function pngThumbnail(data: Buffer, maximumDimension: number, signal?: AbortSignal): Promise<Buffer | undefined> {
  if (signal?.aborted) throw new PluginError('REQUEST_CANCELLED', 'The thumbnail request was cancelled.')
  return new Promise<Buffer | undefined>((resolve, reject) => {
    let settled = false
    const worker = new Worker(PNG_THUMBNAIL_WORKER, { eval: true, workerData: { source: data, maximumDimension, pngjsPath } })
    worker.unref()
    const finish = (value?: Buffer, problem?: unknown) => {
      if (settled) return
      settled = true
      clearTimeout(timeout)
      signal?.removeEventListener('abort', abort)
      void worker.terminate()
      if (problem) reject(problem)
      else resolve(value)
    }
    const abort = () => finish(undefined, new PluginError('REQUEST_CANCELLED', 'The thumbnail request was cancelled.'))
    const timeout = setTimeout(() => finish(undefined), THUMBNAIL_TIMEOUT_MS)
    worker.once('message', (value: unknown) => finish(value ? Buffer.from(value as Uint8Array) : undefined))
    worker.once('error', () => finish(undefined))
    worker.once('exit', () => finish(undefined))
    signal?.addEventListener('abort', abort, { once: true })
  })
}

function rememberThumbnail(key: string, value: string): void {
  thumbnailCache.delete(key)
  thumbnailCache.set(key, value)
  while (thumbnailCache.size > THUMBNAIL_CACHE_LIMIT) thumbnailCache.delete(thumbnailCache.keys().next().value!)
}

export async function visualAssetDataUrl(project: DiscoveredProject, asset: VisualAssetV1, maximumDimension?: number, signal?: AbortSignal): Promise<string> {
  if (asset.kind === 'font' && maximumDimension === undefined) {
    const absolute = await assertRealPathInside(project.root, path.join(project.root, ...asset.path.split('/')))
    const data = await readFile(absolute)
    if (data.byteLength > 8 * 1024 * 1024) throw new PluginError('ASSET_TOO_LARGE', `${asset.path} is larger than the 8 MiB full-font limit and cannot be exported faithfully.`)
    const extension = path.posix.extname(asset.path).toLowerCase()
    const mime = extension === '.ttf' ? 'font/ttf' : extension === '.otf' ? 'font/otf' : extension === '.woff' ? 'font/woff' : 'font/woff2'
    return `data:${mime};base64,${data.toString('base64')}`
  }
  if (asset.kind !== 'image') return placeholderSvg(asset)
  const cacheKey = maximumDimension ? `${asset.sha256}:${maximumDimension}` : undefined
  const cached = cacheKey ? thumbnailCache.get(cacheKey) : undefined
  if (cached) {
    rememberThumbnail(cacheKey!, cached)
    return cached
  }
  const absolute = await assertRealPathInside(project.root, path.join(project.root, ...asset.path.split('/')))
  const data = await readFile(absolute)
  if (data.byteLength > 18 * 1024 * 1024) {
    if (maximumDimension === undefined) throw new PluginError('ASSET_TOO_LARGE', `${asset.path} is larger than the 18 MiB full-image limit and cannot be exported faithfully.`)
    return placeholderSvg({ ...asset, previewReason: 'Preview omitted because the source image is larger than 18 MiB.' })
  }
  const extension = path.posix.extname(asset.path).toLowerCase()
  let preview: Buffer<ArrayBufferLike> = data
  if (maximumDimension && extension === '.png' && Math.max(asset.width ?? 0, asset.height ?? 0) > maximumDimension) {
    const resized = await pngThumbnail(data, maximumDimension, signal)
    if (!resized) return placeholderSvg({ ...asset, previewReason: 'A bounded thumbnail could not be prepared in time; the full asset remains available in designs and exports.' })
    preview = resized
  }
  if (maximumDimension && !['.png', '.svg'].includes(extension) && preview.byteLength > 768 * 1024) {
    return placeholderSvg({ ...asset, previewReason: 'Open the design or export to use this large source image at full resolution.' })
  }
  if (extension === '.svg') {
    const source = data.toString('utf8')
    if (/<(?:script|foreignObject)\b|\bon\w+\s*=|(?:href|xlink:href)\s*=\s*["'](?:https?:|\/\/)/i.test(source)) return placeholderSvg({ ...asset, previewReason: 'SVG preview was blocked because it contains active or external content.' })
  }
  const mime = extension === '.png' ? 'image/png' : extension === '.webp' ? 'image/webp' : extension === '.svg' ? 'image/svg+xml' : 'image/jpeg'
  const result = `data:${mime};base64,${preview.toString('base64')}`
  if (cacheKey) rememberThumbnail(cacheKey, result)
  return result
}
