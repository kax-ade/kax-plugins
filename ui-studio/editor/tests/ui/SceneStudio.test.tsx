// @vitest-environment jsdom
import React from 'react'
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'

import { SceneStudio } from '../../src/client/SceneStudio.js'
import { createPatch } from '../../src/shared/operations.js'
import type { ProjectLayoutRecordV1, RenderedScene } from '../../src/shared/types.js'

describe('Scene Studio', () => {
  it('edits an existing serialized node and saves a versioned project patch', async () => {
    const projectId = '12345678-1234-1234-1234-123456789abc'
    const patch = createPatch({ projectId, scenePath: 'UI/HUD.tscn', viewport: { width: 640, height: 360 }, fingerprint: [] })
    const rendered: RenderedScene = {
      imageDataUrl: 'data:image/png;base64,iVBORw0KGgo=',
      snapshot: {
        schemaVersion: 1, projectId, scenePath: patch.scenePath, viewport: patch.viewport, fingerprint: [], diagnostics: [], capturedAt: '',
        nodes: [{
          path: '/HUD/Label', parentPath: '/HUD', name: 'Label', type: 'Label', kind: 'control', childIndex: 0, children: [], visible: true,
          bounds: { x: 20, y: 30, width: 120, height: 40 },
          localTransform: { type: 'Transform2D', x: { type: 'Vector2', x: 1, y: 0 }, y: { type: 'Vector2', x: 0, y: 1 }, origin: { type: 'Vector2', x: 20, y: 30 } },
          globalTransform: { type: 'Transform2D', x: { type: 'Vector2', x: 1, y: 0 }, y: { type: 'Vector2', x: 0, y: 1 }, origin: { type: 'Vector2', x: 20, y: 30 } },
          properties: { position: { type: 'Vector2', x: 20, y: 30 }, size: { type: 'Vector2', x: 120, y: 40 }, visible: true },
          constraints: { containerManaged: false, inherited: false, editable: true },
        }],
      },
    }
    const layout: ProjectLayoutRecordV1 = {
      document: { schemaVersion: 1, id: 'scene-hud-layout', projectId, name: 'HUD', createdAt: '', updatedAt: '', revision: 1, payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch } },
      version: { revision: 1, etag: 'one' },
    }
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}) => {
      if (endpoint === 'layout.save') return { layout: { ...layout, document: { ...layout.document, revision: 2, payload: payload.payload }, version: { revision: 2, etag: 'two' } } }
      if (endpoint === 'scene.preview') return rendered
      if (endpoint === 'layout.head') return { version: { revision: 2, etag: 'two' } }
      throw new Error(`Unexpected endpoint ${endpoint}`)
    })
    render(<SceneStudio projectId={projectId} layout={layout} rendered={rendered} call={call} queueAgentMessage={() => undefined} onBack={() => undefined}/>)
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: 'Select Label' }))
    const x = screen.getByRole('spinbutton', { name: 'X' })
    await user.clear(x); await user.type(x, '64'); await user.tab()
    await waitFor(() => expect(call).toHaveBeenCalledWith('layout.save', expect.objectContaining({ expectedRevision: 1 })), { timeout: 1500 })
    const save = call.mock.calls.find(([endpoint]) => endpoint === 'layout.save')![1]
    expect(JSON.stringify(save)).toContain('"x":64')
  })
})
