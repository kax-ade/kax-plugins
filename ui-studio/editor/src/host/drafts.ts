import { randomBytes } from 'node:crypto'
import { rename } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

import type { GodotLayoutPatchV1 } from '../shared/types.js'
import { validatePatch } from '../shared/operations.js'
import { PluginError } from './errors.js'
import { atomicWriteJson, readJsonIfExists, sha256 } from './fs.js'
import type { DiscoveredProject } from './projects.js'

function draftRoot(project: DiscoveredProject): string {
  const dshHome = process.env.DSH_HOME || path.join(os.homedir(), '.dsh')
  return path.join(dshHome, 'ui-studio', 'drafts', project.id)
}

export function draftFile(project: DiscoveredProject, scenePath: string): string {
  return path.join(draftRoot(project), `${sha256(scenePath)}.json`)
}

export interface LoadedDraft {
  draft?: GodotLayoutPatchV1
  /** Set when a draft existed but could not be used; the file has been moved aside. */
  discarded?: { reason: string; movedTo: string }
}

/**
 * A draft is convenience state, not the source of truth, so an unusable one
 * must never block opening the scene. It used to throw — which left the scene
 * permanently unopenable, with the in-app remedies ("Reload & rebase draft",
 * "Reset draft") both unreachable because they need a loaded scene. The file
 * is moved aside rather than deleted so a hand-editable design is recoverable.
 */
export async function loadDraft(project: DiscoveredProject, scenePath: string): Promise<LoadedDraft> {
  const file = draftFile(project, scenePath)
  let value: unknown
  try {
    value = await readJsonIfExists<unknown>(file)
  } catch (error) {
    return { discarded: await quarantineDraft(file, `The draft file is not valid JSON: ${error instanceof Error ? error.message : String(error)}`) }
  }
  if (value === undefined) return {}
  try {
    validatePatch(value)
    if (value.projectId !== project.id || value.scenePath !== scenePath) throw new Error('The draft belongs to a different project or scene.')
    return { draft: value }
  } catch (error) {
    return { discarded: await quarantineDraft(file, error instanceof Error ? error.message : String(error)) }
  }
}

async function quarantineDraft(file: string, reason: string): Promise<{ reason: string; movedTo: string }> {
  const movedTo = `${file}.unreadable-${randomBytes(4).toString('hex')}`
  await rename(file, movedTo).catch(() => undefined)
  return { reason, movedTo }
}

export async function saveDraft(project: DiscoveredProject, scenePath: string, value: unknown): Promise<GodotLayoutPatchV1> {
  try { validatePatch(value) } catch (error) {
    throw new PluginError('PATCH_INVALID', 'The design patch is invalid.', [error instanceof Error ? error.message : String(error)])
  }
  if (value.projectId !== project.id || value.scenePath !== scenePath) throw new PluginError('PATCH_TARGET_MISMATCH', 'The patch does not belong to the selected project and scene.')
  const updated = { ...value, updatedAt: new Date().toISOString() }
  await atomicWriteJson(draftFile(project, scenePath), updated)
  return updated
}
