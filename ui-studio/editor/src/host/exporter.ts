import { mkdir, readFile } from 'node:fs/promises'
import path from 'node:path'

import type { ExportResult, GodotLayoutPatchV1, PreviewContextCatalogV1, RenderedScene, SourceFingerprint } from '../shared/types.js'
import { validatePatch } from '../shared/operations.js'
import { PluginError } from './errors.js'
import { fingerprintsEqual, sceneFingerprint } from './fingerprint.js'
import { assertRealPathInside, atomicWriteFile, atomicWriteJson, portablePath, safeRelativePath, sha256 } from './fs.js'
import { generateAgentInstructions, generateAgentPrompt, generateCaptureInstructions } from './instructions.js'
import type { DiscoveredProject } from './projects.js'
import type { RenderService } from './render-service.js'

function pngFromDataUrl(value: string): Buffer {
  const match = value.match(/^data:image\/png;base64,(.+)$/s)
  if (!match) throw new PluginError('INVALID_PREVIEW', 'Godot returned an invalid PNG preview.')
  return Buffer.from(match[1], 'base64')
}

export async function exportDesign(input: {
  project: DiscoveredProject
  scenePath: string
  layoutId?: string
  patchValue: unknown
  renderService: RenderService
  signal?: AbortSignal
  context?: PreviewContextCatalogV1
  reviewOnly?: boolean
}): Promise<ExportResult> {
  try { validatePatch(input.patchValue) } catch (error) { throw new PluginError('PATCH_INVALID', 'The design patch is invalid.', [String(error)]) }
  const patch: GodotLayoutPatchV1 = input.patchValue
  if (patch.projectId !== input.project.id || patch.scenePath !== input.scenePath) throw new PluginError('PATCH_TARGET_MISMATCH', 'The patch does not match the selected scene.')
  const currentFingerprint = await sceneFingerprint(input.project, input.scenePath)
  if (!fingerprintsEqual(patch.baseFingerprint, currentFingerprint)) {
    throw new PluginError('SOURCE_CHANGED', 'The project or scene changed after this design was opened. Reload before exporting.', currentFingerprint.map((item) => `${item.path}: ${item.sha256}`))
  }
  let capture: { sourceScene: string; sourceFingerprint: SourceFingerprint[] } | undefined
  const changedSources: string[] = []
  if (/^\.ui-studio\/captures\/[^/]+\/scene\.tscn$/.test(input.scenePath)) {
    const manifestPath = path.join(input.project.root, path.dirname(input.scenePath), 'capture.json')
    await assertRealPathInside(input.project.root, manifestPath)
    capture = JSON.parse(await readFile(manifestPath, 'utf8'))
    if (!capture || typeof capture.sourceScene !== 'string' || !Array.isArray(capture.sourceFingerprint) || !capture.sourceFingerprint.length) throw new PluginError('CAPTURE_INVALID', 'The original source information is missing. Capture the game again.')
    safeRelativePath(capture.sourceScene, '.tscn')
    for (const item of capture.sourceFingerprint) {
      const source = path.join(input.project.root, safeRelativePath(item.path))
      try {
        await assertRealPathInside(input.project.root, source)
        if (sha256(await readFile(source)) !== item.sha256) throw new Error('Source differs')
      } catch {
        changedSources.push(item.path)
      }
    }
    if (changedSources.length && !input.reviewOnly) throw new PluginError('SOURCE_CHANGED', 'The original game changed after capture. Export the saved changes for review, or start a new capture.', changedSources)
  }

  const before = await input.renderService.render(input.project, input.scenePath, patch.viewport, undefined, input.signal, input.context)
  const after = await input.renderService.render(input.project, input.scenePath, patch.viewport, patch, input.signal, input.context)
  // An error-severity diagnostic means the preview knows it does not match the
  // design it was handed. Shipping that package would hand an agent a patch
  // that disagrees with its own reference images.
  // `PATCH_NODE_MISSING` is only a warning to the renderer — the scene still
  // draws — but for an export it means an operation never landed, so the
  // package would ship without the change it describes.
  const errors = after.snapshot.diagnostics.filter((item) => item.severity === 'error' || item.code === 'PATCH_NODE_MISSING')
  if (errors.length > 0) {
    throw new PluginError(
      'DESIGN_NOT_REPRODUCIBLE',
      'The preview could not reproduce this design, so the exported package would contradict its own images. Resolve the reported problems first.',
      errors.map((item) => `${item.code}${item.nodePath ? ` (${item.nodePath})` : ''}: ${item.message}`),
    )
  }
  if (capture) return writeExport(input.project, input.scenePath, patch, before, after, generateCaptureInstructions(patch, after.snapshot, capture.sourceScene, capture.sourceFingerprint, input.reviewOnly === true), input.layoutId, { sourceFingerprint: capture.sourceFingerprint, changedSources, reviewOnly: input.reviewOnly === true })
  // The instructions describe where each block goes, which only the scene's
  // own text can settle.
  const sceneSource = await readFile(path.join(input.project.root, ...input.scenePath.split('/')), 'utf8')
  const instructions = generateAgentInstructions(patch, after.snapshot, sceneSource)
  // A row the plugin cannot turn into a faithful `.tscn` edit must stop the
  // export. Guessing produced confident, unfollowable instructions — the
  // failure mode that survived six review rounds precisely because the package
  // still looked complete.
  if (instructions.unresolved.length > 0) {
    throw new PluginError(
      'DESIGN_NOT_WRITABLE',
      'Part of this design cannot be written into the scene file, so the exported package would not reproduce it. The details below say which nodes and why.',
      [...new Set(instructions.unresolved)],
    )
  }
  const contextNote = after.snapshot.previewContext?.sourcePath
    ? `\n## Read-only preview context\n\nThe screenshots place \`${after.snapshot.previewContext.sourcePath}\` behind the target scene for visual context only. Do not add it to \`${input.scenePath}\`, emit patch operations for it, or modify that background asset.\n`
    : ''
  return writeExport(input.project, input.scenePath, patch, before, after, `${instructions.markdown}${contextNote}`, input.layoutId)
}

