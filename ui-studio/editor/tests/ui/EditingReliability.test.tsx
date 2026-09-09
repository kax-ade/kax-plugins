// @vitest-environment jsdom
import React from 'react'
import { act, cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { AssetStudio } from '../../src/client/AssetStudio.js'
import { SceneStudio } from '../../src/client/SceneStudio.js'
import { createPatch } from '../../src/shared/operations.js'
import { defaultAnchors } from '../../src/shared/screen-design.js'
import type { GodotScreenDesignV1, ProjectLayoutRecordV1, RenderedScene, RpcResult } from '../../src/shared/types.js'

const projectId = '12345678-1234-1234-1234-123456789abc'
const background = { id: 'background', name: 'Arena', kind: 'rectangle' as const, godotType: 'ColorRect' as const, parentId: null, childIds: [], x: 0, y: 0, width: 640, height: 360, rotation: 0, opacity: 1, zIndex: -100, visible: true, locked: true, contextOnly: true, anchors: defaultAnchors('full-rect'), confidence: 'manual' as const, provenance: 'Fixture.' }
const design: GodotScreenDesignV1 = { schemaVersion: 1, pluginVersion: '0.6.0-cadre.2', id: 'design-test', projectId, name: 'Test screen', pageKind: 'blank', viewport: { width: 640, height: 360 }, safeArea: { left: 0, top: 0, right: 640, bottom: 360 }, baseFingerprint: [], notes: '', createdAt: '', updatedAt: '', elements: [background] }
const lint = { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true }
const screenRecord: ProjectLayoutRecordV1 = { document: { schemaVersion: 1, id: design.id, projectId, name: design.name, createdAt: '', updatedAt: '', revision: 1, payload: { kind: 'screen-design', design } }, version: { revision: 1, etag: 'one' } }
const patch = createPatch({ projectId, scenePath: 'HUD.tscn', viewport: design.viewport, fingerprint: [] })
const sceneRecord: ProjectLayoutRecordV1 = { ...screenRecord, document: { ...screenRecord.document, id: 'scene-copy', name: 'HUD copy', payload: { kind: 'scene-patch', scenePath: patch.scenePath, patch } } }
const scene: RenderedScene = {
  imageDataUrl: 'data:image/png;base64,aQ==',
  snapshot: { schemaVersion: 1, projectId, scenePath: patch.scenePath, viewport: patch.viewport, fingerprint: [], diagnostics: [], capturedAt: '', nodes: [{
    path: '/HUD/Label', parentPath: '/HUD', name: 'Label', type: 'Label', kind: 'control', childIndex: 0, children: [], visible: true,
    bounds: { x: 20, y: 30, width: 120, height: 40 }, properties: { position: { type: 'Vector2', x: 20, y: 30 }, size: { type: 'Vector2', x: 120, y: 40 } },
    localTransform: { type: 'Transform2D', x: { type: 'Vector2', x: 1, y: 0 }, y: { type: 'Vector2', x: 0, y: 1 }, origin: { type: 'Vector2', x: 20, y: 30 } },
    globalTransform: { type: 'Transform2D', x: { type: 'Vector2', x: 1, y: 0 }, y: { type: 'Vector2', x: 0, y: 1 }, origin: { type: 'Vector2', x: 20, y: 30 } },
    constraints: { editable: true, inherited: false, containerManaged: false },
  }] },
}

function deferred<T>() { let resolve!: (value: T) => void; let reject!: (error: Error) => void; const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail }); return { promise, resolve, reject } }

function assetHost(override: (endpoint: string, payload: Record<string, unknown>) => unknown = () => undefined) {
  return vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
    const custom = override(endpoint, payload)
    if (custom !== undefined) return { ok: true, value: await custom }
    const values: Record<string, unknown> = {
      status: { available: true }, 'project.discover': { projects: [{ id: projectId, name: 'Fixture', relativePath: '.' }] },
      'layout.list': { layouts: [] }, 'scene.list': { scenes: [] }, 'design.suggest': { suggestions: [] },
      'asset.list': { assets: [], collections: [], total: 0, offset: 0, limit: 60 },
      'design.createBlank': { design, layout: screenRecord, lint }, 'design.lint': { design: payload.design, lint },
      'design.save': { design: payload.design, layout: { ...screenRecord, version: { revision: 2, etag: 'two' } } },
      'layout.head': { version: { revision: 2, etag: 'two' } },
    }
    if (!(endpoint in values)) throw new Error(`Unexpected endpoint ${endpoint}`)
    return { ok: true, value: values[endpoint] }
  })
}

async function openBlank(call = assetHost()) {
  render(<AssetStudio scopeKey="review" call={call} queueAgentMessage={() => undefined} useInput={select => select({ draft: '', imageIds: [] })} />)
  await waitFor(() => expect(call.mock.calls.some(([endpoint]) => endpoint === 'design.suggest')).toBe(true))
  fireEvent.click(await screen.findByRole('button', { name: 'Create layout' }))
  await screen.findByRole('button', { name: 'Text' })
  return call
}

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
  vi.stubGlobal('PointerEvent', MouseEvent)
  vi.spyOn(window, 'prompt').mockReturnValue('Test screen')
})
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.unstubAllGlobals() })

