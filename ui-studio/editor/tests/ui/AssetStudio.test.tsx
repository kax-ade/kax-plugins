// @vitest-environment jsdom
import React from 'react'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { UiStudioView } from '../../src/client/UiStudioView.js'
import { renderPng } from '../../src/client/AssetStudio.js'
import { defaultAnchors } from '../../src/shared/screen-design.js'
import type { AssetCatalogV1, GodotScreenDesignV1, RpcResult } from '../../src/shared/types.js'

const design: GodotScreenDesignV1 = {
  schemaVersion: 1, pluginVersion: '0.4.0', id: 'design-gameplay-hud', projectId: 'project', name: 'Gameplay HUD', pageKind: 'gameplay-hud',
  viewport: { width: 1152, height: 648 }, safeArea: { left: 16, top: 16, right: 1136, bottom: 632 }, targetScene: 'Scenes/UI/HUD.tscn',
  baseFingerprint: [{ path: 'project.godot', sha256: 'hash' }], notes: '', createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
  elements: [{ id: 'context-background', name: 'Arena', kind: 'rectangle', godotType: 'ColorRect', parentId: null, childIds: [], x: 0, y: 0, width: 1152, height: 648, rotation: 0, opacity: 1, zIndex: -100, visible: true, locked: true, contextOnly: true, anchors: defaultAnchors('full-rect'), backgroundColor: '#132421', confidence: 'inferred', provenance: 'Fixture context.' }],
}

const catalog: AssetCatalogV1 = {
  projectId: 'project', assets: [{ id: 'asset-skill', path: 'assets/ui/skill_icons/skill_wave.png', canonicalPath: 'assets/ui/skill_icons/skill_wave.png', label: 'skill_wave.png', kind: 'image', category: 'skill-icons', availability: 'editable', sha256: 'asset-hash', byteSize: 10, width: 96, height: 96, hasAlpha: true, tags: ['skill'], usageCount: 2, references: [] }],
  collections: [{ id: 'all', label: 'All visual assets', description: '', count: 1 }, { id: 'skill-icons', label: 'Skill icons', description: '', count: 1 }], total: 1, offset: 0, limit: 60, query: '', category: 'gameplay-hud', scannedAt: '2026-01-01T00:00:00.000Z',
}

const buttonCatalog: AssetCatalogV1 = {
  ...catalog,
  assets: [
    ...(['normal', 'hover', 'pressed', 'disabled'] as const).map((state) => ({
      id: `art-button-${state}`, path: `Art/modal/button_long_${state}-v1.png`, canonicalPath: `Art/modal/button_long_${state}-v1.png`, label: `button_long_${state}-v1.png`, kind: 'image' as const, category: 'modal' as const, availability: 'editable' as const, sha256: `art-${state}`, byteSize: 10, width: 240, height: 72, hasAlpha: true, tags: ['button'], usageCount: 0, references: [], family: 'Art/modal/button_long', state,
    })),
    ...(['normal', 'hover', 'pressed', 'disabled'] as const).map((state) => ({
      id: `production-button-${state}`, path: `assets/ui/modal/button_long_${state}.png`, canonicalPath: `assets/ui/modal/button_long_${state}.png`, label: `button_long_${state}.png`, kind: 'image' as const, category: 'modal' as const, availability: 'editable' as const, sha256: `production-${state}`, byteSize: 10, width: 240, height: 72, hasAlpha: true, tags: ['button'], usageCount: 2, references: [], family: 'assets/ui/modal/button_long', state,
    })),
  ],
  total: 8,
}

