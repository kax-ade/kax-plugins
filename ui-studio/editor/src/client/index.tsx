import React from 'react'

import { ErrorBoundary } from './ErrorBoundary.js'
import { UiStudioView } from './UiStudioView.js'
import { GodotProjectButton, GodotProjectOverlay } from './ProjectPage.js'
import type { UiStudioInjectedProps } from './contracts.js'
import { installStyles } from './styles.js'

function GuardedUiStudioView(props: UiStudioInjectedProps): React.ReactElement {
  return <ErrorBoundary><UiStudioView {...props} /></ErrorBoundary>
}

export const name = 'ui-studio-client'
// `conversation` is session-scoped. Requiring it at the root prevents this
// module from loading in a clean stock DSH profile; resolve it from the
// session scope inside the view injector instead.
export const inject = ['slots', 'connection', 'sessions', 'workspaces']

interface ClientContext {
  get(name: string): any
  slots: {
    inject(name: string, callback: () => unknown): void
    register(config: Record<string, unknown>, component: React.ComponentType<any>): unknown
  }
  sessions: { scope(sessionId: string): any; open(sessionId: string): void }
  workspaces: { connectWorkspace(workspaceId: string): Promise<string> }
}

export function apply(ctx: ClientContext): void {
  installStyles()
  const connection = ctx.get('connection')
  ctx.slots.inject('conversation.view', () => ctx.slots.register({
    name: 'conversation.view',
    id: 'ui-studio',
    order: 20,
    label: 'UI Studio',
    inject: (sessionId: string) => {
      const actx = ctx.sessions.scope(sessionId)
      if (!actx) throw new Error(`Session ${sessionId} has no client scope.`)
      const conversation = actx.get('conversation')
      if (!conversation) throw new Error('Conversation service is unavailable.')
      return {
        scopeKey: sessionId,
        call: (endpoint: string, payload: Record<string, unknown> = {}, signal?: AbortSignal) => connection.rpc.call('/ui-studio', endpoint, { ...payload, sessionId }, signal),
        queueAgentMessage: (text: string) => {
          const input = conversation.input.for(actx)
          input.setDraft(text)
          input.submit('queue')
        },
      }
    },
  }, GuardedUiStudioView))

  ctx.slots.inject('sidebar.footer.action', () => ctx.slots.register({
    name: 'sidebar.footer.action', id: 'ui-studio-project', order: 30, label: 'UI Studio',
  }, GodotProjectButton))

  ctx.slots.inject('shell.overlay', () => ctx.slots.register({
    name: 'shell.overlay', id: 'ui-studio-project-page', order: 30, label: 'UI Studio',
    inject: () => ({
      propsFor: (workspaceId: string): UiStudioInjectedProps => ({
        scopeKey: workspaceId,
        call: (endpoint: string, payload: Record<string, unknown> = {}, signal?: AbortSignal) => connection.rpc.call('/ui-studio', endpoint, { ...payload, workspaceId }, signal),
        queueAgentMessage: async (text: string) => {
          const sessionId = await ctx.workspaces.connectWorkspace(workspaceId)
          const actx = ctx.sessions.scope(sessionId)
          if (!actx) throw new Error(`Session ${sessionId} has no client scope.`)
          const conversation = actx.get('conversation')
          if (!conversation) throw new Error('Conversation service is unavailable.')
          await conversation.send(text)
          ctx.sessions.open(sessionId)
        },
        useInput: selector => selector({ draft: '', imageIds: [] }),
      }),
    }),
  }, GodotProjectOverlay))
}
