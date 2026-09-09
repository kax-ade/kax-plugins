import type {
  DesignAnchorsV1,
  DesignElementV1,
  DesignLintIssueV1,
  DesignLintReportV1,
  GodotScreenDesignV1,
  VisualAssetV1,
} from './types.js'
import { PLUGIN_VERSION, SCREEN_DESIGN_SCHEMA_VERSION } from './types.js'

const ELEMENT_KINDS = new Set(['image', 'scene-instance', 'text', 'rectangle', 'panel', 'button', 'group'])
const GODOT_TYPES = new Set(['TextureRect', 'Sprite2D', 'Label', 'ColorRect', 'PanelContainer', 'Button', 'Node2D', 'Control'])
const KIND_TYPES: Record<string, Set<string>> = {
  image: new Set(['TextureRect', 'Sprite2D']), 'scene-instance': new Set(['Control', 'Node2D']), text: new Set(['Label']), rectangle: new Set(['ColorRect']), panel: new Set(['PanelContainer']), button: new Set(['Button']), group: new Set(['Control', 'Node2D']),
}

function record(value: unknown): Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) throw new Error('Expected an object.')
  return value as Record<string, unknown>
}

function finite(value: unknown, name: string): number {
  if (typeof value !== 'number' || !Number.isFinite(value)) throw new Error(`${name} must be finite.`)
  return value
}

export function defaultAnchors(preset: DesignAnchorsV1['preset'] = 'top-left'): DesignAnchorsV1 {
  const points: Record<DesignAnchorsV1['preset'], [number, number, number, number]> = {
    'top-left': [0, 0, 0, 0], 'top-center': [.5, 0, .5, 0], 'top-right': [1, 0, 1, 0],
    center: [.5, .5, .5, .5], 'bottom-left': [0, 1, 0, 1], 'bottom-center': [.5, 1, .5, 1],
    'bottom-right': [1, 1, 1, 1], 'full-rect': [0, 0, 1, 1], custom: [0, 0, 0, 0],
  }
  const [left, top, right, bottom] = points[preset]
  return { left, top, right, bottom, preset }
}