describe('Asset Canvas', () => {
  beforeEach(() => {
    class ResizeObserver { observe(): void {} disconnect(): void {} }
    vi.stubGlobal('ResizeObserver', ResizeObserver)
  })
  afterEach(() => { cleanup(); Object.defineProperty(window, 'innerWidth', { configurable: true, value: 1024 }); vi.restoreAllMocks(); vi.unstubAllGlobals() })

  it('requires trust and stays busy until the host confirms cancellation cleanup', async () => {
    let captureSignal: AbortSignal | undefined
    let finishCapture!: (result: RpcResult<unknown>) => void
    const call = vi.fn(async (endpoint: string, payload?: Record<string, unknown>, signal?: AbortSignal): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Game', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'scene.list') return { ok: true, value: { scenes: [{ path: 'main.tscn', isMain: true, runtimeBuilt: true, suggestedScenes: [] }] } }
      if (endpoint === 'layout.list') return { ok: true, value: { layouts: [] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [] } }
      if (endpoint === 'asset.list') { expect(payload?.category).toBe('all'); return { ok: true, value: catalog } }
      if (endpoint === 'layout.startCapture') {
        expect(payload).toMatchObject({ scenePath: 'main.tscn', allowScripts: true, delaySeconds: 3 })
        return { ok: true, value: { captureId: 'capture-one' } }
      }
      if (endpoint === 'layout.cancelCapture') return { ok: true, value: { state: 'cancelling', phase: 'Cleaning up' } }
      if (endpoint === 'layout.captureStatus') {
        captureSignal = signal
        return new Promise(resolve => { finishCapture = resolve })
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={selector => selector({ draft: '', imageIds: [] })} />)
    const capture = await screen.findByRole('button', { name: 'Capture layout' }) as HTMLButtonElement
    expect(capture.disabled).toBe(true)
    const trust = screen.getByRole('checkbox', { name: 'I trust this game and allow its scripts to run for capture' }) as HTMLInputElement
    const user = userEvent.setup()
    await user.click(trust)
    expect(capture.disabled).toBe(false)
    await user.click(capture)
    await user.click(await screen.findByRole('button', { name: 'Cancel capture' }))
    expect(call.mock.calls.some(([endpoint]) => endpoint === 'layout.cancelCapture')).toBe(true)
    expect((screen.getByRole('button', { name: 'Cancelling…' }) as HTMLButtonElement).disabled).toBe(true)
    expect(capture.disabled).toBe(true)
    await user.click(capture)
    expect(call.mock.calls.filter(([endpoint]) => endpoint === 'layout.startCapture')).toHaveLength(1)
    expect(captureSignal?.aborted).toBe(false)
    finishCapture({ ok: true, value: { state: 'running', phase: 'Old status reply' } })
    await waitFor(() => expect(call.mock.calls.filter(([endpoint]) => endpoint === 'layout.captureStatus')).toHaveLength(2))
    expect((screen.getByRole('button', { name: 'Cancelling…' }) as HTMLButtonElement).disabled).toBe(true)
    finishCapture({ ok: true, value: { state: 'cancelled' } })
    const cancelled = await screen.findByText('Capture cancelled.')
    expect(cancelled.closest('[role="status"]')).toBeTruthy()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(trust.checked).toBe(false)
    expect(capture.disabled).toBe(true)
  })

  it.each(['view closes before start returns', 'status request fails'])('cancels the host job when %s', async scenario => {
    let finishStart!: (reply: RpcResult<unknown>) => void
    const call = vi.fn(async (endpoint: string): Promise<RpcResult<unknown>> => {
      const values: Record<string, unknown> = {
        status: { available: true },
        'project.discover': { projects: [{ id: 'project', name: 'Game', relativePath: '.', viewport: design.viewport }] },
        'scene.list': { scenes: [{ path: 'main.tscn', isMain: true, runtimeBuilt: true }] },
        'layout.list': { layouts: [] }, 'design.suggest': { suggestions: [] }, 'asset.list': catalog,
        'asset.thumbnail': { imageDataUrl: '' }, 'layout.cancelCapture': { state: 'cancelling' },
      }
      if (endpoint === 'layout.startCapture') return new Promise(resolve => { finishStart = resolve })
      if (endpoint === 'layout.captureStatus') throw new Error('connection interrupted')
      return { ok: true, value: values[endpoint] }
    })
    const view = render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={selector => selector({ draft: '', imageIds: [] })} />)
    fireEvent.click(await screen.findByRole('checkbox', { name: 'I trust this game and allow its scripts to run for capture' }))
    fireEvent.click(screen.getByRole('button', { name: 'Capture layout' }))
    await waitFor(() => expect(finishStart).toBeTypeOf('function'))
    if (scenario.startsWith('view')) view.unmount()
    finishStart({ ok: true, value: { captureId: 'late-capture' } })
    await waitFor(() => expect(call.mock.calls.some(([endpoint]) => endpoint === 'layout.cancelCapture')).toBe(true))
    if (scenario.startsWith('status')) await screen.findByText('connection interrupted')
  })

  it('center-crops covered images in exported PNGs instead of stretching them', async () => {
    const drawImage = vi.fn()
    const createPattern = vi.fn(() => 'repeat-pattern')
    const context = {
      fillStyle: '', globalAlpha: 1, font: '', textAlign: '', textBaseline: '',
      fillRect: vi.fn(), save: vi.fn(), restore: vi.fn(), translate: vi.fn(), rotate: vi.fn(),
      beginPath: vi.fn(), rect: vi.fn(), clip: vi.fn(), drawImage, createPattern, fillText: vi.fn(),
    }
    const originalCreateElement = document.createElement.bind(document)
    vi.spyOn(document, 'createElement').mockImplementation((tagName) => tagName === 'canvas'
      ? { width: 0, height: 0, getContext: () => context, toDataURL: () => 'data:image/png;base64,target' } as unknown as HTMLCanvasElement
      : originalCreateElement(tagName))
    class LoadedImage {
      naturalWidth = 200
      naturalHeight = 100
      onload?: () => void
      onerror?: () => void
      set src(_value: string) { this.onload?.() }
    }
    vi.stubGlobal('Image', LoadedImage)
    const covered: GodotScreenDesignV1 = {
      ...design, viewport: { width: 100, height: 100 },
      elements: [{ ...design.elements[0], kind: 'image', godotType: 'TextureRect', assetId: 'asset-cover', assetPath: 'assets/cover.png', stretchMode: 'keep-aspect-covered', width: 100, height: 100 }],
    }
    await expect(renderPng(covered, new Map([['asset-cover', 'data:image/png;base64,source']]))).resolves.toBe('data:image/png;base64,target')
    expect(context.rect).toHaveBeenCalledWith(0, 0, 100, 100)
    expect(context.clip).toHaveBeenCalledOnce()
    expect(drawImage).toHaveBeenCalledWith(expect.any(LoadedImage), -50, 0, 200, 100)

    const tiled: GodotScreenDesignV1 = {
      ...covered,
      viewport: { width: 55, height: 25 },
      elements: [{ ...covered.elements[0], stretchMode: 'tile', width: 55, height: 25 }],
    }
    await renderPng(tiled, new Map([['asset-cover', 'data:image/png;base64,source']]))
    expect(createPattern).toHaveBeenCalledWith(expect.any(LoadedImage), 'repeat')
    expect(context.fillRect).toHaveBeenCalledWith(0, 0, 55, 25)
    expect(drawImage).toHaveBeenCalledTimes(1)

    const load = vi.fn(async function (this: LoadedFontFace) { return this })
    class LoadedFontFace {
      constructor(readonly family: string, readonly source: string) {}
      load = load
    }
    const add = vi.fn()
    vi.stubGlobal('FontFace', LoadedFontFace)
    const previousFonts = Object.getOwnPropertyDescriptor(document, 'fonts')
    Object.defineProperty(document, 'fonts', { configurable: true, value: { add } })
    try {
      const withFont: GodotScreenDesignV1 = {
        ...covered,
        elements: [{ ...covered.elements[0], kind: 'text', godotType: 'Label', assetId: undefined, assetPath: undefined, stretchMode: undefined, fontAssetId: 'asset-project-font', text: '刀盾' }],
      }
      await renderPng(withFont, new Map([['asset-project-font', 'data:font/ttf;base64,Zm9udA==']]))
      expect(load).toHaveBeenCalledOnce()
      expect(add).toHaveBeenCalledOnce()
      expect(context.font).toContain('gdu-asset-project-font')
      expect(context.fillText).toHaveBeenCalled()
    } finally {
      if (previousFonts) Object.defineProperty(document, 'fonts', previousFonts)
      else delete (document as Document & { fonts?: FontFaceSet }).fonts
    }
  })

  it('starts from an explained page recommendation and creates an editable Godot-native draft', async () => {
    const calls: string[] = []
    const call = vi.fn(async (endpoint: string): Promise<RpcResult<unknown>> => {
      calls.push(endpoint)
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: '我的刀盾', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: 'Arena and HUD', confidence: 'high', reason: 'Main reaches Arena and HUD.', referenceChain: ['Main', 'Arena', 'HUD'], targetScene: 'Scenes/UI/HUD.tscn', heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: 'asset-skill', imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create' || endpoint === 'design.save') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    expect(await screen.findByRole('heading', { name: 'Build with your game’s assets and layouts.' })).toBeTruthy()
    expect(await screen.findByText('Main')).toBeTruthy()
    expect(screen.queryByRole('button', { name: 'Edit scene' })).toBeNull()
    expect(screen.queryByText(/advanced scene editor/i)).toBeNull()
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: 'Open editable draft' }))
    expect(await screen.findByText('Background locked · 1152×648')).toBeTruthy()
    await user.click(screen.getByRole('button', { name: 'Text' }))
    expect(screen.getByDisplayValue('新的标题')).toBeTruthy()
    expect(screen.getByText('Label')).toBeTruthy()
    expect(calls).toContain('design.create')
    await waitFor(() => expect(calls).toContain('design.save'))
  })

  it('keeps the Canvas primary and exposes the side panels as drawers', async () => {
    class NarrowResizeObserver {
      constructor(private readonly callback: ResizeObserverCallback) {}
      observe(target: Element): void { this.callback([{ contentRect: { width: 547 } as DOMRectReadOnly, target } as ResizeObserverEntry], this as unknown as ResizeObserver) }
      disconnect(): void {}
      unobserve(): void {}
    }
    vi.stubGlobal('ResizeObserver', NarrowResizeObserver)
    const call = vi.fn(async (endpoint: string): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.' }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: 'asset-skill', imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save' || endpoint === 'design.lint') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    const studio = screen.getByTestId('asset-studio')
    const assetsButton = screen.getByRole('button', { name: 'Assets' })
    const inspectorButton = screen.getByRole('button', { name: 'Inspect' })
    const assetsDrawer = screen.getByLabelText('Project assets')
    const inspectorDrawer = screen.getByLabelText('Design inspector')
    expect(studio.getAttribute('data-layout')).toBe('narrow')
    expect(studio.className).toContain('gac-compact')
    expect(studio.className).toContain('gac-narrow')

    fireEvent.click(assetsButton)
    expect(assetsButton.getAttribute('aria-expanded')).toBe('true')
    expect(assetsDrawer.className).toContain('is-open')
    fireEvent.click(assetsButton)
    expect(assetsButton.getAttribute('aria-expanded')).toBe('false')
    expect(assetsDrawer.className).not.toContain('is-open')

    fireEvent.click(inspectorButton)
    expect(inspectorButton.getAttribute('aria-expanded')).toBe('true')
    expect(inspectorDrawer.className).toContain('is-open')
    fireEvent.keyDown(screen.getByTestId('asset-studio'), { key: 'Escape' })
    expect(inspectorButton.getAttribute('aria-expanded')).toBe('false')
    expect(inspectorDrawer.className).not.toContain('is-open')

    fireEvent.click(inspectorButton)
    expect(inspectorDrawer.className).toContain('is-open')
    fireEvent.click(screen.getByText('More'))
    expect(screen.getByRole('button', { name: 'Focus canvas' })).toBeTruthy()
    expect(screen.getByRole('button', { name: 'Export change package' })).toBeTruthy()
    expect(screen.getAllByRole('button', { name: 'Fit content' }).length).toBeGreaterThan(0)
  })

  it('moves a logical HUD group and all visible children from the inspector', async () => {
    const grouped: GodotScreenDesignV1 = {
      ...design,
      elements: [
        ...design.elements,
        { id: 'group-vitals', name: 'Vitals', kind: 'group', godotType: 'Control', parentId: null, childIds: ['vitals-label'], x: 24, y: 500, width: 220, height: 64, rotation: 0, opacity: 1, zIndex: 20, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('bottom-left'), confidence: 'exact', provenance: 'Fixture group.' },
        { id: 'vitals-label', name: 'HP value', kind: 'text', godotType: 'Label', parentId: 'group-vitals', childIds: [], x: 24, y: 500, width: 220, height: 64, rotation: 0, opacity: 1, zIndex: 21, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('bottom-left'), text: '100 / 100', confidence: 'exact', provenance: 'Fixture child.' },
      ],
    }
    const saved: GodotScreenDesignV1[] = []
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: grouped.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: 'asset-skill', imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create') return { ok: true, value: { design: grouped, lint: { designId: grouped.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save') { saved.push(payload.design as GodotScreenDesignV1); return { ok: true, value: { design: payload.design } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: grouped.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await user.click(screen.getByRole('tab', { name: 'Layers' }))
    const layer = await screen.findByText('Vitals')
    await user.click(layer.closest('button')!)
    expect(screen.getByText('Vitals group · drag to move all')).toBeTruthy()
    fireEvent.change(screen.getByLabelText('X'), { target: { value: '88' } })
    await waitFor(() => expect(saved.some((candidate) => candidate.elements.find((element) => element.id === 'vitals-label')?.x === 88)).toBe(true))
    const latest = saved.at(-1)!
    expect(latest.elements.find((element) => element.id === 'group-vitals')?.x).toBe(88)
    expect(latest.elements.find((element) => element.id === 'vitals-label')?.x).toBe(88)
  })

  it.each([true, false])('creates a Button with production artwork when available (%s) and a native Button otherwise', async (hasFamily) => {
    const saved: GodotScreenDesignV1[] = []
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: payload.query === 'button' ? (hasFamily ? buttonCatalog : { ...catalog, assets: [] }) : catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save') { saved.push(payload.design as GodotScreenDesignV1); return { ok: true, value: { design: payload.design } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await waitFor(() => expect(call.mock.calls.some(([endpoint, payload]) => endpoint === 'asset.list' && (payload as Record<string, unknown>)?.query === 'button')).toBe(true))
    const familyQueriesBeforeClick = call.mock.calls.filter(([endpoint, payload]) => endpoint === 'asset.list' && (payload as Record<string, unknown>)?.query === 'button').length
    await user.click(screen.getByRole('button', { name: 'Button' }))
    expect(call.mock.calls.filter(([endpoint, payload]) => endpoint === 'asset.list' && (payload as Record<string, unknown>)?.query === 'button')).toHaveLength(familyQueriesBeforeClick)
    expect(await screen.findByDisplayValue('确认')).toBeTruthy()
    await waitFor(() => expect(saved.some((candidate) => {
      const button = candidate.elements.find((element) => element.kind === 'button')
      if (!hasFamily) return button?.godotType === 'Button' && !button.assetId && !button.stateAssets
      return button?.assetPath === 'assets/ui/modal/button_long_normal.png'
        && button.stateAssets?.normal === 'production-button-normal'
        && button.stateAssets?.hover === 'production-button-hover'
        && button.stateAssets?.pressed === 'production-button-pressed'
        && button.stateAssets?.disabled === 'production-button-disabled'
    })).toBe(true))
  })

  it('replaces a selected skill image without breaking its semantic group or geometry', async () => {
    const grouped: GodotScreenDesignV1 = {
      ...design,
      elements: [
        ...design.elements,
        { id: 'group-skill-5', name: 'Skill 5', kind: 'group', godotType: 'Control', parentId: null, childIds: ['skill-icon-5'], x: 900, y: 500, width: 80, height: 80, rotation: 0, opacity: 1, zIndex: 20, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('bottom-right'), confidence: 'exact', provenance: 'Fixture group.' },
        { id: 'skill-icon-5', name: 'skill_shield_bash', kind: 'image', godotType: 'TextureRect', parentId: 'group-skill-5', childIds: [], assetId: 'shield-bash', assetPath: 'assets/ui/skill_icons/skill_shield_bash.png', x: 905, y: 505, width: 69, height: 69, rotation: 0, opacity: 1, zIndex: 21, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('bottom-right'), stretchMode: 'keep-aspect', confidence: 'exact', provenance: 'Fixture icon.' },
      ],
    }
    const replacementCatalog: AssetCatalogV1 = {
      ...catalog,
      assets: [{ ...catalog.assets[0], id: 'iron-wall', path: 'assets/ui/skill_icons/skill_iron_wall.png', canonicalPath: 'assets/ui/skill_icons/skill_iron_wall.png', label: 'skill_iron_wall.png', width: 128, height: 128 }],
    }
    const saved: GodotScreenDesignV1[] = []
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: grouped.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: replacementCatalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create') return { ok: true, value: { design: grouped, lint: { designId: grouped.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save') { saved.push(payload.design as GodotScreenDesignV1); return { ok: true, value: { design: payload.design } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: grouped.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await user.click(screen.getByRole('tab', { name: 'Layers' }))
    await user.click(screen.getByRole('button', { name: '◇ skill_shield_bash TextureRect' }))
    await user.click(screen.getByRole('tab', { name: 'Library' }))
    expect(screen.getByText('Replace skill_shield_bash')).toBeTruthy()
    await user.dblClick(screen.getByRole('button', { name: /skill_iron_wall 128×128/ }))
    expect(await screen.findByText(/hierarchy and geometry preserved/)).toBeTruthy()
    await waitFor(() => expect(saved.some((candidate) => {
      const group = candidate.elements.find((element) => element.id === 'group-skill-5')
      const icon = candidate.elements.find((element) => element.id === 'skill-icon-5')
      return group?.childIds.join() === 'skill-icon-5'
        && icon?.parentId === 'group-skill-5'
        && icon.assetPath === 'assets/ui/skill_icons/skill_iron_wall.png'
        && icon.x === 905 && icon.y === 505 && icon.width === 69 && icon.height === 69
    })).toBe(true))
  })

  it('serializes autosaves and reopens the newest visible edit', async () => {
    let persisted: GodotScreenDesignV1 | undefined
    let firstOpen = true
    let releaseFirstSave: (() => void) | undefined
    let saveCalls = 0
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.open') { const value = firstOpen ? undefined : persisted; firstOpen = false; return { ok: true, value: { design: value } } }
      if (endpoint === 'design.create') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save') {
        saveCalls += 1
        if (saveCalls === 1) await new Promise<void>((resolve) => { releaseFirstSave = resolve })
        persisted = payload.design as GodotScreenDesignV1
        return { ok: true, value: { design: persisted } }
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await user.click(screen.getByRole('button', { name: 'Text' }))
    fireEvent.change(screen.getByLabelText('Size'), { target: { value: '-10' } })
    fireEvent.change(screen.getByLabelText('X'), { target: { value: '900' } })
    await waitFor(() => expect(saveCalls).toBe(1))
    fireEvent.change(screen.getByLabelText('X'), { target: { value: '901' } })
    await new Promise((resolve) => setTimeout(resolve, 340))
    expect(saveCalls).toBe(1)
    releaseFirstSave?.()
    await waitFor(() => expect(saveCalls).toBe(2))
    await waitFor(() => expect(persisted?.elements.find((element) => element.name === 'New heading')?.x).toBe(901))
    expect(persisted?.elements.find((element) => element.name === 'New heading')?.fontSize).toBe(1)
    await user.click(screen.getByRole('button', { name: 'Change page' }))
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await user.click(screen.getByRole('tab', { name: 'Layers' }))
    await user.click(await screen.findByRole('button', { name: 'T New heading Label' }))
    expect((screen.getByLabelText('X') as HTMLInputElement).value).toBe('901')
  })

  it('flushes the latest debounced edit when the editor unmounts', async () => {
    const saved: GodotScreenDesignV1[] = []
    const lint = { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true }
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.open') return { ok: true, value: { design: undefined } }
      if (endpoint === 'design.create') return { ok: true, value: { design, lint } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint } }
      if (endpoint === 'design.save') { saved.push(payload.design as GodotScreenDesignV1); return { ok: true, value: { design: payload.design } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    const view = render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await waitFor(() => expect(saved.length).toBeGreaterThan(0))
    await user.click(screen.getByRole('button', { name: 'Text' }))
    view.unmount()
    await waitFor(() => expect(saved.at(-1)?.elements.some((element) => element.name === 'New heading')).toBe(true))
  })

  it('ignores an older lint response after a newer design has been checked', async () => {
    let lintCalls = 0
    let releaseOldLint: (() => void) | undefined
    const pass = { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true }
    const stale = { designId: design.id, checkedAt: '', issues: [{ id: 'old-overlap', code: 'OVERLAP', severity: 'warning', message: 'Stale overlap.', elementIds: [] }], errorCount: 0, warningCount: 6, canExport: true }
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create' || endpoint === 'design.save') return { ok: true, value: { design: payload.design ?? design, lint: pass } }
      if (endpoint === 'design.lint') {
        lintCalls += 1
        if (lintCalls === 1) { await new Promise<void>((resolve) => { releaseOldLint = resolve }); return { ok: true, value: { design: payload.design, lint: stale } } }
        return { ok: true, value: { design: payload.design, lint: pass } }
      }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await waitFor(() => expect(lintCalls).toBe(1))
    await user.click(screen.getByRole('button', { name: 'Text' }))
    await waitFor(() => expect(lintCalls).toBe(2))
    releaseOldLint?.()
    await new Promise((resolve) => setTimeout(resolve, 50))
    fireEvent.keyDown(screen.getByTestId('asset-studio'), { key: 'Escape' })
    expect(screen.getByText('0 errors · 0 warnings')).toBeTruthy()
    expect(screen.queryByText('Stale overlap.')).toBeNull()
  })

  it('prevents duplicate Button creation while the project state family is loading', async () => {
    let releaseButtons: (() => void) | undefined
    const saved: GodotScreenDesignV1[] = []
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') {
        if (payload.query === 'button') await new Promise<void>((resolve) => { releaseButtons = resolve })
        return { ok: true, value: payload.query === 'button' ? buttonCatalog : catalog }
      }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save') { saved.push(payload.design as GodotScreenDesignV1); return { ok: true, value: { design: payload.design } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    const button = screen.getByRole('button', { name: 'Button' })
    fireEvent.click(button); fireEvent.click(button)
    expect((await screen.findByRole('button', { name: 'Adding…' }) as HTMLButtonElement).disabled).toBe(true)
    releaseButtons?.()
    await waitFor(() => expect(screen.getByRole('heading', { name: 'Action button' })).toBeTruthy())
    await waitFor(() => expect(saved.at(-1)?.elements.filter((element) => element.kind === 'button')).toHaveLength(1))
  })

  it('keeps the visible draft open when its latest autosave fails', async () => {
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save') throw new Error('disk unavailable')
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    expect(await screen.findByText(/Autosave failed: disk unavailable/)).toBeTruthy()
    await user.click(screen.getByRole('button', { name: 'Change page' }))
    expect(screen.getByText('Background locked · 1152×648')).toBeTruthy()
    expect(screen.queryByRole('heading', { name: 'Build with your game’s assets and layouts.' })).toBeNull()
  })

  it('cancels a cold thumbnail immediately so autosave and Change page stay responsive', async () => {
    let thumbnailStarted = 0
    let thumbnailCancelled = 0
    let persisted: GodotScreenDesignV1 | undefined
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}, signal?: AbortSignal): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') return { ok: true, value: catalog }
      if (endpoint === 'asset.thumbnail') {
        thumbnailStarted += 1
        return await new Promise<RpcResult<unknown>>((_, reject) => {
          const abort = () => { thumbnailCancelled += 1; reject(new Error('thumbnail cancelled')) }
          if (signal?.aborted) abort()
          else signal?.addEventListener('abort', abort, { once: true })
        })
      }
      if (endpoint === 'design.open') return { ok: true, value: { design: undefined } }
      if (endpoint === 'design.create') return { ok: true, value: { design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.save') { persisted = payload.design as GodotScreenDesignV1; return { ok: true, value: { design: persisted } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    await waitFor(() => expect(thumbnailStarted).toBeGreaterThan(0))
    await user.click(screen.getByRole('button', { name: 'Text' }))
    await user.click(screen.getByRole('button', { name: 'Change page' }))
    expect(await screen.findByRole('heading', { name: 'Build with your game’s assets and layouts.' })).toBeTruthy()
    expect(thumbnailCancelled).toBeGreaterThan(0)
    expect(persisted?.elements.some((element) => element.name === 'New heading')).toBe(true)
  })

  it('ignores an older asset search response after a newer query resolves', async () => {
    let releaseOldSearch: (() => void) | undefined
    const iron = { ...catalog.assets[0], id: 'iron-wall', path: 'assets/ui/skill_icons/skill_iron_wall.png', canonicalPath: 'assets/ui/skill_icons/skill_iron_wall.png', label: 'skill_iron_wall.png' }
    const old = { ...catalog, assets: [{ ...catalog.assets[0], id: 'old-wave', label: 'old_wave.png' }], query: 'old' }
    const current = { ...catalog, assets: [iron], query: 'iron' }
    const call = vi.fn(async (endpoint: string, payload: Record<string, unknown> = {}): Promise<RpcResult<unknown>> => {
      if (endpoint === 'status') return { ok: true, value: { pluginVersion: '0.4.0', available: true } }
      if (endpoint === 'project.discover') return { ok: true, value: { projects: [{ id: 'project', name: 'Fixture', relativePath: '.', viewport: design.viewport }] } }
      if (endpoint === 'design.suggest') return { ok: true, value: { suggestions: [{ id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', description: '', confidence: 'high', reason: '', referenceChain: [], heroAssetIds: [] }] } }
      if (endpoint === 'asset.list') {
        if (payload.query === 'old') { await new Promise<void>((resolve) => { releaseOldSearch = resolve }); return { ok: true, value: old } }
        return { ok: true, value: payload.query === 'iron' ? current : catalog }
      }
      if (endpoint === 'asset.thumbnail') return { ok: true, value: { assetId: payload.assetId, imageDataUrl: 'data:image/png;base64,AA==' } }
      if (endpoint === 'design.create' || endpoint === 'design.save') return { ok: true, value: { design: payload.design ?? design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      if (endpoint === 'design.lint') return { ok: true, value: { design: payload.design, lint: { designId: design.id, checkedAt: '', issues: [], errorCount: 0, warningCount: 0, canExport: true } } }
      throw new Error(`Unexpected endpoint: ${endpoint}`)
    })
    render(<UiStudioView sessionId="session" call={call} queueAgentMessage={() => undefined} useInput={(selector) => selector({ draft: '', imageIds: [] })} />)
    const user = userEvent.setup()
    await user.click(await screen.findByRole('button', { name: 'Open editable draft' }))
    const search = screen.getByLabelText('Search visual assets')
    await user.clear(search); await user.type(search, 'old')
    await waitFor(() => expect(releaseOldSearch).toBeTypeOf('function'))
    await user.clear(search); await user.type(search, 'iron')
    expect(await screen.findByText('skill_iron_wall')).toBeTruthy()
    releaseOldSearch?.()
    await new Promise((resolve) => setTimeout(resolve, 80))
    expect(screen.getByText('skill_iron_wall')).toBeTruthy()
    expect(screen.queryByText('old_wave')).toBeNull()
  })
})
