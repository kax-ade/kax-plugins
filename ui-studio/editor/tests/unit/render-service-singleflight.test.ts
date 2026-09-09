import { afterEach, describe, expect, it, vi } from 'vitest'

const mocks = vi.hoisted(() => ({ discover: vi.fn(), construct: vi.fn(), render: vi.fn(async () => ({})), dispose: vi.fn(async () => undefined) }))
vi.mock('../../src/host/godot-binary.js', () => ({ discoverGodot: mocks.discover }))
vi.mock('../../src/host/render-service.js', () => ({ RenderService: class {
  constructor(...args: unknown[]) { mocks.construct(...args) }
  render = mocks.render
  dispose = mocks.dispose
  disposeImmediately = vi.fn()
} }))
vi.mock('../../src/host/projects.js', () => ({ resolveProject: async () => ({ id: 'project', root: '/fixture' }), resolveScene: async () => ({ path: 'HUD.tscn' }) }))
vi.mock('../../src/host/preview-context.js', () => ({ contextCatalog: async () => ({}), applyContextSelection: (value: unknown) => value }))

import { apply } from '../../src/host/plugin.js'
import type { RpcResult } from '../../src/shared/types.js'

let dispose: (() => Promise<void>) | undefined
afterEach(async () => { await dispose?.(); dispose = undefined; vi.clearAllMocks() })

function setup() {
  let rpc!: (endpoint: string, payload: unknown, signal: AbortSignal) => Promise<RpcResult<unknown>>
  dispose = apply({ connection: { rpc: { handle: (_channel, handler) => { rpc = handler } } }, agents: { get: () => ({ session: { header: { cwd: '/fixture' } } }) } }) as () => Promise<void>
  return () => rpc('scene.preview', { sessionId: 'session', projectId: 'project', scenePath: 'HUD.tscn' }, new AbortController().signal)
}

describe('render service initialization', () => {
  it('shares one service between concurrent first previews and disposes it once', async () => {
    let resolve!: (value: unknown) => void
    mocks.discover.mockImplementation(() => new Promise(done => { resolve = done }))
    const preview = setup()
    const pending = Array.from({ length: 8 }, preview)
    await vi.waitFor(() => expect(mocks.discover).toHaveBeenCalledTimes(1))
    resolve({ path: '/godot', version: '4.6' })
    expect((await Promise.all(pending)).every(result => result.ok)).toBe(true)
    expect(mocks.construct).toHaveBeenCalledTimes(1)
    expect(mocks.render).toHaveBeenCalledTimes(8)
    await dispose!(); dispose = undefined
    expect(mocks.dispose).toHaveBeenCalledTimes(1)
  })

  it('does not create a service after disposal begins during binary discovery', async () => {
    let resolve!: (value: unknown) => void
    mocks.discover.mockImplementation(() => new Promise(done => { resolve = done }))
    const preview = setup()
    const pending = preview()
    await vi.waitFor(() => expect(mocks.discover).toHaveBeenCalledTimes(1))
    const closing = dispose!(); dispose = undefined
    resolve({ path: '/godot', version: '4.6' })
    await closing
    expect(await pending).toMatchObject({ ok: false, error: { code: 'cancelled' } })
    expect(mocks.construct).not.toHaveBeenCalled()
    expect(mocks.render).not.toHaveBeenCalled()
  })
})
