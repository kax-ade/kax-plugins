import { chmod, copyFile, lstat, mkdir, readFile, readdir, readlink, symlink, writeFile } from 'node:fs/promises'
import path from 'node:path'

import type { SceneDiagnostic } from '../shared/types.js'
import { assertRealPathInside, escapeRegExp, portablePath, replaceDirectoryAtomically, safeRelativePath, sha256 } from './fs.js'
import { SKIPPED_DIRECTORIES, type DiscoveredProject } from './projects.js'

const NEVER_COPY_EXTENSIONS = new Set(['.gd', '.cs', '.gdextension', '.dll', '.dylib', '.so', '.pck', '.zip', '.res', '.scn'])
const UNSAFE_RESOURCE_TYPES = new Set(['Script', 'GDScript', 'CSharpScript', 'GDExtension'])
const IMPORTED_CACHE_REFERENCE = /res:\/\/\.godot\/imported\/([^"\],]+)/g
const STATIC_BINDING_METADATA = '_dsh_static_visual_bindings'

export interface StaticScriptBinding {
  exportedProperty: string
  nodePath: string
  targetProperty: 'texture'
}

interface TextSection {
  header: string | null
  lines: string[]
}

function splitSections(source: string): TextSection[] {
  const sections: TextSection[] = []
  let current: TextSection = { header: null, lines: [] }
  for (const line of source.replaceAll('\r\n', '\n').split('\n')) {
    if (line.startsWith('[') && line.endsWith(']')) {
      sections.push(current)
      current = { header: line, lines: [] }
    } else current.lines.push(line)
  }
  sections.push(current)
  return sections
}

function attribute(header: string, name: string): string | undefined {
  return header.match(new RegExp(`(?:^|\\s)${name}=\"([^\"]+)\"`))?.[1]
}

function resourceReference(line: string, kind: 'ExtResource' | 'SubResource', id: string): boolean {
  return new RegExp(`${kind}\\(\"${escapeRegExp(id)}\"\\)`).test(line)
}

/**
 * Recognizes a deliberately small, non-executable subset of GDScript used by
 * reusable UI components: an exported Texture2D copied directly to a child
 * TextureRect's `texture` property. The script is never loaded by Godot.
 */
export function parseStaticScriptBindings(source: string): StaticScriptBinding[] {
  const nodePaths = new Map<string, string>()
  for (const match of source.matchAll(/@onready\s+var\s+([A-Za-z_]\w*)[^=\n]*=\s*\$([A-Za-z0-9_\/]+)/g)) {
    const nodePath = match[2]
    if (nodePath && !nodePath.split('/').includes('..')) nodePaths.set(match[1], nodePath)
  }

  const lines = source.replaceAll('\r\n', '\n').split('\n')
  const bindings: StaticScriptBinding[] = []
  const seen = new Set<string>()
  const addBinding = (exportedProperty: string, variable: string): void => {
    const nodePath = nodePaths.get(variable)
    if (!nodePath) return
    const key = `${exportedProperty}:${nodePath}:texture`
    if (seen.has(key)) return
    seen.add(key)
    bindings.push({ exportedProperty, nodePath, targetProperty: 'texture' })
  }

  for (let index = 0; index < lines.length; index += 1) {
    const declaration = lines[index].match(/^@export(?:\([^\n]*\))?\s+var\s+([A-Za-z_]\w*)\s*:\s*Texture2D\b/)
    if (!declaration) continue
    const exportedProperty = declaration[1]

    let blockEnd = index + 1
    while (blockEnd < lines.length && (/^[\t ]/.test(lines[blockEnd]) || /^\s*(?:#.*)?$/.test(lines[blockEnd]))) blockEnd += 1
    const setterBlock = lines.slice(index + 1, blockEnd).join('\n')
    for (const match of setterBlock.matchAll(/\b([A-Za-z_]\w*)\.texture\s*=\s*value\b/g)) addBinding(exportedProperty, match[1])

    const namedAssignment = new RegExp(`\\b([A-Za-z_]\\w*)\\.texture\\s*=\\s*${exportedProperty}\\b`, 'g')
    for (const match of source.matchAll(namedAssignment)) addBinding(exportedProperty, match[1])
  }
  return bindings
}

async function discoverStaticSceneBindings(projectRoot: string): Promise<Map<string, StaticScriptBinding[]>> {
  const scripts = new Map<string, StaticScriptBinding[]>()
  const scenes = new Map<string, string>()

  async function scan(directory: string): Promise<void> {
    const entries = await readdir(directory, { withFileTypes: true })
    await Promise.all(entries.map(async (entry) => {
      const absolute = path.join(directory, entry.name)
      if (entry.isDirectory() && !entry.isSymbolicLink()) {
        if (!SKIPPED_DIRECTORIES.has(entry.name)) await scan(absolute)
        return
      }
      if (!entry.isFile() || entry.isSymbolicLink()) return
      const relative = portablePath(path.relative(projectRoot, absolute))
      if (entry.name.endsWith('.gd')) {
        const bindings = parseStaticScriptBindings(await readFile(absolute, 'utf8'))
        if (bindings.length > 0) scripts.set(relative, bindings)
      } else if (entry.name.endsWith('.tscn')) scenes.set(relative, await readFile(absolute, 'utf8'))
    }))
  }
  await scan(projectRoot)

  const result = new Map<string, StaticScriptBinding[]>()
  for (const [scenePath, source] of scenes) {
    const sections = splitSections(source)
    const scriptPaths = new Map<string, string>()
    for (const section of sections) {
      if (!section.header?.startsWith('[ext_resource ') || attribute(section.header, 'type') !== 'Script') continue
      const id = attribute(section.header, 'id')
      const resourcePath = attribute(section.header, 'path')
      if (id && resourcePath?.startsWith('res://')) scriptPaths.set(id, resourcePath.slice('res://'.length))
    }
    const root = sections.find((section) => section.header?.startsWith('[node ') && !/\sparent=/.test(section.header))
    const scriptId = root?.lines.join('\n').match(/^script\s*=\s*ExtResource\("([^"]+)"\)/m)?.[1]
    const bindings = scriptId ? scripts.get(scriptPaths.get(scriptId) ?? '') : undefined
    if (bindings?.length) result.set(scenePath, bindings)
  }
  return result
}

export interface SanitizedText {
  source: string
  diagnostics: SceneDiagnostic[]
}

/** Removes every executable resource before Godot is allowed to parse a text scene/resource. */
export function sanitizeGodotText(source: string, relativePath: string, staticSceneBindings = new Map<string, StaticScriptBinding[]>()): SanitizedText {
  const sections = splitSections(source)
  const unsafeExternal = new Set<string>()
  const unsafeSubresources = new Set<string>()
  const externalPaths = new Map<string, string>()
  const diagnostics: SceneDiagnostic[] = []

  for (const section of sections) {
    if (!section.header) continue
    if (section.header.startsWith('[ext_resource ')) {
      const type = attribute(section.header, 'type')
      const resourcePath = attribute(section.header, 'path') ?? ''
      const id = attribute(section.header, 'id')
      const extension = path.posix.extname(resourcePath).toLowerCase()
      if (id && resourcePath.startsWith('res://')) externalPaths.set(id, resourcePath.slice('res://'.length))
      if (id && (UNSAFE_RESOURCE_TYPES.has(type ?? '') || NEVER_COPY_EXTENSIONS.has(extension))) unsafeExternal.add(id)
    } else if (section.header.startsWith('[sub_resource ')) {
      const type = attribute(section.header, 'type')
      const id = attribute(section.header, 'id')
      if (id && UNSAFE_RESOURCE_TYPES.has(type ?? '')) unsafeSubresources.add(id)
    }
  }

  if (unsafeExternal.size > 0 || unsafeSubresources.size > 0) {
    diagnostics.push({
      severity: 'warning',
      code: 'PROJECT_SCRIPT_IGNORED',
      message: `Executable script resources were removed from ${relativePath}; script drawing and runtime behavior are not previewed.`,
      sourcePath: relativePath,
    })
  }

  const output: string[] = []
  let staticBindingCount = 0
  let removedConnections = 0
  for (const section of sections) {
    const header = section.header
    // Signal connections always target script methods, and every script is
    // removed above, so each retained connection would only produce
    // missing-method errors when Godot instantiates the mirrored scene.
    if (header?.startsWith('[connection ')) {
      removedConnections += 1
      continue
    }
    if (header?.startsWith('[ext_resource ')) {
      const id = attribute(header, 'id')
      if (id && unsafeExternal.has(id)) continue
    }
    if (header?.startsWith('[sub_resource ')) {
      const id = attribute(header, 'id')
      if (id && unsafeSubresources.has(id)) continue
    }
    if (header) output.push(header)
    const instanceId = header?.startsWith('[node ') ? header.match(/\sinstance=ExtResource\("([^"]+)"\)/)?.[1] : undefined
    const instanceBindings = staticSceneBindings.get(externalPaths.get(instanceId ?? '') ?? '') ?? []
    const bindingValues: Array<{ binding: StaticScriptBinding; value: string }> = []
    for (const line of section.lines) {
      const trimmed = line.trimStart()
      if (trimmed.startsWith('script =') || trimmed.startsWith('script/source =')) continue
      if ([...unsafeExternal].some((id) => resourceReference(line, 'ExtResource', id))) continue
      if ([...unsafeSubresources].some((id) => resourceReference(line, 'SubResource', id))) continue
      const assignment = line.match(/^([A-Za-z_]\w*)\s*=\s*(.+)$/)
      const binding = assignment ? instanceBindings.find((candidate) => candidate.exportedProperty === assignment[1]) : undefined
      if (binding && assignment) {
        bindingValues.push({ binding, value: assignment[2] })
        continue
      }
      output.push(line)
    }
    if (bindingValues.length > 0) {
      const encoded = bindingValues.map(({ binding, value }) => `{ "nodePath": ${JSON.stringify(binding.nodePath)}, "property": ${JSON.stringify(binding.targetProperty)}, "value": ${value} }`).join(', ')
      output.push(`metadata/${STATIC_BINDING_METADATA} = [${encoded}]`)
      staticBindingCount += bindingValues.length
    }
  }

  if (removedConnections > 0) diagnostics.push({
    severity: 'info',
    code: 'SIGNAL_CONNECTIONS_IGNORED',
    message: `${removedConnections} signal ${removedConnections === 1 ? 'connection was' : 'connections were'} removed from ${relativePath} along with the scripts they call. Reapply the design to the source scene, which still has them.`,
    sourcePath: relativePath,
  })

  if (staticBindingCount > 0) diagnostics.push({
    severity: 'info',
    code: 'STATIC_SCRIPT_BINDING_APPLIED',
    message: `Materialized ${staticBindingCount} serialized Texture2D ${staticBindingCount === 1 ? 'binding' : 'bindings'} without executing project scripts in ${relativePath}.`,
    sourcePath: relativePath,
  })

  return { source: `${output.join('\n').trimEnd()}\n`, diagnostics }
}

const SAFE_PROJECT_KEYS = new Set([
  'config/name',
  'config/features',
  'window/size/viewport_width',
  'window/size/viewport_height',
  'window/size/window_width_override',
  'window/size/window_height_override',
  'window/stretch/mode',
  'window/stretch/aspect',
  'renderer/rendering_method',
  'renderer/rendering_method.mobile',
  'textures/default_filters/use_nearest_mipmap_filter',
  'textures/canvas_textures/default_texture_filter',
  'environment/defaults/default_clear_color',
  // The project-wide UI theme is what makes a preview look like the real
  // game. Both values reference text resources that are themselves sanitized
  // (or passive font assets), so copying the pointers is safe.
  'theme/custom',
  'theme/custom_font',
])

export function sanitizeProjectSettings(source: string): string {
  const allowedSections = new Set(['application', 'display', 'rendering', 'gui'])
  const output = ['; Generated by ui-studio. Do not edit.', 'config_version=5', '']
  let currentSection = ''
  let emittedSection = ''
  for (const line of source.replaceAll('\r\n', '\n').split('\n')) {
    const section = line.match(/^\[([^\]]+)]$/)?.[1]
    if (section !== undefined) {
      currentSection = section
      continue
    }
    if (!allowedSections.has(currentSection)) continue
    const key = line.match(/^([^;=\s][^=]*)\s*=/)?.[1]?.trim()
    if (!key || !SAFE_PROJECT_KEYS.has(key)) continue
    if (emittedSection !== currentSection) {
      output.push(`[${currentSection}]`)
      emittedSection = currentSection
    }
    output.push(line)
  }
  if (!output.some((line) => line === '[rendering]')) output.push('', '[rendering]')
  if (!output.some((line) => line.startsWith('renderer/rendering_method='))) output.push('renderer/rendering_method="gl_compatibility"')
  return `${output.join('\n').trimEnd()}\n`
}

export interface MirrorResult {
  root: string
  diagnostics: SceneDiagnostic[]
  /**
   * SHA-256 of every text source as it was read, before sanitizing. This is
   * the mirror's own record of what the project contained at build time, and
   * it is what staleness must be judged against — mtimes miss content that a
   * backup restore, `tar -x`, `rsync -a` or `cp -p` writes with a preserved
   * timestamp. Binary assets are symlinked and therefore always live.
   */
  sources: Map<string, string>
}

export async function createSafeMirror(project: DiscoveredProject, target: string): Promise<MirrorResult> {
  const diagnostics: SceneDiagnostic[] = []
  const sources = new Map<string, string>()
  const staticSceneBindings = await discoverStaticSceneBindings(project.root)
  await replaceDirectoryAtomically(target, async (temporary) => {
    // Cache entry -> the source asset whose `.import` sidecar named it, so a
    // missing entry can be reported as the asset a designer recognizes rather
    // than as an opaque count.
    const importedCacheFiles = new Map<string, string>()
    // Hash the raw bytes, matching how fingerprints are computed. Hashing the
    // UTF-8 decoding instead would disagree for any file that is not valid
    // UTF-8, and disagreement means rebuilding the mirror on every render.
    const projectBytes = await readFile(path.join(project.root, 'project.godot'))
    sources.set('project.godot', sha256(projectBytes))
    await writeFile(path.join(temporary, 'project.godot'), sanitizeProjectSettings(projectBytes.toString('utf8')), 'utf8')

    async function visit(sourceDirectory: string, targetDirectory: string): Promise<void> {
      await mkdir(targetDirectory, { recursive: true })
      const entries = await readdir(sourceDirectory, { withFileTypes: true })
      await Promise.all(entries.map(async (entry) => {
        if (entry.name === 'project.godot') return
        const sourcePath = path.join(sourceDirectory, entry.name)
        const targetPath = path.join(targetDirectory, entry.name)
        if (entry.isDirectory() && !entry.isSymbolicLink()) {
          if (!SKIPPED_DIRECTORIES.has(entry.name)) await visit(sourcePath, targetPath)
          return
        }
        if (entry.isSymbolicLink()) {
          // Project-controlled symlinks are not followed across the source project boundary.
          const value = await readlink(sourcePath)
          const relative = portablePath(path.relative(project.root, sourcePath))
          diagnostics.push({ severity: 'warning', code: 'SYMLINK_IGNORED', message: `Ignored symlink ${relative} -> ${value}.`, sourcePath: relative })
          return
        }
        if (!entry.isFile()) return
        const extension = path.extname(entry.name).toLowerCase()
        const relative = portablePath(path.relative(project.root, sourcePath))
        if (NEVER_COPY_EXTENSIONS.has(extension)) return
        if (extension === '.import') {
          const metadata = await readFile(sourcePath, 'utf8')
          const owner = relative.slice(0, -'.import'.length)
          for (const match of metadata.matchAll(IMPORTED_CACHE_REFERENCE)) {
            const imported = path.posix.normalize(match[1] ?? '')
            if (imported && imported !== '..' && !imported.startsWith('../') && !path.posix.isAbsolute(imported)) importedCacheFiles.set(imported, owner)
          }
          // Import sidecars are project metadata that Godot may refresh. Copy
          // them into the mirror instead of linking writes back to the source.
          await writeFile(targetPath, metadata, { encoding: 'utf8', mode: 0o444 })
          return
        }
        if (extension === '.tscn' || extension === '.tres') {
          const bytes = await readFile(sourcePath)
          sources.set(relative, sha256(bytes))
          const sanitized = sanitizeGodotText(bytes.toString('utf8'), relative, staticSceneBindings)
          diagnostics.push(...sanitized.diagnostics)
          await writeFile(targetPath, sanitized.source, { encoding: 'utf8', mode: 0o444 })
          return
        }
        try {
          await symlink(sourcePath, targetPath, process.platform === 'win32' ? 'file' : undefined)
        } catch {
          await copyFile(sourcePath, targetPath)
          await chmod(targetPath, 0o444).catch(() => undefined)
        }
      }))
    }

    await visit(project.root, temporary)

    // Runtime ResourceLoader does not import source PNG/SVG/font assets. Copy
    // only cache entries explicitly named by mirrored `.import` sidecars into
    // the temporary project, never the source project's broader `.godot`
    // state. This restores real textures while keeping all cache I/O isolated.
    let copiedImports = 0
    const missingAssets = new Set<string>()
    await Promise.all([...importedCacheFiles].map(async ([relative, owner]) => {
      const sourcePath = path.join(project.root, '.godot', 'imported', ...relative.split('/'))
      const targetPath = path.join(temporary, '.godot', 'imported', ...relative.split('/'))
      const sourceRelative = path.relative(path.join(project.root, '.godot', 'imported'), sourcePath)
      if (sourceRelative.startsWith('..') || path.isAbsolute(sourceRelative)) return
      try {
        const stat = await lstat(sourcePath)
        if (!stat.isFile() || stat.isSymbolicLink()) {
          missingAssets.add(owner)
          return
        }
        await mkdir(path.dirname(targetPath), { recursive: true })
        await copyFile(sourcePath, targetPath)
        await chmod(targetPath, 0o444).catch(() => undefined)
        copiedImports += 1
      } catch {
        missingAssets.add(owner)
      }
    }))
    if (missingAssets.size > 0) {
      // Naming the assets lets a designer see at a glance whether the scene on
      // screen is affected; a bare count reads as an unexplained warning on
      // every scene in the project.
      const listed = [...missingAssets].sort().slice(0, 5)
      const suffix = missingAssets.size > listed.length ? ` and ${missingAssets.size - listed.length} more` : ''
      diagnostics.push({
        severity: 'warning',
        code: 'IMPORTED_ASSET_CACHE_MISSING',
        message: `${missingAssets.size} asset${missingAssets.size === 1 ? '' : 's'} have no import cache and render as placeholders: ${listed.join(', ')}${suffix}. Open the source project in Godot once to import them.`,
      })
    }
    if (copiedImports > 0) diagnostics.push({
      severity: 'info',
      code: 'IMPORTED_ASSET_CACHE_COPIED',
      message: `Loaded ${copiedImports} imported texture/font cache ${copiedImports === 1 ? 'entry' : 'entries'} into the isolated preview project.`,
    })
  })
  return { root: target, diagnostics, sources }
}

/** Captures bundle their resources into scene.tscn. Load only the requested
 * snapshot; background PNGs, exports and historical snapshots are not needed
 * by the worker. Call inside RenderService's per-project preparation queue. */
export async function mirrorCapturedScene(project: DiscoveredProject, mirrorRoot: string, scenePath: string): Promise<{ sha256: string; diagnostics: SceneDiagnostic[] }> {
  safeRelativePath(scenePath, '.tscn')
  if (!/^\.ui-studio\/captures\/[^/]+\/scene\.tscn$/.test(scenePath)) throw new Error('Not a captured scene')
  const source = path.join(project.root, scenePath)
  await assertRealPathInside(project.root, source)
  const bytes = await readFile(source)
  const sanitized = sanitizeGodotText(bytes.toString('utf8'), scenePath)
  const directory = path.join(mirrorRoot, path.dirname(scenePath))
  await mkdir(path.dirname(directory), { recursive: true })
  await replaceDirectoryAtomically(directory, temporary => writeFile(path.join(temporary, 'scene.tscn'), sanitized.source, { encoding: 'utf8', mode: 0o444 }))
  return { sha256: sha256(bytes), diagnostics: sanitized.diagnostics }
}
