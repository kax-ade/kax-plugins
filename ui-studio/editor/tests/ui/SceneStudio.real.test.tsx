// @vitest-environment jsdom
import React from 'react'
import { access, mkdtemp, mkdir, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { render, screen, waitFor } from '@testing-library/react'
import { userEvent } from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { PNG } from 'pngjs'

import { SceneStudio } from '../../src/client/SceneStudio.js'
import { discoverGodot } from '../../src/host/godot-binary.js'
import { createLayout, layoutHead, openLayout, saveLayout } from '../../src/host/layout-store.js'
import { discoverProjects } from '../../src/host/projects.js'
import { RenderService } from '../../src/host/render-service.js'
import { createPatch } from '../../src/shared/operations.js'
import type { GodotJsonValue, GodotLayoutPatchV1, RenderedScene } from '../../src/shared/types.js'

const binary = await discoverGodot().catch(() => undefined)
const fontSize = 'theme_override_font_sizes/font_size'
const fontColor = 'theme_override_colors/font_color'
const viewport = { width: 640, height: 240 }
const scenePath = 'inspector.tscn'
const projectSource = `config_version=5
[application]
config/name="Inspector regression fixture"
config/features=PackedStringArray("4.3")
[display]
window/size/viewport_width=640
window/size/viewport_height=240
[rendering]
renderer/rendering_method="gl_compatibility"
`
// Neither node has local font overrides: the snapshot must expose the inherited theme.
const sceneSource = `[gd_scene load_steps=2 format=3]
[sub_resource type="Theme" id="Theme_fixture"]
Label/font_sizes/font_size = 22
Label/colors/font_color = Color(0.8, 0.85, 0.9, 1)
Button/font_sizes/font_size = 20
Button/colors/font_color = Color(0.9, 0.8, 0.7, 1)
CheckButton/font_sizes/font_size = 18
[node name="HUD" type="Control"]
offset_right = 640.0
offset_bottom = 240.0
theme = SubResource("Theme_fixture")
[node name="Title" type="Label" parent="."]
offset_left = 24.0
offset_top = 16.0
offset_right = 616.0
offset_bottom = 100.0
text = "Forest quest"
[node name="Action" type="Button" parent="."]
offset_left = 24.0
offset_top = 128.0
offset_right = 440.0
offset_bottom = 208.0
text = "Enter shrine"
[node name="Remember" type="CheckButton" parent="."]
offset_left = 460.0
offset_top = 128.0
offset_right = 616.0
offset_bottom = 208.0
text = "标记"
`

function pixels(scene: RenderedScene): Buffer {
  return PNG.sync.read(Buffer.from(scene.imageDataUrl.split(',')[1], 'base64')).data
}

function property(scene: RenderedScene, nodePath: string, key: string): GodotJsonValue | undefined {
  return scene.snapshot.nodes.find(node => node.path === nodePath)?.properties[key]
}

describe.skipIf(!binary)('Scene Studio with real Godot and project layout storage', () => {
  it('edits Label/Button text and fonts through the inspector, renders undo/redo, and reopens saved edits', async () => {
    const fixture = await mkdtemp(path.join(os.tmpdir(), 'ui-inspector-real-'))
    const evidence = process.env.UI_STUDIO_INSPECTOR_EVIDENCE
    // jsdom rewrites import.meta.url to HTTP; the host accepts the actual worker path explicitly.
    const service = new RenderService(binary!, 30_000, path.resolve('godot/worker.gd'))
    let mounted: ReturnType<typeof render> | undefined
    const previews: RenderedScene[] = []
    let saves = 0
    try {
      await writeFile(path.join(fixture, 'project.godot'), projectSource)
      await writeFile(path.join(fixture, scenePath), sceneSource)
      if (evidence) {
        await mkdir(evidence, { recursive: true })
        await writeFile(path.join(evidence, 'project.godot'), projectSource)
        await writeFile(path.join(evidence, scenePath), sceneSource)
      }
      const project = (await discoverProjects(fixture))[0]
      const baseline = await service.render(project, scenePath, viewport, undefined)
      const patch = createPatch({ projectId: project.id, scenePath, viewport, fingerprint: baseline.snapshot.fingerprint })
      expect(property(baseline, '/HUD', fontSize)).toBeUndefined()
      expect(property(baseline, '/HUD', fontColor)).toBeUndefined()
      // Supplemental allowlist probe; all successful edits below must originate in the UI.
      const rejected = await service.render(project, scenePath, viewport, { ...patch, operations: [
        { id: 'unsupported-control-font', kind: 'set_properties', nodePath: '/HUD', nodeType: 'Control', before: {}, after: { [fontSize]: 64 } },
        { id: 'unsupported-theme-style', kind: 'set_properties', nodePath: '/HUD/Title', nodeType: 'Label', before: {}, after: { 'theme_override_styles/panel': null } },
      ] })
      expect(rejected.snapshot.diagnostics.filter(item => item.code === 'PROPERTY_REJECTED')).toEqual(expect.arrayContaining([
        expect.objectContaining({ nodePath: '/HUD', message: expect.stringContaining(fontSize) }),
        expect.objectContaining({ nodePath: '/HUD/Title', message: expect.stringContaining('theme_override_styles/panel') }),
      ]))
      expect(pixels(rejected).equals(pixels(baseline))).toBe(true)
      const layout = await createLayout(project, { id: 'scene-inspector-regression', name: 'Inspector fixture', payload: { kind: 'scene-patch', scenePath, patch } })
      let latest = baseline
      const recordEvidence = async (name: string, scene: RenderedScene) => {
        if (!evidence) return
        await writeFile(path.join(evidence, `${name}.png`), Buffer.from(scene.imageDataUrl.split(',')[1], 'base64'))
        await writeFile(path.join(evidence, `${name}.json`), `${JSON.stringify(scene.snapshot, null, 2)}\n`)
      }
      await recordEvidence('baseline', baseline)
      // Only the transport is in-process. Every save/open and preview uses the real host service.
      async function call<T>(endpoint: string, payload: Record<string, unknown> = {}, signal?: AbortSignal): Promise<T> {
        let result: unknown
        if (endpoint === 'layout.save') {
          saves += 1
          result = { layout: await saveLayout(project, {
            id: payload.layoutId, name: payload.name, payload: payload.payload,
            expectedRevision: payload.expectedRevision, expectedEtag: payload.expectedEtag,
          }) }
        }
        else if (endpoint === 'layout.open') result = { layout: await openLayout(project, payload.layoutId) }
        else if (endpoint === 'layout.head') result = { version: await layoutHead(project, payload.layoutId) }
        else if (endpoint === 'scene.preview') {
          latest = await service.render(project, scenePath, viewport, payload.patch as GodotLayoutPatchV1, signal)
          previews.push(latest)
          result = latest
        } else throw new Error(`Unexpected endpoint ${endpoint}`)
        return result as T
      }
      const user = userEvent.setup()
      mounted = render(<SceneStudio projectId={project.id} layout={layout} rendered={baseline} call={call} queueAgentMessage={() => undefined} onBack={() => undefined} />)
      await user.click(screen.getByRole('button', { name: 'Select HUD' }))
      expect(screen.queryByRole('spinbutton', { name: 'Font size' })).toBeNull()
      expect(screen.queryByRole('textbox', { name: 'Font color' })).toBeNull()
      await user.click(screen.getByRole('button', { name: 'Select Remember' }))
      expect(property(baseline, '/HUD/Remember', fontSize)).toBe(18)
      expect(property(baseline, '/HUD/Remember', fontColor)).toMatchObject({ type: 'Color' })
      expect((screen.getByRole('spinbutton', { name: 'Font size' }) as HTMLInputElement).value).toBe('18')
      expect((screen.getByRole('textbox', { name: 'Font color' }) as HTMLInputElement).disabled).toBe(false)
      const targets = [
        { name: 'Title', type: 'Label', text: '月影之森\n寻找三枚古代印记', size: 32, color: '#66CCFF', rgba: { type: 'Color', r: 0.4, g: 0.8, b: 1, a: 1 }, originalSize: 22 },
        { name: 'Action', type: 'Button', text: '进入神庙 · 继续冒险', size: 28, color: '#FFCC6699', rgba: { type: 'Color', r: 1, g: 0.8, b: 0.4, a: 0.6 }, originalSize: 20 },
      ]
      let operations = 0
      for (const target of targets) {
        operations += 1 // Consecutive properties on the same node coalesce into one operation.
        const nodePath = `/HUD/${target.name}`
        await user.click(screen.getByRole('button', { name: `Select ${target.name}` }))
        // This is the old-source red assertion: these controls did not exist.
        expect(screen.getByRole('textbox', { name: 'Text' })).toBeTruthy()
        expect((screen.getByRole('spinbutton', { name: 'Font size' }) as HTMLInputElement).value).toBe(String(target.originalSize))
        expect(property(baseline, nodePath, fontSize)).toBe(target.originalSize)
        for (const edit of [
          { name: 'Text', role: 'textbox', key: 'text', input: target.text, value: target.text },
          { name: 'Font size', role: 'spinbutton', key: fontSize, input: String(target.size), value: target.size },
          { name: 'Font color', role: 'textbox', key: fontColor, input: target.color, value: target.rgba },
        ] as const) {
          const previous = latest
          const previousValue = property(previous, nodePath, edit.key)
          const input = screen.getByRole(edit.role, { name: edit.name })
          await user.clear(input)
          await user.type(input, edit.input)
          await user.tab()
          const waitForPreview = async (expected: GodotJsonValue | undefined) => {
            await waitFor(() => {
              if (expected && typeof expected === 'object' && 'type' in expected && expected.type === 'Color') {
                const actual = property(latest, nodePath, edit.key) as { r: number; g: number; b: number; a: number }
                for (const channel of ['r', 'g', 'b', 'a'] as const) expect(actual[channel]).toBeCloseTo(Number(expected[channel]), 5)
              } else expect(property(latest, nodePath, edit.key)).toEqual(expected)
              expect(screen.getByRole('img', { name: 'Godot scene preview' }).getAttribute('src')).toBe(latest.imageDataUrl)
              expect(screen.queryByRole('alert')).toBeNull()
            }, { timeout: 30_000 })
          }
          await waitForPreview(edit.value)
          const changed = latest
          expect(pixels(changed).equals(pixels(previous))).toBe(false)
          const saved = (await openLayout(project, layout.document.id))!
          if (saved.document.payload.kind !== 'scene-patch') throw new Error('Saved layout changed kind')
          expect(saved.document.payload.patch.operations).toHaveLength(operations)
          expect(saved.document.payload.patch.operations.at(-1)).toMatchObject({
            kind: 'set_properties', nodePath, nodeType: target.type,
            before: { [edit.key]: previousValue }, after: { [edit.key]: edit.value },
          })
          await recordEvidence(`${target.name}-${edit.name.replaceAll(' ', '-')}`, changed)

          await user.click(screen.getByRole('button', { name: 'Undo' }))
          await waitForPreview(previousValue)
          expect(pixels(latest).equals(pixels(previous))).toBe(true)
          await user.click(screen.getByRole('button', { name: 'Redo' }))
          await waitForPreview(edit.value)
          expect(pixels(latest).equals(pixels(changed))).toBe(true)
        }
      }

      const persisted = (await openLayout(project, layout.document.id))!
      expect(persisted.version.revision).toBe(19) // Six edits, each undone and redone.
      if (persisted.document.payload.kind !== 'scene-patch') throw new Error('Saved layout changed kind')
      expect(persisted.document.payload.patch.operations).toHaveLength(2)
      mounted.unmount()
      const reopened = await service.render(project, scenePath, viewport, persisted.document.payload.patch)
      expect(pixels(reopened).equals(pixels(latest))).toBe(true)
      mounted = render(<SceneStudio projectId={project.id} layout={persisted} rendered={reopened} call={call} queueAgentMessage={() => undefined} onBack={() => undefined} />)
      for (const target of targets) {
        await user.click(screen.getByRole('button', { name: `Select ${target.name}` }))
        expect((screen.getByRole('textbox', { name: 'Text' }) as HTMLTextAreaElement).value).toBe(target.text)
        expect((screen.getByRole('spinbutton', { name: 'Font size' }) as HTMLInputElement).value).toBe(String(target.size))
        expect((screen.getByRole('textbox', { name: 'Font color' }) as HTMLInputElement).value.toUpperCase()).toBe(target.color)
      }
      for (const invalid of [
        { name: 'Font size', role: 'spinbutton', input: '0', restore: '28' },
        { name: 'Font color', role: 'textbox', input: 'not-a-color', restore: '#FFCC6699' },
      ] as const) {
        const input = screen.getByRole(invalid.role, { name: invalid.name })
        await user.clear(input); await user.type(input, invalid.input); await user.tab()
        expect(screen.getByRole('alert').textContent).toContain(invalid.name)
        expect(saves).toBe(18)
        expect(previews).toHaveLength(18)
        expect((await openLayout(project, layout.document.id))?.version).toEqual(persisted.version)
        await user.clear(input); await user.type(input, invalid.restore); await user.tab()
        expect(screen.queryByRole('alert')).toBeNull()
        expect(saves).toBe(18)
        expect(previews).toHaveLength(18)
      }
      expect(await readFile(path.join(fixture, scenePath), 'utf8')).toBe(sceneSource)
      expect(await readFile(path.join(fixture, 'project.godot'), 'utf8')).toBe(projectSource)
      await recordEvidence('reopened', reopened)
      if (evidence) await writeFile(path.join(evidence, 'saved-layout.json'), `${JSON.stringify(persisted, null, 2)}\n`)
      expect(previews).toHaveLength(18)
    } finally {
      mounted?.unmount()
      await service.dispose()
      await rm(fixture, { recursive: true, force: true })
      await expect(access(fixture)).rejects.toMatchObject({ code: 'ENOENT' })
      if (evidence) await writeFile(path.join(evidence, 'cleanup.json'), `${JSON.stringify({ fixture, renderServiceDisposed: true, fixtureRemoved: true }, null, 2)}\n`)
    }
  }, 120_000)
})