export function validateScreenDesign(value: unknown): asserts value is GodotScreenDesignV1 {
  const design = record(value)
  if (design.schemaVersion !== SCREEN_DESIGN_SCHEMA_VERSION) throw new Error('Unsupported screen design schemaVersion.')
  for (const key of ['pluginVersion', 'id', 'projectId', 'name', 'pageKind', 'createdAt', 'updatedAt'] as const) {
    if (typeof design[key] !== 'string' || design[key] === '') throw new Error(`Design field ${key} is required.`)
  }
  const viewport = record(design.viewport)
  const width = finite(viewport.width, 'viewport.width')
  const height = finite(viewport.height, 'viewport.height')
  if (!Number.isInteger(width) || !Number.isInteger(height) || width < 64 || height < 64 || width > 4096 || height > 4096) throw new Error('Design viewport is invalid.')
  const safeArea = record(design.safeArea)
  const safeLeft = finite(safeArea.left, 'safeArea.left')
  const safeTop = finite(safeArea.top, 'safeArea.top')
  const safeRight = finite(safeArea.right, 'safeArea.right')
  const safeBottom = finite(safeArea.bottom, 'safeArea.bottom')
  if (safeLeft < 0 || safeTop < 0 || safeLeft >= safeRight || safeTop >= safeBottom || safeRight > width || safeBottom > height) throw new Error('Design safeArea must be ordered and contained by the viewport.')
  if (!Array.isArray(design.baseFingerprint)) throw new Error('Design baseFingerprint is invalid.')
  if (!Array.isArray(design.elements)) throw new Error('Design elements must be an array.')
  const ids = new Set<string>()
  for (const raw of design.elements) {
    const element = record(raw)
    if (typeof element.id !== 'string' || !element.id || ids.has(element.id)) throw new Error('Design element IDs must be unique non-empty strings.')
    ids.add(element.id)
    if (typeof element.name !== 'string' || !element.name) throw new Error(`Element ${element.id} has no name.`)
    if (!ELEMENT_KINDS.has(String(element.kind)) || !GODOT_TYPES.has(String(element.godotType)) || !KIND_TYPES[String(element.kind)]?.has(String(element.godotType))) throw new Error(`Element ${element.id} has an unsupported kind or Godot type.`)
    for (const key of ['x', 'y', 'width', 'height', 'rotation', 'opacity', 'zIndex'] as const) finite(element[key], `${element.id}.${key}`)
    if ((element.width as number) <= 0 || (element.height as number) <= 0) throw new Error(`Element ${element.id} must have positive dimensions.`)
    if ((element.opacity as number) < 0 || (element.opacity as number) > 1) throw new Error(`Element ${element.id} opacity must be from 0 to 1.`)
    if (element.fontSize !== undefined && finite(element.fontSize, `${element.id}.fontSize`) <= 0) throw new Error(`Element ${element.id}.fontSize must be positive.`)
    for (const key of ['visible', 'locked', 'contextOnly'] as const) if (typeof element[key] !== 'boolean') throw new Error(`Element ${element.id}.${key} must be boolean.`)
    if (!Array.isArray(element.childIds) || element.childIds.some((item) => typeof item !== 'string') || new Set(element.childIds).size !== element.childIds.length) throw new Error(`Element ${element.id} childIds are invalid.`)
    const anchors = record(element.anchors)
    for (const edge of ['left', 'top', 'right', 'bottom'] as const) {
      const anchor = finite(anchors[edge], `${element.id}.anchors.${edge}`)
      if (anchor < 0 || anchor > 1) throw new Error(`Element ${element.id} anchors must be from 0 to 1.`)
    }
  }
  const elements = design.elements as unknown as Array<Record<string, unknown>>
  const byId = new Map(elements.map((element) => [element.id as string, element]))
  for (const raw of elements) {
    if (raw.parentId !== null && (typeof raw.parentId !== 'string' || !ids.has(raw.parentId))) throw new Error(`Element ${raw.id} references a missing parent.`)
    if (typeof raw.parentId === 'string' && !(byId.get(raw.parentId)?.childIds as string[]).includes(raw.id as string)) throw new Error(`Element ${raw.id} and parent ${raw.parentId} disagree about their hierarchy.`)
    if ((raw.childIds as string[]).some((childId) => !ids.has(childId))) throw new Error(`Element ${raw.id} references a missing child.`)
    for (const childId of raw.childIds as string[]) if (byId.get(childId)?.parentId !== raw.id) throw new Error(`Element ${raw.id} and child ${childId} disagree about their hierarchy.`)
    const seen = new Set<string>([raw.id as string])
    let parentId = raw.parentId as string | null
    while (parentId) {
      if (seen.has(parentId)) throw new Error(`Element ${raw.id} participates in a hierarchy cycle.`)
      seen.add(parentId)
      parentId = byId.get(parentId)?.parentId as string | null
    }
  }
}

