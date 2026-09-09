import { randomUUID } from 'node:crypto'
import { mkdir, open, readdir, readFile, realpath, stat } from 'node:fs/promises'
import path from 'node:path'

import type { ProjectSummary, SceneSummary } from '../shared/types.js'
import { PluginError } from './errors.js'
import { assertRealPathInside, escapeRegExp, isPathInside, portablePath, safeRelativePath } from './fs.js'

const SKIPPED_DIRECTORIES = new Set([
  '.git',
  '.godot',
  '.ui-studio',
  'node_modules',
  'vendor',
  'dist',
  'build',
  'bin',
  'obj',
  '.cache',
  '.next',
  'coverage',
  'artifacts',
])

export interface DiscoveredProject extends ProjectSummary {
  root: string
  mainScene?: string
}

function parseQuotedSetting(source: string, key: string): string | undefined {
  const match = source.match(new RegExp(`^${escapeRegExp(key)}\\s*=\\s*\"([^\"]*)\"`, 'm'))
  return match?.[1]
}

function parseViewportSetting(source: string, key: string): number | undefined {
  const value = Number(source.match(new RegExp(`^${escapeRegExp(key)}\\s*=\\s*(\\d+)`, 'm'))?.[1])
  return Number.isInteger(value) && value >= 64 && value <= 4096 ? value : undefined
}

async function projectId(root: string): Promise<string> {
  const directory = path.join(root, '.ui-studio')
  const file = path.join(directory, 'project.json')
  const read = async (): Promise<string | undefined> => {
    try {
      const value = JSON.parse(await readFile(file, 'utf8')) as Record<string, unknown>
      return value.schemaVersion === 1 && typeof value.projectId === 'string' && /^[0-9a-f-]{36}$/.test(value.projectId)
        ? value.projectId
        : undefined
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined
      throw new PluginError('PROJECT_METADATA_INVALID', 'The project design metadata is not valid JSON.', [String(error)])
    }
  }
  const existing = await read()
  if (existing) return existing
  await mkdir(directory, { recursive: true })
  const created = randomUUID()
  try {
    const handle = await open(file, 'wx')
    try {
      await handle.writeFile(`${JSON.stringify({ schemaVersion: 1, projectId: created, createdAt: new Date().toISOString() }, null, 2)}\n`)
      await handle.sync()
    } finally { await handle.close() }
    return created
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'EEXIST') throw error
    const raced = await read()
    if (raced) return raced
    throw new PluginError('PROJECT_METADATA_INVALID', 'The project design metadata is invalid.')
  }
}

function parseProject(root: string, cwd: string, source: string, id: string): DiscoveredProject | undefined {
  const relativePath = portablePath(path.relative(cwd, root)) || '.'
  const mainValue = parseQuotedSetting(source, 'run/main_scene')
  const mainScene = mainValue?.startsWith('res://') ? safeRelativePath(mainValue.slice(6), '.tscn') : undefined
  const featureMatch = source.match(/config\/features\s*=\s*PackedStringArray\(([^)]*)\)/)
  const feature = featureMatch?.[1].match(/\"(4(?:\.[0-9]+)?)\"/)?.[1]
  // Godot 3 and ambiguous projects must not be advertised: the renderer only
  // supports projects that explicitly declare a Godot 4 feature version.
  if (!feature) return undefined
  const viewportWidth = parseViewportSetting(source, 'window/size/viewport_width')
  const viewportHeight = parseViewportSetting(source, 'window/size/viewport_height')
  return {
    id,
    root,
    relativePath,
    name: parseQuotedSetting(source, 'config/name') || path.basename(root),
    godotVersion: feature,
    mainScene,
    viewport: viewportWidth && viewportHeight ? { width: viewportWidth, height: viewportHeight } : undefined,
  }
}

