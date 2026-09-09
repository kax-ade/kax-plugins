import { mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it } from 'vitest'
import { PNG } from 'pngjs'

import { apply } from '../../src/host/plugin.js'
import type { GodotScreenDesignV1, ProjectLayoutRecordV1, RpcResult } from '../../src/shared/types.js'

describe('Host RPC authority boundary', () => {
  it('copies and exports separate screen identities through the real workspace RPC', async () => {
    let handler!: (endpoint: string, payload: unknown, signal: AbortSignal) => Promise<RpcResult<unknown>>
    const cwd = await mkdtemp(path.join(os.tmpdir(), 'gdu-plugin-copy-'))
    await writeFile(path.join(cwd, 'project.godot'), '[application]\nconfig/name="Copy fixture"\nconfig/features=PackedStringArray("4.4")\n')
    const dispose = apply({ agents: { get: () => ({ session: { header: { cwd } } }) }, connection: { rpc: { handle: (_channel, next) => { handler = next } } } })
    const rpc = async <T>(endpoint: string, payload: Record<string, unknown> = {}): Promise<T> => {
      const result = await handler(endpoint, { sessionId: 'live', ...payload }, new AbortController().signal)
      if (!result.ok) throw new Error(result.error.message)
      return result.value as T
    }
    try {
      const projectId = (await rpc<{ projects: { id: string }[] }>('project.discover')).projects[0].id
      const original = await rpc<{ design: GodotScreenDesignV1; layout: ProjectLayoutRecordV1 }>('design.createBlank', { projectId, name: '背包', viewport: { width: 640, height: 360 } })
      const copies = []
      for (let index = 0; index < 2; index += 1) copies.push((await rpc<{ layout: ProjectLayoutRecordV1 }>('layout.copyLocal', { projectId, name: '背包', payload: { kind: 'screen-design', design: { ...original.design, createScenePath: 'Screens/Inventory.tscn' } } })).layout)
      const designs = copies.map(copy => { if (copy.document.payload.kind !== 'screen-design') throw new Error('wrong copy kind'); return copy.document.payload.design })
      expect(new Set([original.design.id, ...designs.map(design => design.id)]).size).toBe(3)
      const dataUrl = `data:image/png;base64,${PNG.sync.write(new PNG(original.design.viewport)).toString('base64')}`
      const exports = []
      for (let index = 0; index < copies.length; index += 1) exports.push(await rpc<{ directory: string }>('design.export', { projectId, design: designs[index], layoutId: copies[index].document.id, initialImageDataUrl: dataUrl, targetImageDataUrl: dataUrl }))
      expect(exports[0].directory).not.toBe(exports[1].directory)
      await expect(rpc('design.export', { projectId, design: designs[0], layoutId: copies[1].document.id, initialImageDataUrl: dataUrl, targetImageDataUrl: dataUrl })).rejects.toThrow('no longer matches')
      const saved = await rpc<{ layout: ProjectLayoutRecordV1 }>('design.save', { projectId, layoutId: copies[0].document.id, version: copies[0].version, design: { ...designs[0], notes: 'Only the copy changes' } })
      expect(saved.layout.document.payload).toMatchObject({ kind: 'screen-design', design: { id: designs[0].id, notes: 'Only the copy changes' } })
      expect((await rpc<{ layout: ProjectLayoutRecordV1 }>('layout.open', { projectId, layoutId: original.layout.document.id })).layout.document.payload).toMatchObject({ kind: 'screen-design', design: { id: original.design.id, notes: original.design.notes } })
    } finally { if (typeof dispose === 'function') await dispose(); await rm(cwd, { recursive: true, force: true }) }
  })

  it('uses only the live session cwd and rejects browser-chosen project ids and paths', async () => {
    let handler!: (endpoint: string, payload: unknown, signal: AbortSignal) => Promise<RpcResult<unknown>>
    const cwd = await mkdtemp(path.join(os.tmpdir(), 'gdu-plugin-rpc-'))
    await writeFile(path.join(cwd, 'project.godot'), '[application]\nconfig/name="Fixture"\nconfig/features=PackedStringArray("4.4")\n')
    apply({
      agents: { get: (sessionId: string) => sessionId === 'live' ? { session: { header: { cwd } } } : undefined },
      connection: { rpc: { handle: (_channel, next) => { handler = next } } },
    })
    const controller = new AbortController()
    const discovered = await handler('project.discover', { sessionId: 'live', cwd: '/tmp/attacker-controlled' }, controller.signal)
    expect(discovered.ok && (discovered.value as { projects: Array<{ relativePath: string }> }).projects[0].relativePath).toBe('.')
    const arbitrary = await handler('scene.list', { sessionId: 'live', projectId: 'not-a-host-id' }, controller.signal)
    expect(arbitrary).toMatchObject({ ok: false, error: { code: 'bad-request', message: expect.stringContaining('no longer available') } })
    const missingSession = await handler('project.discover', { sessionId: 'gone' }, controller.signal)
    expect(missingSession).toMatchObject({ ok: false, error: { code: 'bad-request', message: expect.stringContaining('not live') } })
    await rm(cwd, { recursive: true, force: true })
  })

  it('resolves a project from WorkspaceRegistry without a live Session', async () => {
    let handler!: (endpoint: string, payload: unknown, signal: AbortSignal) => Promise<RpcResult<unknown>>
    const cwd = await mkdtemp(path.join(os.tmpdir(), 'gdu-plugin-workspace-'))
    await writeFile(path.join(cwd, 'project.godot'), '[application]\nconfig/name="Workspace project"\nconfig/features=PackedStringArray("4.4")\n')
    apply({
      agents: { get: () => undefined },
      workspaceRegistry: { get: (id: string) => id === 'workspace-1' ? { path: cwd } : undefined },
      connection: { rpc: { handle: (_channel, next) => { handler = next } } },
    })
    const discovered = await handler('project.discover', { workspaceId: 'workspace-1' }, new AbortController().signal)
    expect(discovered).toMatchObject({ ok: true, value: { projects: [{ name: 'Workspace project' }] } })
    await rm(cwd, { recursive: true, force: true })
  })
})