function hexRgb(value: string | undefined): [number, number, number] | undefined {
  const match = value?.match(/^#([0-9a-f]{6})$/i)
  if (!match) return undefined
  const raw = Number.parseInt(match[1], 16)
  return [(raw >> 16) & 255, (raw >> 8) & 255, raw & 255]
}

function luminance(rgb: [number, number, number]): number {
  const linear = rgb.map((value) => {
    const normalized = value / 255
    return normalized <= .03928 ? normalized / 12.92 : ((normalized + .055) / 1.055) ** 2.4
  })
  return .2126 * linear[0] + .7152 * linear[1] + .0722 * linear[2]
}

function contrast(left: [number, number, number], right: [number, number, number]): number {
  const a = luminance(left)
  const b = luminance(right)
  return (Math.max(a, b) + .05) / (Math.min(a, b) + .05)
}

function intersects(a: DesignElementV1, b: DesignElementV1): boolean {
  return a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y
}

/** Deterministic preflight. Warnings remain exportable; errors are fail-closed. */
export function lintScreenDesign(design: GodotScreenDesignV1, assets: VisualAssetV1[]): DesignLintReportV1 {
  validateScreenDesign(design)
  const issues: DesignLintIssueV1[] = []
  const assetsById = new Map(assets.map((asset) => [asset.id, asset]))
  const add = (issue: Omit<DesignLintIssueV1, 'id'>) => issues.push({ id: `lint-${issues.length + 1}`, ...issue })
  const editable = design.elements.filter((element) => element.visible && !element.contextOnly)
  for (const element of design.elements) {
    const asset = element.assetId ? assetsById.get(element.assetId) : undefined
    if (element.assetId && !asset) add({ severity: 'error', code: 'MISSING_ASSET', message: `${element.name} references an asset that is no longer in the project.`, elementIds: [element.id] })
    if (!element.assetId && element.assetPath) add({ severity: 'error', code: 'ASSET_PATH_MISMATCH', message: `${element.name} has an unbound asset path. Choose the asset again from the project library.`, elementIds: [element.id] })
    if (asset && element.assetPath !== asset.canonicalPath) add({ severity: 'error', code: 'ASSET_PATH_MISMATCH', message: `${element.name} does not match the canonical path bound to its asset ID.`, elementIds: [element.id] })
    if (asset && ((element.kind === 'image' && asset.kind !== 'image') || (element.kind === 'scene-instance' && asset.kind !== 'scene') || (element.kind === 'button' && element.assetId && asset.kind !== 'image'))) {
      add({ severity: 'error', code: 'UNSUPPORTED_ELEMENT', message: `${element.name} cannot use a ${asset.kind} asset as a ${element.godotType}.`, elementIds: [element.id] })
    }
    if ((element.kind === 'image' || element.kind === 'scene-instance') && !element.assetId) add({ severity: 'error', code: 'MISSING_ASSET', message: `${element.name} needs a project asset.`, elementIds: [element.id] })
    if (element.fontAssetId) {
      const font = assetsById.get(element.fontAssetId)
      if (!font) add({ severity: 'error', code: 'MISSING_ASSET', message: `${element.name} references a font that is no longer in the project.`, elementIds: [element.id] })
      else if (font.kind !== 'font') add({ severity: 'error', code: 'UNSUPPORTED_ELEMENT', message: `${element.name} font ID does not identify a font asset.`, elementIds: [element.id] })
    }
    for (const [state, assetId] of Object.entries(element.stateAssets ?? {})) {
      if (!assetId) continue
      const stateAsset = assetsById.get(assetId)
      if (!stateAsset) add({ severity: 'error', code: 'MISSING_ASSET', message: `${element.name} ${state} state asset is no longer in the project.`, elementIds: [element.id] })
      else if (stateAsset.kind !== 'image') add({ severity: 'error', code: 'UNSUPPORTED_ELEMENT', message: `${element.name} ${state} state must use an image asset.`, elementIds: [element.id] })
    }
    if (element.kind === 'button' && (element.assetId || Object.values(element.stateAssets ?? {}).some(Boolean)) && ['normal', 'hover', 'pressed', 'disabled'].some((state) => !element.stateAssets?.[state as keyof NonNullable<DesignElementV1['stateAssets']>])) {
      add({ severity: 'error', code: 'UNSUPPORTED_ELEMENT', message: `${element.name} needs a complete normal, hover, pressed and disabled project asset family.`, elementIds: [element.id] })
    }
    if (element.x < 0 || element.y < 0 || element.x + element.width > design.viewport.width || element.y + element.height > design.viewport.height) {
      add({ severity: 'error', code: 'OUT_OF_BOUNDS', message: `${element.name} extends outside the ${design.viewport.width}×${design.viewport.height} viewport.`, elementIds: [element.id] })
    } else if (!element.contextOnly && !element.locked && (element.x < design.safeArea.left || element.y < design.safeArea.top || element.x + element.width > design.safeArea.right || element.y + element.height > design.safeArea.bottom)) {
      add({ severity: 'warning', code: 'OUTSIDE_SAFE_AREA', message: `${element.name} crosses the suggested safe area.`, elementIds: [element.id] })
    }
    if (element.godotType === 'TextureRect' && !element.stretchMode) add({ severity: 'warning', code: 'INVALID_STRETCH', message: `${element.name} needs an explicit TextureRect stretch mode.`, elementIds: [element.id] })
    if (element.kind === 'text') {
      const foreground = hexRgb(element.color)
      const background = hexRgb(element.backgroundColor ?? '#141a20')
      const minimumContrast = (element.fontSize ?? 16) >= 24 ? 3 : 4.5
      if (foreground && background && contrast(foreground, background) < minimumContrast) {
        add({ severity: 'warning', code: 'LOW_CONTRAST', message: `${element.name} may not meet text contrast guidance.`, elementIds: [element.id] })
      }
    }
  }
  // Only peer root elements are checked. Deliberate parent/child composition
  // (an icon inside a skill-slot group) is not an accidental overlap.
  const peers = editable.filter((element) => element.parentId === null && !element.locked && element.kind !== 'group')
  for (let left = 0; left < peers.length; left += 1) {
    for (let right = left + 1; right < peers.length; right += 1) {
      const a = peers[left]
      const b = peers[right]
      if (intersects(a, b)) add({ severity: 'warning', code: 'OVERLAP', message: `${a.name} overlaps ${b.name}; confirm the layering is intentional.`, elementIds: [a.id, b.id] })
    }
  }
  const errorCount = issues.filter((issue) => issue.severity === 'error').length
  const warningCount = issues.filter((issue) => issue.severity === 'warning').length
  return { designId: design.id, checkedAt: new Date().toISOString(), issues, errorCount, warningCount, canExport: errorCount === 0 }
}

export function touchDesign(design: GodotScreenDesignV1, update: Partial<GodotScreenDesignV1>): GodotScreenDesignV1 {
  return { ...design, ...update, pluginVersion: PLUGIN_VERSION, updatedAt: new Date().toISOString() }
}

/** Expands only selected groups into their complete descendant subtrees. */
export function expandDesignSelection(elements: DesignElementV1[], selectedIds: Iterable<string>): Set<string> {
  const selected = new Set(selectedIds)
  const groups = new Set(elements.filter((element) => selected.has(element.id) && element.kind === 'group').map((element) => element.id))
  if (!groups.size) return selected
  let changed = true
  while (changed) {
    changed = false
    for (const element of elements) {
      if (element.parentId && groups.has(element.parentId) && !selected.has(element.id)) {
        selected.add(element.id)
        if (element.kind === 'group') groups.add(element.id)
        changed = true
      }
    }
  }
  return selected
}

/** Keeps logical group bounds aligned with their absolute-positioned children. */
export function reconcileDesignGroups(elements: DesignElementV1[]): DesignElementV1[] {
  let result = elements.map((element) => ({ ...element }))
  for (let pass = 0; pass < elements.length; pass += 1) {
    let changed = false
    result = result.map((element) => {
      if (element.kind !== 'group') return element
      const children = result.filter((candidate) => candidate.parentId === element.id)
      if (!children.length) return element
      const x = Math.min(...children.map((child) => child.x))
      const y = Math.min(...children.map((child) => child.y))
      const right = Math.max(...children.map((child) => child.x + child.width))
      const bottom = Math.max(...children.map((child) => child.y + child.height))
      if (x === element.x && y === element.y && right - x === element.width && bottom - y === element.height) return element
      changed = true
      return { ...element, x, y, width: right - x, height: bottom - y }
    })
    if (!changed) break
  }
  return result
}