describe('editing and shared-layout recovery', () => {
  it('shows actionable verification issues and clears them after a successful retry', async () => {
    const context = { fillRect() {}, save() {}, restore() {}, translate() {}, rotate() {}, fillText() {} }
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(context as never)
    vi.spyOn(HTMLCanvasElement.prototype, 'toDataURL').mockReturnValue('data:image/png;base64,fixture')
    let verified = false
    await openBlank(assetHost(endpoint => {
      if (endpoint === 'design.export') return { directory: '/fixture/export', lint, agentPrompt: 'Implement the saved design' }
      if (endpoint === 'design.verify') return { status: verified ? 'pass' : 'fail', checkedAt: '', targetScene: 'ui/new-screen.tscn', structureCoverage: verified ? 1 : 0, layoutCoverage: verified ? 1 : 0, assetCoverage: verified ? 1 : 0, issues: verified ? [] : [{ id: 'missing-target', severity: 'error', code: 'MISSING_NODE', message: 'Target scene ui/new-screen.tscn does not exist.', elementIds: [] }], notes: [] }
    }))
    fireEvent.click(screen.getByRole('button', { name: 'Export change package', exact: true }))
    fireEvent.click(await screen.findByRole('button', { name: 'Verify Agent result' }))
    const issues = await screen.findByRole('list', { name: 'Verification issues' })
    expect(issues.textContent).toContain('Target scene ui/new-screen.tscn does not exist.')
    verified = true
    fireEvent.click(screen.getByRole('button', { name: 'Verify Agent result' }))
    await waitFor(() => expect(screen.queryByRole('list', { name: 'Verification issues' })).toBeNull())
  })

  it.each(['page', 'project', 'export'])('saves edits made during every pending save before completing %s', async boundary => {
    const pending: ReturnType<typeof deferred<unknown>>[] = []
    const context = { fillRect() {}, save() {}, restore() {}, translate() {}, rotate() {}, fillText() {} }
    vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(context as never)
    vi.spyOn(HTMLCanvasElement.prototype, 'toDataURL').mockReturnValue('data:image/png;base64,fixture')
    const call = await openBlank(assetHost((endpoint, payload) => {
      if (endpoint === 'design.save') { const task = deferred<unknown>(); pending.push(task); return task.promise }
      if (endpoint === 'design.export') return { directory: '/fixture/export', lint, agentPrompt: 'Implement the saved design' }
    }))
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    if (boundary === 'page') fireEvent.click(screen.getByRole('button', { name: 'Change page' }))
    else if (boundary === 'project') fireEvent.change(screen.getByRole('combobox', { name: 'Godot project' }), { target: { value: '' } })
    else fireEvent.click(screen.getByRole('button', { name: 'Export change package', exact: true }))
    const saves = () => call.mock.calls.filter(([endpoint]) => endpoint === 'design.save')
    await waitFor(() => expect(pending).toHaveLength(1))
    for (let index = 0; index < 2; index++) {
      fireEvent.click(screen.getByRole('button', { name: 'Text' }))
      await act(async () => pending[index].resolve({ design: saves()[index][1].design, layout: { ...screenRecord, version: { revision: index + 2, etag: String(index + 2) } } }))
      await waitFor(() => expect(pending).toHaveLength(index + 2))
      expect(document.querySelectorAll('.gac-design-element')).toHaveLength(index + 3)
      expect(call.mock.calls.some(([endpoint]) => endpoint === 'design.export')).toBe(false)
      expect(saves()[index + 1][1]).toMatchObject({ version: { revision: index + 2, etag: String(index + 2) } })
    }
    await act(async () => pending[2].resolve({ design: saves()[2][1].design, layout: { ...screenRecord, version: { revision: 4, etag: '4' } } }))
    expect(saves().map(([, payload]) => (payload.design as GodotScreenDesignV1).elements.length)).toEqual([2, 3, 4])
    if (boundary === 'page') await screen.findByRole('button', { name: 'Create layout' })
    else if (boundary === 'project') await screen.findByText('Open a Godot workspace')
    else {
      await waitFor(() => expect(call.mock.calls.some(([endpoint]) => endpoint === 'design.export')).toBe(true))
      expect((call.mock.calls.find(([endpoint]) => endpoint === 'design.export')![1].design as GodotScreenDesignV1).elements).toHaveLength(4)
    }
  })

  it('keeps newer edits and undo history if the save required for leaving fails, then retries them', async () => {
    const first = deferred<unknown>(); const second = deferred<unknown>()
    let count = 0
    const call = await openBlank(assetHost((endpoint, payload) => {
      if (endpoint !== 'design.save') return
      count++
      if (count === 1) return first.promise
      if (count === 2) return second.promise
      return { design: payload.design, layout: { ...screenRecord, version: { revision: 3, etag: 'three' } } }
    }))
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    fireEvent.click(screen.getByRole('button', { name: 'Change page' }))
    await waitFor(() => expect(count).toBe(1))
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    await act(async () => first.resolve({ layout: { ...screenRecord, version: { revision: 2, etag: 'two' } } }))
    await waitFor(() => expect(count).toBe(2))
    await act(async () => second.reject(new Error('disk unavailable')))
    await screen.findByText('Autosave failed: disk unavailable')
    expect(document.querySelectorAll('.gac-design-element')).toHaveLength(3)
    expect((screen.getByRole('button', { name: 'Undo' }) as HTMLButtonElement).disabled).toBe(false)
    fireEvent.click(screen.getByRole('button', { name: 'Change page' }))
    await screen.findByRole('button', { name: 'Create layout' })
    const saves = call.mock.calls.filter(([endpoint]) => endpoint === 'design.save')
    expect(saves).toHaveLength(3)
    expect((saves[2][1].design as GodotScreenDesignV1).elements).toHaveLength(3)
    expect(saves[2][1].version).toEqual({ revision: 2, etag: 'two' })
  })

  it('keeps edits and undo history made while saving a local copy under its new identity', async () => {
    const pending = deferred<unknown>()
    let copyPayload: Record<string, unknown> | undefined
    const call = await openBlank(assetHost((endpoint, payload) => {
      if (endpoint === 'design.save' && payload.layoutId === design.id) throw Object.assign(new Error('Other editor saved'), { code: 'LAYOUT_CONFLICT' })
      if (endpoint === 'layout.copyLocal') { copyPayload = payload; return pending.promise }
      if (endpoint === 'design.save') return { design: payload.design, layout: { ...screenRecord, document: { ...screenRecord.document, id: 'design-copy' }, version: { revision: 2, etag: 'copy-two' } } }
    }))
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    fireEvent.click(await screen.findByRole('button', { name: 'Save local as copy' }))
    await waitFor(() => expect(copyPayload).toBeDefined())
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    const copiedDesign = { ...(copyPayload!.payload as { design: GodotScreenDesignV1 }).design, id: 'design-copy', name: 'Test screen copy' }
    await act(async () => pending.resolve({ layout: { ...screenRecord, document: { ...screenRecord.document, id: 'design-copy', name: copiedDesign.name, payload: { kind: 'screen-design', design: copiedDesign } }, version: { revision: 1, etag: 'copy-one' } } }))
    expect(document.querySelectorAll('.gac-design-element')).toHaveLength(3)
    expect((screen.getByRole('button', { name: 'Undo' }) as HTMLButtonElement).disabled).toBe(false)
    const copySaves = () => call.mock.calls.filter(([endpoint, payload]) => endpoint === 'design.save' && payload.layoutId === 'design-copy')
    await waitFor(() => expect(copySaves()).toHaveLength(1))
    expect(copySaves()[0][1]).toMatchObject({ version: { revision: 1, etag: 'copy-one' }, design: { id: 'design-copy', name: 'Test screen copy', elements: expect.any(Array) } })
    expect((copySaves()[0][1].design as GodotScreenDesignV1).elements).toHaveLength(3)
    fireEvent.click(screen.getByRole('button', { name: 'Undo' }))
    await waitFor(() => expect(copySaves()).toHaveLength(2))
    expect((copySaves()[1][1].design as GodotScreenDesignV1).elements).toHaveLength(2)
    expect((copySaves()[1][1].design as GodotScreenDesignV1).id).toBe('design-copy')
  })

  it('scopes asset keyboard editing to the editor and preserves text input keys', async () => {
    await openBlank()
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    const outside = document.createElement('button'); document.body.append(outside); outside.focus()
    for (const key of ['Delete', 'Backspace', 'ArrowRight']) fireEvent.keyDown(outside, { key })
    fireEvent.keyDown(outside, { key: 'z', ctrlKey: true })
    expect(document.querySelectorAll('.gac-design-element')).toHaveLength(2)
    const input = screen.getByDisplayValue('新的标题')
    fireEvent.keyDown(input, { key: 'Delete' })
    expect(document.querySelectorAll('.gac-design-element')).toHaveLength(2)
    fireEvent.keyDown(screen.getByTestId('asset-studio'), { key: 'Delete' })
    expect(document.querySelectorAll('.gac-design-element')).toHaveLength(1)
    outside.remove()
  })

  it.each(['pointercancel', 'blur'])('cancels asset drag and pan on %s without a later pointerup commit', async event => {
    const call = await openBlank()
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    await waitFor(() => expect(call.mock.calls.filter(([endpoint]) => endpoint === 'design.save')).toHaveLength(1))
    const element = document.querySelectorAll<HTMLElement>('.gac-design-element')[1]
    const original = element.style.left
    fireEvent.pointerDown(element, { clientX: 100, clientY: 100 })
    fireEvent.pointerMove(window, { clientX: 150, clientY: 100 })
    fireEvent(window, new Event(event))
    fireEvent.pointerUp(window, { clientX: 250, clientY: 100 })
    expect(element.style.left).toBe(original)
    const shell = document.querySelector<HTMLElement>('.gac-canvas-shell')!
    const plane = document.querySelector<HTMLElement>('.gac-canvas-transform')!
    const transform = plane.style.transform
    fireEvent.pointerDown(shell, { button: 1, clientX: 100, clientY: 100 })
    fireEvent.pointerMove(window, { clientX: 200, clientY: 150 })
    expect(shell.className).toContain('is-panning')
    fireEvent(window, new Event(event))
    fireEvent.pointerUp(window, { clientX: 250, clientY: 100 })
    expect(shell.className).not.toContain('is-panning')
    expect(plane.style.transform).toBe(transform)
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 350)) })
    expect(call.mock.calls.filter(([endpoint]) => endpoint === 'design.save')).toHaveLength(1)
  })

  it('protects locked backgrounds and groups with locked descendants from both delete keys', async () => {
    const group = { ...background, id: 'group', name: 'Group', kind: 'group' as const, godotType: 'Control' as const, locked: false, contextOnly: false, childIds: ['locked-child'] }
    const child = { ...background, id: 'locked-child', name: 'Locked child', parentId: 'group', contextOnly: false }
    const grouped = { ...design, elements: [background, group, child] }
    const call = await openBlank(assetHost(endpoint => endpoint === 'design.createBlank' ? { design: grouped, layout: screenRecord, lint } : undefined))
    fireEvent.click(screen.getByRole('tab', { name: 'Layers' }))
    fireEvent.click(screen.getByRole('button', { name: /Arena/ }))
    expect((screen.getByRole('button', { name: 'Delete' }) as HTMLButtonElement).disabled).toBe(true)
    expect(screen.getByLabelText('X').closest('fieldset')?.disabled).toBe(true)
    fireEvent.keyDown(screen.getByTestId('asset-studio'), { key: 'Delete' })
    fireEvent.click(screen.getByRole('button', { name: /Group Control/ }))
    fireEvent.keyDown(screen.getByTestId('asset-studio'), { key: 'Backspace' })
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    fireEvent.keyDown(screen.getByTestId('asset-studio'), { key: 'Delete' })
    await waitFor(() => expect(call.mock.calls.some(([endpoint]) => endpoint === 'design.save')).toBe(true))
    const latest = call.mock.calls.filter(([endpoint]) => endpoint === 'design.save').at(-1)![1].design as GodotScreenDesignV1
    expect(latest.elements.map(element => element.id)).toEqual(['background', 'group', 'locked-child'])
  })

  it.each(['head', 'open', 'lint'])('keeps a local edit when a shared %s request returns late', async stage => {
    let poll!: () => void
    vi.spyOn(window, 'setInterval').mockImplementation(callback => { poll = callback as () => void; return 99 })
    const pending = deferred<unknown>()
    const remote = { ...screenRecord, version: { revision: 3, etag: 'remote' } }
    let refreshing = false
    const call = await openBlank(assetHost((endpoint, payload) => {
      if (endpoint === 'layout.head') { refreshing = true; return stage === 'head' ? pending.promise : { version: remote.version } }
      if (endpoint === 'layout.open') return stage === 'open' ? pending.promise : { layout: remote }
      if (endpoint === 'design.lint' && refreshing && payload.design === remote.document.payload.design) return stage === 'lint' ? pending.promise : { design, lint }
    }))
    await waitFor(() => expect(poll).toBeTypeOf('function'))
    await act(async () => poll())
    fireEvent.click(screen.getByRole('button', { name: 'Text' }))
    await act(async () => pending.resolve(stage === 'head' ? { version: remote.version } : stage === 'open' ? { layout: remote } : { design, lint }))
    expect(screen.getByDisplayValue('新的标题')).toBeTruthy()
    await waitFor(() => expect(call.mock.calls.some(([endpoint, payload]) => endpoint === 'design.save' && (payload.design as GodotScreenDesignV1).elements.some(element => element.kind === 'text'))).toBe(true))
  })

  it('opens the selected scene copy by layout ID and previews its own patch', async () => {
    const copyPatch = { ...patch, sceneNotes: 'The independent copy' }
    const copy = { ...sceneRecord, document: { ...sceneRecord.document, payload: { kind: 'scene-patch' as const, scenePath: patch.scenePath, patch: copyPatch } } }
    const call = assetHost(endpoint => {
      if (endpoint === 'layout.list') return { layouts: [{ id: copy.document.id, name: copy.document.name, kind: 'scene-patch', scenePath: patch.scenePath, revision: 1 }] }
      if (endpoint === 'layout.open') return { layout: copy }
      if (endpoint === 'scene.preview') return scene
    })
    render(<AssetStudio call={call} queueAgentMessage={() => undefined} useInput={select => select({ draft: '', imageIds: [] })} />)
    fireEvent.click(await screen.findByRole('button', { name: /HUD copy/ }))
    await screen.findByRole('button', { name: 'Select Label' })
    expect(call.mock.calls.some(([endpoint, payload]) => endpoint === 'layout.open' && payload.layoutId === 'scene-copy')).toBe(true)
    expect(call.mock.calls.some(([endpoint, payload]) => endpoint === 'scene.preview' && payload.patch === copyPatch)).toBe(true)
    expect(call.mock.calls.some(([endpoint]) => endpoint === 'layout.importScene')).toBe(false)
  })
})