export async function discoverProjects(cwd: string, maxDepth = 3): Promise<DiscoveredProject[]> {
  const authoritativeCwd = await realpath(cwd)
  const results: DiscoveredProject[] = []
  const seen = new Set<string>()

  async function visit(directory: string, depth: number): Promise<void> {
    if (depth > maxDepth) return
    const realDirectory = await realpath(directory)
    if (!isPathInside(authoritativeCwd, realDirectory) || seen.has(realDirectory)) return
    seen.add(realDirectory)

    const entries = await readdir(realDirectory, { withFileTypes: true })
    const projectEntry = entries.find((entry) => entry.isFile() && entry.name === 'project.godot')
    if (projectEntry) {
      const source = await readFile(path.join(realDirectory, 'project.godot'), 'utf8')
      const featureMatch = source.match(/config\/features\s*=\s*PackedStringArray\(([^)]*)\)/)
      if (!featureMatch?.[1].match(/\"(4(?:\.[0-9]+)?)\"/)) return
      const project = parseProject(realDirectory, authoritativeCwd, source, await projectId(realDirectory))
      if (project) results.push(project)
      return
    }
    if (depth === maxDepth) return

    await Promise.all(entries
      .filter((entry) => entry.isDirectory() && !entry.isSymbolicLink() && !SKIPPED_DIRECTORIES.has(entry.name))
      .map((entry) => visit(path.join(realDirectory, entry.name), depth + 1)))
  }

  await visit(authoritativeCwd, 0)
  return results.sort((a, b) => a.relativePath.localeCompare(b.relativePath))
}

// Previews arrive at typing cadence and each RPC re-resolves its project; a
// short-lived cache keeps that from walking the workspace on every keystroke.
// Fingerprints still guard exports, so a few seconds of staleness is safe.
const PROJECT_CACHE_TTL_MS = 3_000
const projectCache = new Map<string, { expires: number; projects: DiscoveredProject[] }>()

export async function resolveProject(cwd: string, projectId: unknown): Promise<DiscoveredProject> {
  if (typeof projectId !== 'string') throw new PluginError('PROJECT_REQUIRED', 'Select a Godot project first.')
  const cached = projectCache.get(cwd)
  let projects = cached && cached.expires > Date.now() ? cached.projects : undefined
  let project = projects?.find((candidate) => candidate.id === projectId)
  if (!project) {
    projects = await discoverProjects(cwd)
    projectCache.set(cwd, { expires: Date.now() + PROJECT_CACHE_TTL_MS, projects })
    project = projects.find((candidate) => candidate.id === projectId)
  }
  if (!project) throw new PluginError('PROJECT_NOT_FOUND', 'The selected project is no longer available in this workspace.')
  await assertRealPathInside(cwd, project.root)
  return project
}

export async function listScenes(project: DiscoveredProject): Promise<SceneSummary[]> {
  const sources = new Map<string, string>()

  async function visit(directory: string): Promise<void> {
    const entries = await readdir(directory, { withFileTypes: true })
    await Promise.all(entries.map(async (entry) => {
      if (entry.isDirectory() && !entry.isSymbolicLink() && !SKIPPED_DIRECTORIES.has(entry.name)) {
        await visit(path.join(directory, entry.name))
      } else if (entry.isFile() && entry.name.toLowerCase().endsWith('.tscn')) {
        const absolute = path.join(directory, entry.name)
        const relative = portablePath(path.relative(project.root, absolute))
        sources.set(relative, await readFile(absolute, 'utf8'))
      }
    }))
  }

  await visit(project.root)
  const available = new Set(sources.keys())
  const suggestionRank = (value: string): number => /(?:^|\/)HUD\.tscn$/i.test(value) ? 0 : /(?:^|\/)UI\//i.test(value) ? 1 : 2
  const sortSuggestions = (values: string[]): string[] => [...new Set(values)]
    .sort((a, b) => suggestionRank(a) - suggestionRank(b) || a.localeCompare(b))
    .slice(0, 8)
  const scenes = await Promise.all([...sources].map(async ([scenePath, source]): Promise<SceneSummary> => {
    const nodeCount = [...source.matchAll(/^\[node\s/gm)].length
    const scriptResource = [...source.matchAll(/^\[ext_resource\s[^\]]*type="Script"[^\]]*path="res:\/\/([^"]+)"[^\]]*\]/gm)][0]?.[1]
      ?? [...source.matchAll(/^\[ext_resource\s[^\]]*path="res:\/\/([^"]+)"[^\]]*type="Script"[^\]]*\]/gm)][0]?.[1]
    const runtimeBuilt = Boolean(scriptResource && nodeCount <= 1)
    let suggestedScenes: string[] | undefined
    if (runtimeBuilt && scriptResource) {
      const script = await readFile(path.join(project.root, ...scriptResource.split('/')), 'utf8').catch(() => '')
      suggestedScenes = sortSuggestions([...script.matchAll(/res:\/\/([^"'\n]+\.tscn)/g)].map((match) => match[1])
        .filter((candidate) => candidate !== scenePath && available.has(candidate)))
    }
    return {
      path: scenePath,
      name: path.posix.basename(scenePath, '.tscn'),
      isMain: scenePath === project.mainScene,
      ...(runtimeBuilt ? { runtimeBuilt: true } : {}),
      ...(suggestedScenes?.length ? { suggestedScenes } : {}),
    }
  }))
  // A main scene often instantiates a runtime-built arena, whose script then
  // instantiates the actual HUD. One conservative static hop makes that HUD
  // directly reachable without pretending to execute either script.
  const directByPath = new Map(scenes.map((scene) => [scene.path, scene]))
  const withRuntimeChildren = scenes.map((scene): SceneSummary => {
    if (!scene.runtimeBuilt || !scene.suggestedScenes?.length) return scene
    const nested = scene.suggestedScenes.flatMap((candidate) => directByPath.get(candidate)?.runtimeBuilt
      ? directByPath.get(candidate)?.suggestedScenes ?? []
      : [])
    const suggestedScenes = sortSuggestions([...scene.suggestedScenes, ...nested].filter((candidate) => candidate !== scene.path))
    return { ...scene, ...(suggestedScenes.length ? { suggestedScenes } : {}) }
  })
  return withRuntimeChildren.sort((a, b) => Number(b.isMain) - Number(a.isMain) || a.path.localeCompare(b.path))
}

export async function resolveScene(project: DiscoveredProject, scenePathValue: unknown): Promise<{ path: string; absolute: string }> {
  const scenePath = safeRelativePath(scenePathValue, '.tscn')
  const absolute = path.join(project.root, ...scenePath.split('/'))
  const fileStat = await stat(absolute).catch(() => undefined)
  if (!fileStat?.isFile()) throw new PluginError('SCENE_NOT_FOUND', 'The selected text scene no longer exists.')
  const realScene = await assertRealPathInside(project.root, absolute)
  return { path: scenePath, absolute: realScene }
}

export { SKIPPED_DIRECTORIES }
