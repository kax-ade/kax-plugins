import { readFile } from 'node:fs/promises'
import path from 'node:path'

import type { SourceFingerprint } from '../shared/types.js'
import { portablePath, safeRelativePath, sha256 } from './fs.js'
import type { DiscoveredProject } from './projects.js'

// Text scenes and text resources can both restyle the rendered output, so a
// design's base fingerprint follows `.tscn` and `.tres` references
// recursively. Binary formats are excluded from previews entirely.
const RESOURCE_REFERENCE = /path\s*=\s*\"res:\/\/([^\"]+\.(?:tscn|tres))\"/g
const PROJECT_THEME_REFERENCE = /^theme\/custom(?:_font)?\s*=\s*\"res:\/\/([^\"]+\.(?:tres|theme))\"/gm

export async function sceneFingerprint(project: DiscoveredProject, scenePath: string): Promise<SourceFingerprint[]> {
  const queue = [safeRelativePath(scenePath, '.tscn')]
  const files = new Set<string>(['project.godot'])

  // The project-wide theme changes how every Control renders even though no
  // scene references it directly.
  try {
    const projectSource = await readFile(path.join(project.root, 'project.godot'), 'utf8')
    for (const match of projectSource.matchAll(PROJECT_THEME_REFERENCE)) {
      try { queue.push(safeRelativePath(match[1])) } catch { /* reported by Godot during preview */ }
    }
  } catch { /* a missing project.godot fails later with a clearer error */ }

  const target = queue[0]
  while (queue.length > 0) {
    const relative = queue.shift()!
    if (files.has(relative)) continue
    let source: string
    try {
      source = await readFile(path.join(project.root, ...relative.split('/')), 'utf8')
    } catch (error) {
      // A dangling dependency surfaces as a Godot diagnostic during preview,
      // and a file that cannot be read cannot change under the design. The
      // scene being designed is different: silently dropping it would let the
      // fingerprint describe a scene nobody can open.
      if (relative === target) throw error
      continue
    }
    files.add(relative)
    for (const match of source.matchAll(RESOURCE_REFERENCE)) {
      try {
        const dependency = safeRelativePath(match[1])
        if (!files.has(dependency)) queue.push(dependency)
      } catch {
        // Invalid resource references are reported by Godot during preview.
      }
    }
  }

  return Promise.all([...files].sort().map(async (relative) => ({
    path: portablePath(relative),
    sha256: sha256(await readFile(path.join(project.root, ...relative.split('/')))),
  })))
}

export function fingerprintsEqual(a: SourceFingerprint[], b: SourceFingerprint[]): boolean {
  return a.length === b.length && a.every((value, index) => value.path === b[index]?.path && value.sha256 === b[index]?.sha256)
}