describe('scene interaction recovery', () => {
  function mountScene(call: ReturnType<typeof vi.fn>, model = scene, onBack = vi.fn()) {
    render(<SceneStudio projectId={projectId} layout={sceneRecord} rendered={model} call={call} queueAgentMessage={() => undefined} onBack={onBack} />)
    fireEvent.click(screen.getByRole('button', { name: /Label Label/ }))
    return onBack
  }
  function setX(value: number) { fireEvent.blur(screen.getByLabelText('X'), { target: { value: String(value) } }) }
  const saves = (call: ReturnType<typeof vi.fn>) => call.mock.calls.filter(([endpoint]) => endpoint === 'layout.save')
  const savedPosition = (call: ReturnType<typeof vi.fn>) => saves(call).at(-1)![1].payload.patch.operations.at(-1).after.position

  it('exports the selected layout identity and the latest patch after pending saves', async () => {
    const pending = deferred<unknown>()
    const call = vi.fn((endpoint: string) => endpoint === 'layout.save' ? pending.promise : Promise.resolve(endpoint === 'design.export' ? { directory: '/fixture/scene-export', files: { patch: 'layout.patch.json', snapshot: 'scene.snapshot.json', instructions: 'agent-instructions.md', before: 'before.png', after: 'after.png' }, agentPrompt: 'Implement the saved scene' } : scene))
    mountScene(call)
    setX(45)
    await waitFor(() => expect(saves(call)).toHaveLength(1))
    fireEvent.click(screen.getByRole('button', { name: 'Export change package', exact: true }))
    await act(async () => pending.resolve({ layout: { ...sceneRecord, version: { revision: 2, etag: 'two' } } }))
    await waitFor(() => expect(call.mock.calls.some(([endpoint]) => endpoint === 'design.export')).toBe(true))
    expect((await screen.findByRole('status', { name: 'Export result' })).textContent).toContain('/fixture/scene-export')
    expect(call.mock.calls.find(([endpoint]) => endpoint === 'design.export')![1]).toMatchObject({ projectId, layoutId: sceneRecord.document.id, patch: { operations: [expect.objectContaining({ after: { position: { type: 'Vector2', x: 45, y: 30 } } })] } })
  })

  it('waits for every pending scene save before returning to layouts', async () => {
    const first = deferred<unknown>(); const second = deferred<unknown>()
    const call = vi.fn((endpoint: string) => endpoint === 'layout.save' ? saves(call).length === 1 ? first.promise : second.promise : Promise.resolve(scene))
    const onBack = mountScene(call)
    setX(30)
    await waitFor(() => expect(saves(call)).toHaveLength(1))
    fireEvent.click(screen.getByRole('button', { name: '← Layouts' }))
    setX(40)
    await act(async () => first.resolve({ layout: { ...sceneRecord, version: { revision: 2, etag: 'two' } } }))
    expect(onBack).not.toHaveBeenCalled()
    expect(saves(call)).toHaveLength(2)
    expect(saves(call)[1][1]).toMatchObject({ expectedRevision: 2, expectedEtag: 'two' })
    expect(savedPosition(call).x).toBe(40)
    await act(async () => second.resolve({ layout: { ...sceneRecord, version: { revision: 3, etag: 'three' } } }))
    expect(onBack).toHaveBeenCalledTimes(1)
  })

  it.each(['disk', 'conflict'])('retains scene edits on return after a %s save failure', async kind => {
    let failed = true
    const call = vi.fn(async (endpoint: string) => {
      if (endpoint !== 'layout.save') return scene
      if (failed) throw Object.assign(new Error('save unavailable'), { code: kind === 'conflict' ? 'LAYOUT_CONFLICT' : 'DISK_ERROR' })
      return { layout: { ...sceneRecord, version: { revision: 2, etag: 'two' } } }
    })
    const onBack = mountScene(call)
    setX(30)
    await screen.findByText(kind === 'conflict' ? 'Another editor saved this layout.' : 'Save failed: save unavailable')
    fireEvent.click(screen.getByRole('button', { name: '← Layouts' }))
    await screen.findByText(/Cannot leave with unsaved edits/)
    expect(onBack).not.toHaveBeenCalled()
    expect((screen.getByLabelText('X') as HTMLInputElement).value).toBe('30')
    expect((screen.getByRole('button', { name: 'Undo' }) as HTMLButtonElement).disabled).toBe(false)
    if (kind === 'disk') {
      failed = false
      fireEvent.click(screen.getByRole('button', { name: 'Retry save' }))
      await screen.findByText('Autosaved · v2')
      fireEvent.click(screen.getByRole('button', { name: '← Layouts' }))
      await waitFor(() => expect(onBack).toHaveBeenCalledTimes(1))
      expect(savedPosition(call).x).toBe(30)
    }
  })

  it('keeps absolute scene bounds current while older previews are delayed', async () => {
    const preview = deferred<RenderedScene>()
    let revision = 1
    const call = vi.fn(async (endpoint: string) => endpoint === 'layout.save' ? { layout: { ...sceneRecord, version: { revision: ++revision, etag: String(revision) } } } : preview.promise)
    mountScene(call)
    setX(30)
    await waitFor(() => expect(call.mock.calls.filter(([endpoint]) => endpoint === 'scene.preview')).toHaveLength(1))
    setX(40)
    await waitFor(() => expect(saves(call)).toHaveLength(2))
    expect(savedPosition(call).x).toBe(40)
    expect((screen.getByLabelText('X') as HTMLInputElement).value).toBe('40')
    expect(saves(call).map(([, payload]) => payload.expectedRevision)).toEqual([1, 2])
    await act(async () => preview.resolve(scene))
    expect((screen.getByLabelText('X') as HTMLInputElement).value).toBe('40')
  })

  it.each([
    { name: 'scale 2', linear: [2, 0, 0, 2], expected: [70, 30] },
    { name: '90 degree rotation', linear: [0, 1, -1, 0], expected: [20, -70] },
    { name: 'scale 2 with a locally rotated child', linear: [0, 2, -2, 0], local: [0, 1, -1, 0], expected: [70, 30] },
  ])('converts drag and absolute bounds through the $name parent', async ({ linear, expected, local }) => {
    const node = scene.snapshot.nodes[0]
    const model = { ...scene, snapshot: { ...scene.snapshot, nodes: [{ ...node, globalTransform: { ...node.globalTransform, x: { type: 'Vector2' as const, x: linear[0], y: linear[1] }, y: { type: 'Vector2' as const, x: linear[2], y: linear[3] } } }] } }
    if (local) model.snapshot.nodes[0].localTransform = { ...node.localTransform, x: { type: 'Vector2', x: local[0], y: local[1] }, y: { type: 'Vector2', x: local[2], y: local[3] } }
    const call = vi.fn(async (endpoint: string) => endpoint === 'layout.save' ? { layout: { ...sceneRecord, version: { revision: 2, etag: 'two' } } } : model)
    mountScene(call, model)
    fireEvent.pointerDown(screen.getByRole('button', { name: 'Select Label' }), { clientX: 100, clientY: 100 })
    fireEvent.pointerUp(window, { clientX: 200, clientY: 100 })
    await waitFor(() => expect(saves(call)).toHaveLength(1))
    expect(savedPosition(call)).toMatchObject({ x: expected[0], y: expected[1] })
    expect((screen.getByLabelText('X') as HTMLInputElement).value).toBe('120')
    setX(220)
    await waitFor(() => expect(saves(call)).toHaveLength(2))
    expect(savedPosition(call)).toMatchObject({ x: 2 * expected[0] - 20, y: 2 * expected[1] - 30 })
  })

  it.each([
    { name: 'scale 2', linear: [2, 0, 0, 2], bounds: [241, 80.5] },
    { name: '90 degree rotation', linear: [0, 1, -1, 0], bounds: [40.25, 120.5] },
    { name: '45 degree rotation', linear: [Math.SQRT1_2, Math.SQRT1_2, -Math.SQRT1_2, Math.SQRT1_2], bounds: [160.75 * Math.SQRT1_2, 160.75 * Math.SQRT1_2] },
  ])('shows and preserves effective local dimensions under $name while previews are pending', async ({ linear, bounds }) => {
    const node = scene.snapshot.nodes[0]
    const model = { ...scene, snapshot: { ...scene.snapshot, nodes: [{ ...node,
      properties: { ...node.properties, size: { type: 'Vector2' as const, x: 120.5, y: 40.25 } },
      bounds: { ...node.bounds, width: bounds[0], height: bounds[1] },
      globalTransform: { ...node.globalTransform, x: { type: 'Vector2' as const, x: linear[0], y: linear[1] }, y: { type: 'Vector2' as const, x: linear[2], y: linear[3] } },
    }] } }
    const preview = deferred<RenderedScene>()
    let revision = 1
    const call = vi.fn(async (endpoint: string) => endpoint === 'layout.save' ? { layout: { ...sceneRecord, version: { revision: ++revision, etag: String(revision) } } } : preview.promise)
    mountScene(call, model)
    expect(screen.getByRole('heading', { name: 'Local size' })).toBeTruthy()
    expect((screen.getByLabelText('WIDTH') as HTMLInputElement).value).toBe('120.5')
    expect((screen.getByLabelText('HEIGHT') as HTMLInputElement).value).toBe('40.25')
    fireEvent.blur(screen.getByLabelText('WIDTH'))
    await act(async () => {})
    expect(saves(call)).toHaveLength(0)
    fireEvent.blur(screen.getByLabelText('WIDTH'), { target: { value: '150.5' } })
    await waitFor(() => expect(saves(call)).toHaveLength(1))
    expect(saves(call)[0][1].payload.patch.operations.at(-1).after).toEqual({ size: { type: 'Vector2', x: 150.5, y: 40.25 } })
    expect((screen.getByLabelText('WIDTH') as HTMLInputElement).value).toBe('150.5')
    fireEvent.blur(screen.getByLabelText('HEIGHT'), { target: { value: '60.25' } })
    await waitFor(() => expect(saves(call)).toHaveLength(2))
    expect(saves(call)[1][1].payload.patch.operations.at(-1).after).toEqual({ size: { type: 'Vector2', x: 150.5, y: 60.25 } })
    await act(async () => preview.resolve(model))
    expect((screen.getByLabelText('WIDTH') as HTMLInputElement).value).toBe('150.5')
    expect((screen.getByLabelText('HEIGHT') as HTMLInputElement).value).toBe('60.25')
    fireEvent.click(screen.getByRole('button', { name: 'Undo' }))
    expect((screen.getByLabelText('WIDTH') as HTMLInputElement).value).toBe('150.5')
    expect((screen.getByLabelText('HEIGHT') as HTMLInputElement).value).toBe('40.25')
  })

  it('clears the drag transform on success, cancellation, and unmount', async () => {
    const moved = { ...scene, snapshot: { ...scene.snapshot, nodes: [{ ...scene.snapshot.nodes[0], bounds: { ...scene.snapshot.nodes[0].bounds, x: 120 } }] } }
    const call = vi.fn(async (endpoint: string) => endpoint === 'layout.save' ? { layout: { ...sceneRecord, version: { revision: 2, etag: 'two' } } } : moved)
    const view = render(<SceneStudio projectId={projectId} layout={sceneRecord} rendered={scene} call={call} queueAgentMessage={() => undefined} onBack={() => undefined} />)
    const overlay = screen.getByRole('button', { name: 'Select Label' })
    const drag = () => { fireEvent.pointerDown(overlay, { clientX: 100, clientY: 100 }); fireEvent.pointerMove(window, { clientX: 200, clientY: 100 }); expect(overlay.style.transform).toBe('translate(100px, 0px)') }
    drag(); fireEvent.pointerUp(window, { clientX: 200, clientY: 100 })
    await waitFor(() => expect(overlay.style.left).toBe('120px'))
    expect(overlay.style.transform).toBe('')
    drag(); fireEvent.pointerCancel(window)
    expect(overlay.style.transform).toBe('')
    expect(call.mock.calls.filter(([endpoint]) => endpoint === 'layout.save')).toHaveLength(1)
    drag(); view.unmount()
    expect(overlay.style.transform).toBe('')
  })

  it('keeps scene undo history when an earlier shared preview arrives after a local edit', async () => {
    let poll!: () => void
    vi.spyOn(window, 'setInterval').mockImplementation(callback => { poll = callback as () => void; return 99 })
    const preview = deferred<RenderedScene>()
    let previewCalls = 0
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}) => {
      if (endpoint === 'layout.head') return { version: { revision: 2, etag: 'remote' } }
      if (endpoint === 'layout.open') return { layout: { ...sceneRecord, version: { revision: 2, etag: 'remote' } } }
      if (endpoint === 'scene.preview') return ++previewCalls === 1 ? preview.promise : scene
      if (endpoint === 'layout.save') return { layout: { ...sceneRecord, document: { ...sceneRecord.document, payload: payload.payload }, version: { revision: 3, etag: 'local' } } }
      throw new Error(endpoint)
    })
    render(<SceneStudio projectId={projectId} layout={sceneRecord} rendered={scene} call={call} queueAgentMessage={() => undefined} onBack={() => undefined} />)
    await act(async () => poll())
    fireEvent.pointerDown(screen.getByRole('button', { name: 'Select Label' }), { clientX: 100, clientY: 100 })
    fireEvent.pointerUp(window, { clientX: 200, clientY: 100 })
    await act(async () => preview.resolve(scene))
    expect((screen.getByRole('button', { name: 'Undo' }) as HTMLButtonElement).disabled).toBe(false)
    expect(call.mock.calls.some(([endpoint, payload]) => endpoint === 'layout.save' && JSON.stringify(payload.payload).includes('120'))).toBe(true)
  })

  it('opens the scene inspector and dismisses it with Escape or its close control', () => {
    render(<SceneStudio projectId={projectId} layout={sceneRecord} rendered={scene} call={vi.fn()} queueAgentMessage={() => undefined} onBack={() => undefined} />)
    fireEvent.click(screen.getByRole('button', { name: 'Inspect' }))
    expect(screen.getByLabelText('Scene inspector').className).toContain('is-open')
    fireEvent.keyDown(window, { key: 'Escape' })
    expect(screen.getByRole('button', { name: 'Inspect' }).getAttribute('aria-expanded')).toBe('false')
    fireEvent.click(screen.getByRole('button', { name: 'Inspect' }))
    fireEvent.click(screen.getByRole('button', { name: 'Close inspector' }))
    expect(screen.getByLabelText('Scene inspector').className).not.toContain('is-open')
  })
})


