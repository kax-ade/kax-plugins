import { describe, expect, it } from 'vitest'

import { appendOperation, applyPatchToSnapshot, commitHistory, createPatch, redoHistory, undoHistory, validatePatch, wouldCreateHierarchyCycle } from '../../src/shared/operations.js'
import type { SceneNodeSnapshot, SceneSnapshotV1, Transform2DValue } from '../../src/shared/types.js'

const base = createPatch({ projectId: 'project', scenePath: 'main.tscn', viewport: { width: 640, height: 360 }, fingerprint: [{ path: 'main.tscn', sha256: 'a' }] })

const transform: Transform2DValue = {
  type: 'Transform2D',
  x: { type: 'Vector2', x: 1, y: 0 },
  y: { type: 'Vector2', x: 0, y: 1 },
  origin: { type: 'Vector2', x: 0, y: 0 },
}

function snapshotNode(path: string, parentPath: string | null, children: string[]): SceneNodeSnapshot {
  return {
    path, parentPath, name: path.split('/').pop()!, type: 'Control', kind: 'control',
    childIndex: 0, children, visible: true, bounds: { x: 0, y: 0, width: 10, height: 10 },
    localTransform: transform, globalTransform: transform, properties: {},
    constraints: { containerManaged: false, inherited: false, editable: true },
  }
}

describe('Godot layout patch reducer', () => {
  it('coalesces adjacent property edits and rejects hierarchy cycles', () => {
    const first = appendOperation(base, { id: 'one', kind: 'set_properties', nodePath: '/Root/A', nodeType: 'Control', before: { position: { type: 'Vector2', x: 0, y: 0 } }, after: { position: { type: 'Vector2', x: 8, y: 0 } } })
    const second = appendOperation(first, { id: 'two', kind: 'set_properties', nodePath: '/Root/A', nodeType: 'Control', before: { size: { type: 'Vector2', x: 10, y: 10 } }, after: { size: { type: 'Vector2', x: 20, y: 20 } } })
    expect(second.operations).toHaveLength(1)
    expect(second.operations[0]).toMatchObject({ after: { position: { x: 8 }, size: { x: 20 } } })
    // The merged operation must still describe a complete round trip: `before`
    // keeps the earliest value for every key the operation ends up setting.
    expect(second.operations[0]).toMatchObject({ before: { position: { x: 0 }, size: { x: 10 } } })
    const third = appendOperation(second, { id: 'three', kind: 'set_properties', nodePath: '/Root/A', nodeType: 'Control', before: { position: { type: 'Vector2', x: 8, y: 0 } }, after: { position: { type: 'Vector2', x: 24, y: 0 } } })
    expect(third.operations[0]).toMatchObject({ before: { position: { x: 0 } }, after: { position: { x: 24 } } })
    expect(wouldCreateHierarchyCycle('/Root/A', '/Root/A/B')).toBe(true)
    expect(() => appendOperation(second, { id: 'bad', kind: 'reparent', nodePath: '/Root/A', fromParentPath: '/Root', toParentPath: '/Root/A/B', toIndex: 0, preserveGlobalTransform: true })).toThrow(/below itself/)
  })

  it('supports lossless undo and redo using patch snapshots', () => {
    const changed = appendOperation(base, { id: 'delete', kind: 'delete', nodePath: '/Root/A', nodeType: 'Control' })
    const committed = commitHistory({ past: [], present: base, future: [] }, changed)
    const undone = undoHistory(committed)
    expect(undone.present.operations).toHaveLength(0)
    expect(redoHistory(undone).present.operations).toEqual(changed.operations)
  })

  it('duplicates the whole subtree in the optimistic overlay', () => {
    // Godot duplicates descendants too, so the overlay the designer sees
    // between edit and render must match what will actually be exported.
    const snapshot: SceneSnapshotV1 = {
      schemaVersion: 1, projectId: 'project', scenePath: 'main.tscn', viewport: base.viewport,
      fingerprint: base.baseFingerprint, diagnostics: [], capturedAt: new Date().toISOString(),
      nodes: [
        snapshotNode('/Root', null, ['/Root/Card']),
        snapshotNode('/Root/Card', '/Root', ['/Root/Card/Title']),
        snapshotNode('/Root/Card/Title', '/Root/Card', []),
      ],
    }
    const patch = appendOperation(base, {
      id: 'dup', kind: 'duplicate', nodePath: '/Root/Card', nodeType: 'Control',
      newName: 'CardCopy', parentPath: '/Root', toIndex: 1,
    })
    const result = applyPatchToSnapshot(snapshot, patch)
    const copy = result.nodes.find((node) => node.path === '/Root/CardCopy')
    const copiedChild = result.nodes.find((node) => node.path === '/Root/CardCopy/Title')
    expect(copy?.children).toEqual(['/Root/CardCopy/Title'])
    expect(copiedChild?.parentPath).toBe('/Root/CardCopy')
    expect(result.nodes.find((node) => node.path === '/Root')?.children).toContain('/Root/CardCopy')
    // The original subtree is untouched.
    expect(result.nodes.find((node) => node.path === '/Root/Card')?.children).toEqual(['/Root/Card/Title'])
  })

  it('validates the schema and operation allowlist', () => {
    expect(() => validatePatch(base)).not.toThrow()
    expect(() => validatePatch({ ...base, schemaVersion: 2 })).toThrow(/schemaVersion/)
    expect(() => validatePatch({ ...base, operations: [{ id: 'x', kind: 'run_script', nodePath: '/Root' }] })).toThrow(/Unsupported/)
  })
})