async function writeExport(project: DiscoveredProject, scenePath: string, patch: GodotLayoutPatchV1, before: RenderedScene, after: RenderedScene, instructions: string, layoutId?: string, capture?: { sourceFingerprint: SourceFingerprint[]; changedSources: string[]; reviewOnly: boolean }): Promise<ExportResult> {
  const sceneWithoutExtension = scenePath.startsWith('.ui-studio/captures/')
    ? `runtime-exports/${path.posix.basename(path.posix.dirname(scenePath))}`
    : scenePath.slice(0, -'.tscn'.length)
  const directory = path.join(project.root, '.ui-studio', ...`${sceneWithoutExtension}${layoutId ? `-${sha256(layoutId).slice(0, 16)}` : ''}${capture?.reviewOnly ? '-review' : ''}`.split('/'))
  try {
    await mkdir(directory, { recursive: true })
  } catch (error) {
    // A read-only project or a permission bit would otherwise surface a raw
    // errno plus an absolute host path in the design tab.
    throw new PluginError('EXPORT_NOT_WRITABLE', `The design package could not be written to ${portablePath(path.relative(project.root, directory))} inside the project. Check that the project directory is writable.`, [String(error)])
  }
  const files = {
    patch: path.join(directory, 'layout.patch.json'),
    snapshot: path.join(directory, 'scene.snapshot.json'),
    instructions: path.join(directory, 'agent-instructions.md'),
    before: path.join(directory, 'before.png'),
    after: path.join(directory, 'after.png'),
    ...(capture ? { sourceFingerprints: path.join(directory, 'source-fingerprints.json') } : {}),
  }
  try {
    await Promise.all([
      atomicWriteJson(files.patch, patch),
      atomicWriteJson(files.snapshot, after.snapshot),
      atomicWriteFile(files.instructions, instructions),
      atomicWriteFile(files.before, pngFromDataUrl(before.imageDataUrl)),
      atomicWriteFile(files.after, pngFromDataUrl(after.imageDataUrl)),
      ...(capture && files.sourceFingerprints ? [atomicWriteJson(files.sourceFingerprints, { fingerprints: capture.sourceFingerprint, changedSinceCapture: capture.changedSources })] : []),
    ])
  } catch (error) {
    if (error instanceof PluginError) throw error
    throw new PluginError('EXPORT_NOT_WRITABLE', 'The design package could not be written into the project. Check that the project directory is writable.', [String(error)])
  }
  const relativeDirectory = portablePath(path.relative(project.root, directory))
  return { directory, files, ...(capture?.reviewOnly ? { reviewOnly: true } : {}), agentPrompt: capture?.reviewOnly
    ? `Review the saved Godot layout in \`${relativeDirectory}/agent-instructions.md\`. Do not edit game files. Compare the original source fingerprints with the current game, map the saved operations to current UI creation sites, and report conflicts and a proposed reconciliation.`
    : generateAgentPrompt(relativeDirectory) }
}