describe('Fable usability findings', () => {
  it('keeps a placed image visible as a placeholder and lets failed previews retry', async () => {
    const image = { id: 'asset-sprite', path: 'assets/sprite.png', label: 'sprite.png', kind: 'image', category: 'other', availability: 'editable', width: 32, height: 32, tags: [], references: [], usageCount: 0 }
    const pending = deferred<unknown>()
    let attempts = 0
    let recovered = false
    const call = await openBlank(assetHost(endpoint => {
      if (endpoint === 'asset.list') return { assets: [image], collections: [{ id: 'all', label: 'All assets', count: 1 }], total: 1, offset: 0, limit: 60 }
      if (endpoint === 'asset.thumbnail') { attempts++; return recovered ? { assetId: image.id, imageDataUrl: 'data:image/png;base64,c3ByaXRl' } : pending.promise }
    }))
    await waitFor(() => expect(call.mock.calls.some(([endpoint]) => endpoint === 'asset.thumbnail')).toBe(true))
    fireEvent.doubleClick(document.querySelector('.gac-asset-card')!)
    expect(document.querySelector('.gac-image-placeholder')?.textContent).toContain('Loading image')
    await waitFor(() => expect(attempts).toBeGreaterThan(1))
    await act(async () => pending.reject(new Error('preview failed')))
    const retry = await screen.findByRole('button', { name: 'Retry 1 failed previews' })
    expect(document.querySelector('.gac-image-placeholder')?.textContent).toContain('Preview unavailable')
    recovered = true
    fireEvent.click(retry)
    await waitFor(() => expect(document.querySelector('.gac-design-element img')?.getAttribute('src')).toBe('data:image/png;base64,c3ByaXRl'))
    expect(screen.queryByRole('button', { name: /failed previews/ })).toBeNull()
  })

  it('aligns one item to the right and bottom edges of the viewport', async () => {
    await openBlank()
    fireEvent.click(screen.getByRole('button', { name: 'Text', exact: true }))
    const width = Number((screen.getByLabelText('WIDTH') as HTMLInputElement).value)
    const height = Number((screen.getByLabelText('HEIGHT') as HTMLInputElement).value)
    fireEvent.click(screen.getByRole('button', { name: 'Right', exact: true }))
    expect((screen.getByLabelText('X') as HTMLInputElement).value).toBe(String(640 - width))
    fireEvent.click(screen.getByRole('button', { name: 'Bottom', exact: true }))
    expect((screen.getByLabelText('Y') as HTMLInputElement).value).toBe(String(360 - height))
  })

  it('keeps the layer list available while an element is selected', async () => {
    await openBlank()
    fireEvent.click(screen.getByRole('button', { name: 'Text', exact: true }))
    fireEvent.click(screen.getByRole('tab', { name: 'Layers' }))
    const layers = screen.getByRole('tabpanel', { name: 'Layers' })
    expect(layers.textContent).toContain('Arena')
    expect(layers.querySelectorAll('button')).toHaveLength(2)
    expect(screen.getByLabelText('Text')).toBeTruthy()
  })

  it('retains stale capture edits and offers a review package without sending it to the Agent', async () => {
    const captured: RenderedScene = { ...scene, snapshot: { ...scene.snapshot, diagnostics: [{ severity: 'info', code: 'RUNTIME_CAPTURE', message: 'Captured', sourcePath: 'main.tscn' }] } }
    const send = vi.fn()
    const call = vi.fn(async (endpoint: string, payload?: Record<string, unknown>) => {
      if (endpoint === 'design.export' && !payload?.reviewOnly) throw Object.assign(new Error('Game source changed'), { code: 'SOURCE_CHANGED' })
      if (endpoint === 'design.export') return { directory: '/game/.ui-studio/review', files: { patch: 'patch.json' }, reviewOnly: true, agentPrompt: 'Review only' }
      throw new Error(endpoint)
    })
    render(<SceneStudio projectId={projectId} layout={sceneRecord} rendered={captured} call={call} queueAgentMessage={send} onBack={() => undefined} />)
    fireEvent.click(screen.getByRole('button', { name: 'Export change package' }))
    const review = await screen.findByRole('button', { name: 'Export saved changes for review' })
    expect(screen.getByText(/Your edits remain in this layout/)).toBeTruthy()
    expect((screen.getByRole('button', { name: 'Send to Agent' }) as HTMLButtonElement).disabled).toBe(true)
    fireEvent.click(review)
    expect((await screen.findByRole('status', { name: 'Export result' })).textContent).toContain('Review package ready')
    expect(call).toHaveBeenLastCalledWith('design.export', expect.objectContaining({ patch, reviewOnly: true }))
    expect(send).not.toHaveBeenCalled()
  })

  it('explains a capture with no editable nodes and a reference-only export', () => {
    const captured: RenderedScene = { ...scene, snapshot: { ...scene.snapshot, diagnostics: [{ severity: 'info', code: 'RUNTIME_CAPTURE', message: 'Captured from scripts', sourcePath: 'main.tscn' }], nodes: scene.snapshot.nodes.map(node => ({ ...node, constraints: { ...node.constraints, editable: false, reason: 'Custom drawing stays locked.' } })) } }
    render(<SceneStudio projectId={projectId} layout={sceneRecord} rendered={captured} call={vi.fn()} queueAgentMessage={() => undefined} onBack={() => undefined} />)
    expect(screen.getByText('No editable nodes in this snapshot')).toBeTruthy()
    expect(screen.getByRole('status', { name: 'Runtime snapshot' }).textContent).toContain('0 editable nodes')
    expect(screen.getByRole('status', { name: 'Runtime snapshot' }).textContent).toContain('Export contains reference files only')
    fireEvent.click(screen.getByRole('button', { name: 'Select Label' }))
    expect(screen.getByText('Custom drawing stays locked.')).toBeTruthy()
  })

  it('identifies transparent input regions without disabling their geometry', () => {
    const node = { ...scene.snapshot.nodes[0], type: 'Button', properties: { ...scene.snapshot.nodes[0].properties, text: 'Start' }, constraints: { ...scene.snapshot.nodes[0].constraints, reason: 'Normal text and background are transparent.' } }
    const captured: RenderedScene = { ...scene, snapshot: { ...scene.snapshot, nodes: [node], diagnostics: [
      { severity: 'info', code: 'RUNTIME_CAPTURE', message: 'Captured', sourcePath: 'main.tscn' },
      { severity: 'info', code: 'TRANSPARENT_BUTTON', message: node.constraints.reason, nodePath: node.path },
    ] } }
    render(<SceneStudio projectId={projectId} layout={sceneRecord} rendered={captured} call={vi.fn()} queueAgentMessage={() => undefined} onBack={() => undefined} />)
    expect(screen.getByRole('status', { name: 'Runtime snapshot' }).textContent).toContain('1 transparent input region')
    expect(screen.getByRole('complementary', { name: 'Scene tree' }).textContent).toContain('Transparent input region')
    fireEvent.click(screen.getByRole('button', { name: 'Select Label' }))
    expect(screen.getByText('Normal text and background are transparent.')).toBeTruthy()
    expect((screen.getByLabelText('X') as HTMLInputElement).disabled).toBe(false)
    expect((screen.getByLabelText('Text (transparent)') as HTMLTextAreaElement).disabled).toBe(false)
  })
})
