import { access, mkdir, rm } from 'node:fs/promises'
import path from 'node:path'
import { afterEach, describe, expect, it, vi } from 'vitest'

const state = vi.hoisted(() => ({ roots: [] as string[], gate: undefined as Promise<void> | undefined, watch: vi.fn(), cancel: vi.fn(), workers: vi.fn() }))
vi.mock('node:fs/promises', async importOriginal => {
  const fs = await importOriginal<typeof import('node:fs/promises')>()
  return { ...fs, mkdtemp: async (prefix: string) => {
    const root = await fs.mkdtemp(prefix); state.roots.push(root)
    await state.gate
    return root
  } }
})
vi.mock('../../src/host/cleanup-watcher.js', () => ({ startCleanupWatcher: state.watch, cancelCleanupWatcher: state.cancel }))
vi.mock('../../src/host/mirror.js', () => ({ createSafeMirror: async (_project: unknown, root: string) => {
  await mkdir(root, { recursive: true }); return { diagnostics: [], sources: new Map() }
} }))
vi.mock('../../src/host/worker-client.js', () => ({ GodotWorkerClient: class {
  constructor() { state.workers() }
  async stop() {}
} }))

import { RenderService } from '../../src/host/render-service.js'
import type { DiscoveredProject } from '../../src/host/projects.js'

const project = (id: string): DiscoveredProject => ({ id, name: id, root: `/fixture/${id}`, relativePath: id, godotVersion: '4.7' })
afterEach(async () => {
  await Promise.all(state.roots.splice(0).map(root => rm(root, { recursive: true, force: true })))
  state.gate = undefined; vi.clearAllMocks()
})

describe('preview temporary root lifetime', () => {
  it('shares one root for first-time preparations of different projects and removes it on disposal', async () => {
    const service = new RenderService({ path: '/fixture/godot', version: '4.7' }, 1000)
    try {
      const prepared = await Promise.all(['one', 'two', 'three'].map(id => service.prepare(project(id))))
      expect(new Set(prepared.map(value => path.dirname(value.mirrorRoot))).size).toBe(1)
      expect(state.roots).toHaveLength(1)
      expect(state.watch).toHaveBeenCalledTimes(1)
      await service.dispose()
      await expect(access(state.roots[0])).rejects.toMatchObject({ code: 'ENOENT' })
      expect(state.cancel).toHaveBeenCalledTimes(1)
    } finally { await service.dispose() }
  })

  it('waits for a root still being created and cleans it without starting a worker', async () => {
    let release!: () => void
    state.gate = new Promise(resolve => { release = resolve })
    const service = new RenderService({ path: '/fixture/godot', version: '4.7' }, 1000)
    const preparing = service.prepare(project('pending')).catch(error => error)
    await vi.waitFor(() => expect(state.roots).toHaveLength(1))
    let disposed = false
    const closing = service.dispose().then(() => { disposed = true })
    await Promise.resolve()
    expect(disposed).toBe(false)
    release()
    await closing
    expect(await preparing).toMatchObject({ code: 'SERVICE_DISPOSED' })
    expect(state.workers).not.toHaveBeenCalled()
    await expect(access(state.roots[0])).rejects.toMatchObject({ code: 'ENOENT' })
    await expect(service.prepare(project('after'))).rejects.toMatchObject({ code: 'SERVICE_DISPOSED' })
    expect(state.roots).toHaveLength(1)
  })

  it('cleans a root that finishes after synchronous shutdown', async () => {
    let release!: () => void
    state.gate = new Promise(resolve => { release = resolve })
    const service = new RenderService({ path: '/fixture/godot', version: '4.7' }, 1000)
    const preparing = service.prepare(project('pending')).catch(error => error)
    await vi.waitFor(() => expect(state.roots).toHaveLength(1))
    service.disposeImmediately()
    release()
    expect(await preparing).toMatchObject({ code: 'SERVICE_DISPOSED' })
    await vi.waitFor(async () => expect(await access(state.roots[0]).then(() => true, () => false)).toBe(false))
    expect(state.workers).not.toHaveBeenCalled()
  })
})
