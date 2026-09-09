import type {
  GodotJsonValue,
  GodotLayoutPatchV1,
  LayoutOperation,
  SceneNodeSnapshot,
  SceneSnapshotV1,
  SetPropertiesOperation,
  SourceFingerprint,
  ViewportSpec,
} from './types.js'
import { PLUGIN_VERSION } from './types.js'

const ALLOWED_OPERATION_KINDS = new Set<LayoutOperation['kind']>([
  'set_properties', 'reorder', 'reparent', 'duplicate', 'delete',
])
export const MIN_VIEWPORT = 64
export const MAX_VIEWPORT = 4096

export function createPatch(input: {
  projectId: string
  scenePath: string
  viewport: ViewportSpec
  fingerprint: SourceFingerprint[]
  pluginVersion?: string
}): GodotLayoutPatchV1 {
  const now = new Date().toISOString()
  return {
    schemaVersion: 1,
    pluginVersion: input.pluginVersion ?? PLUGIN_VERSION,
    projectId: input.projectId,
    scenePath: input.scenePath,
    viewport: input.viewport,
    baseFingerprint: input.fingerprint,
    operations: [],
    sceneNotes: '',
    nodeNotes: {},
    createdAt: now,
    updatedAt: now,
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function assertString(record: Record<string, unknown>, key: string): void {
  if (typeof record[key] !== 'string' || record[key] === '') throw new Error(`Operation field ${key} must be a non-empty string.`)
}

function assertIndex(record: Record<string, unknown>, key: string): void {
  const value = record[key]
  if (!Number.isInteger(value) || (value as number) < 0) throw new Error(`Operation field ${key} must be a non-negative integer.`)
}

export function validateOperation(value: unknown): asserts value is LayoutOperation {
  if (!isRecord(value) || !ALLOWED_OPERATION_KINDS.has(value.kind as LayoutOperation['kind'])) throw new Error('Unsupported layout operation.')
  assertString(value, 'id')
  assertString(value, 'nodePath')
  switch (value.kind) {
    case 'set_properties':
      assertString(value, 'nodeType')
      if (!isRecord(value.before) || !isRecord(value.after)) throw new Error('set_properties requires before and after maps.')
      break
    case 'reorder':
      assertString(value, 'parentPath')
      assertIndex(value, 'fromIndex')
      assertIndex(value, 'toIndex')
      break
    case 'reparent':
      assertString(value, 'fromParentPath')
      assertString(value, 'toParentPath')
      assertIndex(value, 'toIndex')
      if (value.preserveGlobalTransform !== true) throw new Error('reparent must preserve the global transform.')
      break
    case 'duplicate':
      assertString(value, 'nodeType')
      assertString(value, 'newName')
      assertString(value, 'parentPath')
      assertIndex(value, 'toIndex')
      break
    case 'delete':
      assertString(value, 'nodeType')
      break
  }
}

export function validatePatch(value: unknown): asserts value is GodotLayoutPatchV1 {
  if (!isRecord(value) || value.schemaVersion !== 1) throw new Error('Unsupported or missing patch schemaVersion.')
  for (const key of ['pluginVersion', 'projectId', 'scenePath', 'createdAt', 'updatedAt'] as const) assertString(value, key)
  if (!isRecord(value.viewport) || !Number.isInteger(value.viewport.width) || !Number.isInteger(value.viewport.height)) throw new Error('Patch viewport is invalid.')
  // Matches the range the render endpoints accept, so an export cannot claim
  // a design resolution the preview could never have produced.
  const { width, height } = value.viewport as { width: number; height: number }
  if (width < MIN_VIEWPORT || height < MIN_VIEWPORT || width > MAX_VIEWPORT || height > MAX_VIEWPORT) {
    throw new Error(`Patch viewport must be between ${MIN_VIEWPORT} and ${MAX_VIEWPORT} pixels on each axis.`)
  }
  if (!Array.isArray(value.baseFingerprint) || value.baseFingerprint.some((item) => !isRecord(item) || typeof item.path !== 'string' || typeof item.sha256 !== 'string')) {
    throw new Error('Patch fingerprint is invalid.')
  }
  if (!Array.isArray(value.operations)) throw new Error('Patch operations must be an array.')
  value.operations.forEach(validateOperation)
  if (typeof value.sceneNotes !== 'string' || !isRecord(value.nodeNotes)) throw new Error('Patch notes are invalid.')
}

export function wouldCreateHierarchyCycle(nodePath: string, toParentPath: string): boolean {
  return toParentPath === nodePath || toParentPath.startsWith(`${nodePath}/`)
}

export function appendOperation(patch: GodotLayoutPatchV1, operation: LayoutOperation): GodotLayoutPatchV1 {
  validateOperation(operation)
  if (operation.kind === 'reparent' && wouldCreateHierarchyCycle(operation.nodePath, operation.toParentPath)) throw new Error('A node cannot be reparented below itself.')
  const operations = [...patch.operations]
  if (operation.kind === 'set_properties') {
    const last = operations.at(-1)
    if (last?.kind === 'set_properties' && last.nodePath === operation.nodePath) {
      // `before` keeps the earliest value for each key so the merged operation
      // still describes a complete round trip; `after` takes the newest.
      operations[operations.length - 1] = {
        ...last,
        before: { ...operation.before, ...last.before },
        after: { ...last.after, ...operation.after },
      }
    } else operations.push(operation)
  } else operations.push(operation)
  return { ...patch, operations, updatedAt: new Date().toISOString() }
}

function vectorComponent(value: GodotJsonValue | undefined, component: 'x' | 'y'): number | undefined {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined
  const record = value as Record<string, unknown>
  return record.type === 'Vector2' && typeof record[component] === 'number' ? record[component] : undefined
}

function applySetProperties(node: SceneNodeSnapshot, operation: SetPropertiesOperation): SceneNodeSnapshot {
  const properties = { ...node.properties, ...operation.after }
  const bounds = { ...node.bounds }
  const position = properties.position
  const size = properties.size
  const x = vectorComponent(position, 'x')
  const y = vectorComponent(position, 'y')
  const width = vectorComponent(size, 'x')
  const height = vectorComponent(size, 'y')
  if (x !== undefined) bounds.x = x
  if (y !== undefined) bounds.y = y
  if (width !== undefined) bounds.width = width
  if (height !== undefined) bounds.height = height
  return { ...node, visible: typeof properties.visible === 'boolean' ? properties.visible : node.visible, properties, bounds }
}

/** Applies a draft approximately for instant SVG feedback; Godot remains the rendering authority. */
export function applyPatchToSnapshot(snapshot: SceneSnapshotV1, patch: GodotLayoutPatchV1): SceneSnapshotV1 {
  let nodes = snapshot.nodes.map((node) => ({ ...node, children: [...node.children], properties: { ...node.properties } }))
  for (const operation of patch.operations) {
    if (operation.kind === 'set_properties') {
      nodes = nodes.map((node) => node.path === operation.nodePath ? applySetProperties(node, operation) : node)
      continue
    }
    if (operation.kind === 'delete') {
      nodes = nodes.filter((node) => node.path !== operation.nodePath && !node.path.startsWith(`${operation.nodePath}/`))
      nodes = nodes.map((node) => ({ ...node, children: node.children.filter((child) => child !== operation.nodePath) }))
      continue
    }
    if (operation.kind === 'duplicate') {
      const source = nodes.find((node) => node.path === operation.nodePath)
      const parent = nodes.find((node) => node.path === operation.parentPath)
      if (!source || !parent) continue
      const newPath = `${operation.parentPath}/${operation.newName}`
      // Godot duplicates the whole subtree, so the optimistic overlay must
      // too. Drawing the copy childless made its descendants unselectable
      // until the engine render landed, which is several hundred milliseconds
      // of a copy that visibly disagrees with what will be exported.
      const rewrite = (path: string) => `${newPath}${path.slice(operation.nodePath.length)}`
      const subtree = nodes.filter((node) => node.path === source.path || node.path.startsWith(`${source.path}/`))
      for (const node of subtree) {
        nodes.push({
          ...node,
          path: rewrite(node.path),
          parentPath: node.path === source.path ? operation.parentPath : rewrite(node.parentPath!),
          name: node.path === source.path ? operation.newName : node.name,
          childIndex: node.path === source.path ? operation.toIndex : node.childIndex,
          children: node.children.map(rewrite),
          properties: { ...node.properties },
        })
      }
      parent.children.splice(operation.toIndex, 0, newPath)
      continue
    }
    const node = nodes.find((candidate) => candidate.path === operation.nodePath)
    if (!node) continue
    if (operation.kind === 'reorder') {
      const parent = nodes.find((candidate) => candidate.path === operation.parentPath)
      if (!parent) continue
      parent.children = parent.children.filter((child) => child !== node.path)
      parent.children.splice(Math.min(operation.toIndex, parent.children.length), 0, node.path)
    } else if (operation.kind === 'reparent' && !wouldCreateHierarchyCycle(node.path, operation.toParentPath)) {
      const oldParent = nodes.find((candidate) => candidate.path === operation.fromParentPath)
      const newParent = nodes.find((candidate) => candidate.path === operation.toParentPath)
      if (!newParent) continue
      // The node and its whole subtree change path. Leaving the old path in
      // place made the next edit address a node the engine no longer has: the
      // worker answered with a warning, the export did not treat a warning as
      // blocking, and the package shipped without the designer's change.
      const oldPath = node.path
      const newPath = `${newParent.path}/${node.name}`
      const rewrite = (candidate: string) => candidate === oldPath || candidate.startsWith(`${oldPath}/`)
        ? `${newPath}${candidate.slice(oldPath.length)}`
        : candidate
      if (oldParent) oldParent.children = oldParent.children.filter((child) => child !== oldPath)
      newParent.children.splice(Math.min(operation.toIndex, newParent.children.length), 0, newPath)
      for (const candidate of nodes) {
        candidate.children = candidate.children.map(rewrite)
        if (candidate.path === oldPath || candidate.path.startsWith(`${oldPath}/`)) {
          candidate.parentPath = candidate.path === oldPath ? newParent.path : rewrite(candidate.parentPath!)
          candidate.path = rewrite(candidate.path)
        }
      }
    }
  }
  return { ...snapshot, nodes }
}

export interface PatchHistory { past: GodotLayoutPatchV1[]; present: GodotLayoutPatchV1; future: GodotLayoutPatchV1[] }

export function commitHistory(history: PatchHistory, patch: GodotLayoutPatchV1): PatchHistory {
  return { past: [...history.past, history.present], present: patch, future: [] }
}

export function undoHistory(history: PatchHistory): PatchHistory {
  const previous = history.past.at(-1)
  return previous ? { past: history.past.slice(0, -1), present: previous, future: [history.present, ...history.future] } : history
}

export function redoHistory(history: PatchHistory): PatchHistory {
  const next = history.future[0]
  return next ? { past: [...history.past, history.present], present: next, future: history.future.slice(1) } : history
}
