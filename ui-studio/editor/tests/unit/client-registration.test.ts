import { describe, expect, it, vi } from 'vitest'

import { apply, inject } from '../../src/client/index.js'
import { styles } from '../../src/client/styles.js'

describe('stock DSH client registration', () => {
  it('registers the legacy Session tab plus a Workspace-bound sidebar project page', async () => {
    expect(inject).toEqual(['slots', 'connection', 'sessions', 'workspaces'])

    const register = vi.fn(() => ({ registered: true }))
    const injectSlot = vi.fn((_name: string, callback: () => unknown) => callback())
    const conversation = { input: { for: vi.fn() }, send: vi.fn(async () => undefined) }
    const sessionScope = { get: vi.fn((name: string) => name === 'conversation' ? conversation : undefined) }
    const connection = { rpc: { call: vi.fn() } }
    const ctx = {
      get: vi.fn((name: string) => name === 'connection' ? connection : undefined),
      sessions: { scope: vi.fn(() => sessionScope), open: vi.fn() },
      workspaces: { connectWorkspace: vi.fn(async () => 'session-project') },
      slots: { inject: injectSlot, register },
    }

    apply(ctx as never)

    expect(injectSlot).toHaveBeenCalledWith('conversation.view', expect.any(Function))
    expect(register).toHaveBeenCalledTimes(3)
    const [config] = register.mock.calls.find(([value]) => value.id === 'ui-studio')!
    expect(config).toMatchObject({ id: 'ui-studio', label: 'UI Studio' })
    expect((config as { inject(sessionId: string): unknown }).inject('session-1')).toMatchObject({
      call: expect.any(Function),
      queueAgentMessage: expect.any(Function),
    })
    expect(ctx.sessions.scope).toHaveBeenCalledWith('session-1')
    expect(sessionScope.get).toHaveBeenCalledWith('conversation')

    expect(injectSlot).toHaveBeenCalledWith('sidebar.footer.action', expect.any(Function))
    expect(injectSlot).toHaveBeenCalledWith('shell.overlay', expect.any(Function))
    const [overlay] = register.mock.calls.find(([value]) => value.id === 'ui-studio-project-page')!
    const face = (overlay as { inject(): { propsFor(workspaceId: string): { call(endpoint: string, payload: object): Promise<unknown>; queueAgentMessage(text: string): Promise<void> } } }).inject()
    const props = face.propsFor('workspace-1')
    await props.call('project.discover', {})
    expect(connection.rpc.call).toHaveBeenCalledWith('/ui-studio', 'project.discover', { workspaceId: 'workspace-1' }, undefined)
    await props.queueAgentMessage('implement it')
    expect(ctx.workspaces.connectWorkspace).toHaveBeenCalledWith('workspace-1')
    expect(conversation.send).toHaveBeenCalledWith('implement it')
    expect(ctx.sessions.open).toHaveBeenCalledWith('session-project')
  })

  it('follows the explicit stock DSH dark-theme marker', () => {
    expect(styles).toContain('body[data-ds-dark-theme] .gac-root')
    expect(styles).toContain('inset: 10px 10px 10px auto')
    expect(styles).not.toContain('.gdu-root')
    expect(styles).not.toContain('prefers-color-scheme: dark')
  })
})
