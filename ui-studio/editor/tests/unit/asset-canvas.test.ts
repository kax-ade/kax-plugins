import { mkdtemp, mkdir, readFile, rm, symlink, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

import { afterEach, describe, expect, it, vi } from 'vitest'
import { PNG as PngImage } from 'pngjs'

import { allVisualAssets, listVisualAssets, runBounded, visualAssetDataUrl } from '../../src/host/asset-catalog.js'
import { createScreenDesign, exportScreenDesign, lintSavedDesign, saveScreenDesign, suggestDesignPages, verifyScreenDesign } from '../../src/host/screen-designs.js'
import { defaultAnchors, expandDesignSelection, lintScreenDesign, reconcileDesignGroups } from '../../src/shared/screen-design.js'
import { pushDesignHistory, redoDesignHistory, undoDesignHistory, type DesignHistoryV1 } from '../../src/shared/design-history.js'
import { verifySerializedScreenDesign } from '../../src/host/screen-verifier.js'
import type { DiscoveredProject } from '../../src/host/projects.js'

const PNG = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M/wHwAF/gL+AvWgkwAAAABJRU5ErkJggg==', 'base64')
const roots: string[] = []
const originalDshHome = process.env.DSH_HOME

afterEach(async () => {
  vi.useRealTimers()
  if (originalDshHome === undefined) delete process.env.DSH_HOME
  else process.env.DSH_HOME = originalDshHome
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })))
})

async function fixture(): Promise<DiscoveredProject> {
  const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-asset-canvas-'))
  roots.push(root)
  process.env.DSH_HOME = path.join(root, '.dsh-home')
  await mkdir(path.join(root, 'assets', 'ui', 'skill_icons'), { recursive: true })
  await mkdir(path.join(root, 'assets', 'ui', 'modal'), { recursive: true })
  await mkdir(path.join(root, 'assets', 'bg'), { recursive: true })
  await mkdir(path.join(root, 'Scenes', 'UI'), { recursive: true })
  await mkdir(path.join(root, 'Scripts'), { recursive: true })
  await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Fixture"\nrun/main_scene="res://Scenes/Main.tscn"\n[display]\nwindow/size/viewport_width=1920\nwindow/size/viewport_height=1080\n')
  await writeFile(path.join(root, 'Scenes', 'Main.tscn'), '[gd_scene format=3]\n[node name="Main" type="Node"]\n')
  await writeFile(path.join(root, 'Scenes', 'UI', 'HUD.tscn'), '[gd_scene format=3]\n[node name="HUD" type="Control"]\n[node name="Vitals" type="Control" parent="."]\n')
  await writeFile(path.join(root, 'Scenes', 'UI', 'ItemCard.tscn'), '[gd_scene format=3]\n[node name="ItemCard" type="Control"]\n[node name="Frame" type="TextureRect" parent="."]\n')
  await writeFile(path.join(root, 'Scripts', 'Arena.gd'), 'const HUD = preload("res://Scenes/UI/HUD.tscn")\nconst BG = preload("res://assets/bg/bg_arena.png")\n')
  await writeFile(path.join(root, 'Scripts', 'AssetLookup.gd'), 'func background(): return AssetDB.tex("bg_arena")\n')
  await writeFile(path.join(root, 'Scripts', 'Malformed.gd'), 'const ESCAPE = preload("res://../../private.png")\n')
  await writeFile(path.join(root, 'assets', 'MANIFEST.json'), JSON.stringify({ assets: { bg_arena: { path: 'res://assets/bg/bg_arena.png' } } }))
  const imagePaths = [
    'assets/bg/bg_arena.png', 'assets/ui/hud_wood_vitals.png', 'assets/ui/hud_skill_slot_wood.png', 'assets/ui/hud_run_info_plaque.png', 'assets/ui/hud_coin_plaque.png',
    ...Array.from({ length: 5 }, (_, index) => `assets/ui/skill_icons/skill_${index + 1}.png`),
    'assets/ui/modal/panel_frame.png', 'assets/ui/modal/title_plate.png', 'assets/ui/modal/button_long_normal.png', 'assets/ui/modal/button_long_hover.png', 'assets/ui/modal/button_long_pressed.png', 'assets/ui/modal/button_long_disabled.png',
    'assets/backgrounds/main_menu_bg.png', 'assets/ui/title_logo.png',
  ]
  await Promise.all(imagePaths.map(async (relative) => { const absolute = path.join(root, ...relative.split('/')); await mkdir(path.dirname(absolute), { recursive: true }); await writeFile(absolute, PNG) }))
  await mkdir(path.join(root, 'assets', 'fonts'), { recursive: true })
  await writeFile(path.join(root, 'assets', 'fonts', 'project.ttf'), 'fixture-font')
  await writeFile(path.join(root, 'assets', 'ui', 'modal', 'button_long_normal.png.import'), 'importer="texture"\n')
  return { id: `project-${path.basename(root)}`, root, name: 'Fixture', relativePath: '.', godotVersion: '4.6', viewport: { width: 1920, height: 1080 }, mainScene: 'Scenes/Main.tscn' }
}

describe('Godot Asset Canvas host model', () => {
  it('allows native Buttons without artwork while rejecting incomplete image skins', async () => {
    const project = await fixture()
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const button = { ...design.elements[0], id: 'native-button', name: 'Continue', kind: 'button' as const, godotType: 'Button' as const, assetId: undefined, assetPath: undefined, childIds: [], text: 'Continue', contextOnly: false, locked: false }
    expect(lintScreenDesign({ ...design, elements: [button] }, []).issues.filter(issue => issue.code === 'UNSUPPORTED_ELEMENT')).toEqual([])
    expect(lintScreenDesign({ ...design, elements: [{ ...button, stateAssets: { normal: 'art' } }] }, []).issues.some(issue => issue.message.includes('complete normal'))).toBe(true)
  })

  it('requires stretch mode only for actual TextureRects, not native panels', async () => {
    const project = await fixture()
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const panel = { ...design.elements[0], id: 'native-panel', name: 'Panel', kind: 'panel' as const, godotType: 'PanelContainer' as const, assetId: undefined, assetPath: undefined, stretchMode: undefined, childIds: [] }
    const native = lintScreenDesign({ ...design, elements: [panel] }, [])
    expect(native.issues.filter(issue => issue.code === 'INVALID_STRETCH')).toEqual([])
    const texture = lintScreenDesign({ ...design, elements: [{ ...panel, kind: 'image', godotType: 'TextureRect' }] }, [])
    expect(texture.issues.filter(issue => issue.code === 'INVALID_STRETCH')).toHaveLength(1)
  })

  it('bounds cold-scan work while processing every candidate', async () => {
    let active = 0; let peak = 0; const completed: number[] = []
    await runBounded(Array.from({ length: 24 }, (_, index) => index), 4, async (index) => {
      active += 1; peak = Math.max(peak, active)
      await new Promise((resolve) => setTimeout(resolve, 2))
      completed.push(index); active -= 1
    })
    expect(peak).toBe(4)
    expect(completed.sort((a, b) => a - b)).toEqual(Array.from({ length: 24 }, (_, index) => index))
  })

  it('indexes canonical visual assets once and groups component state families', async () => {
    const project = await fixture()
    const page = await listVisualAssets(project, { category: 'modal', limit: 80 })
    expect(page.assets.some((asset) => asset.path.endsWith('.import'))).toBe(false)
    const normal = page.assets.find((asset) => asset.path.endsWith('button_long_normal.png'))
    const hover = page.assets.find((asset) => asset.path.endsWith('button_long_hover.png'))
    expect(normal).toMatchObject({ kind: 'image', category: 'modal', state: 'normal', importer: 'texture' })
    expect(hover?.family).toBe(normal?.family)
    expect(new Set((await allVisualAssets(project)).map((asset) => asset.canonicalPath)).size).toBe((await allVisualAssets(project)).length)
    expect(await visualAssetDataUrl(project, normal!)).toMatch(/^data:image\/png;base64,/)
    const font = (await allVisualAssets(project)).find((asset) => asset.path === 'assets/fonts/project.ttf')!
    expect(await visualAssetDataUrl(project, font)).toMatch(/^data:font\/ttf;base64,/)
    expect((await allVisualAssets(project)).find((asset) => asset.path === 'assets/bg/bg_arena.png')?.references.some((reference) => reference.chain.includes('AssetDB.tex("bg_arena")'))).toBe(true)
  })

  it('coalesces concurrent cold catalog callers into one authoritative snapshot', async () => {
    const base = await fixture()
    const project = { ...base, id: `${base.id}-single-flight` }
    const pages = await Promise.all(Array.from({ length: 24 }, () => listVisualAssets(project, { category: 'all', limit: 80 })))
    expect(new Set(pages.map((page) => page.scannedAt))).toHaveLength(1)
    expect(pages.every((page) => page.total === pages[0].total && page.assets[0]?.sha256 === pages[0].assets[0]?.sha256)).toBe(true)
  })

  it('does not refresh an expired full catalog merely to autosave an existing design', async () => {
    const project = await fixture()
    const initialCatalog = await listVisualAssets(project, { category: 'all', limit: 80 })
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const future = new Date(Date.now() + 120_000)
    vi.useFakeTimers()
    vi.setSystemTime(future)
    await expect(saveScreenDesign(project, { ...design, notes: 'Save from an expired catalog snapshot.' })).resolves.toMatchObject({ notes: 'Save from an expired catalog snapshot.' })
    await expect(lintSavedDesign(project, design)).resolves.toMatchObject({ designId: design.id })
    vi.useRealTimers()
    const afterSave = await listVisualAssets(project, { category: 'all', limit: 80 })
    expect(afterSave.scannedAt).toBe(initialCatalog.scannedAt)
  })

  it('matches asset names across underscore, dash and whitespace separators', async () => {
    const project = await fixture()
    const underscored = await listVisualAssets(project, { category: 'skill-icons', query: 'skill_1' })
    const dashed = await listVisualAssets(project, { category: 'skill-icons', query: 'skill-1' })
    const spaced = await listVisualAssets(project, { category: 'skill-icons', query: 'skill 1' })
    expect(underscored.assets.map((asset) => asset.path)).toContain('assets/ui/skill_icons/skill_1.png')
    expect(dashed.assets.map((asset) => asset.path)).toEqual(underscored.assets.map((asset) => asset.path))
    expect(spaced.assets.map((asset) => asset.path)).toEqual(underscored.assets.map((asset) => asset.path))
  })

  it('serves bounded PNG previews while preserving exact full-resolution asset data', async () => {
    const project = await fixture()
    const source = new PngImage({ width: 800, height: 400 })
    for (let offset = 0; offset < source.data.length; offset += 4) {
      source.data[offset] = 42; source.data[offset + 1] = 170; source.data[offset + 2] = 118; source.data[offset + 3] = 255
    }
    const relative = 'assets/ui/large_preview.png'
    const encoded = PngImage.sync.write(source)
    await writeFile(path.join(project.root, ...relative.split('/')), encoded)
    const asset = (await allVisualAssets({ ...project, id: `${project.id}-large-preview` })).find((candidate) => candidate.path === relative)!
    const previewUrl = await visualAssetDataUrl(project, asset, 384)
    const fullUrl = await visualAssetDataUrl(project, asset)
    const preview = PngImage.sync.read(Buffer.from(previewUrl.split(',')[1], 'base64'))
    const full = PngImage.sync.read(Buffer.from(fullUrl.split(',')[1], 'base64'))
    expect(preview).toMatchObject({ width: 384, height: 192 })
    expect(full).toMatchObject({ width: 800, height: 400 })
    expect(Buffer.from(fullUrl.split(',')[1], 'base64')).toEqual(encoded)
  })

  it('uses a placeholder only for oversized previews and rejects an inexact full export', async () => {
    const project = await fixture()
    const relative = 'assets/ui/oversized.png'
    await writeFile(path.join(project.root, ...relative.split('/')), Buffer.concat([PNG, Buffer.alloc(18 * 1024 * 1024)]))
    const asset = (await allVisualAssets({ ...project, id: `${project.id}-oversized` })).find((candidate) => candidate.path === relative)!
    await expect(visualAssetDataUrl(project, asset, 384)).resolves.toMatch(/^data:image\/svg\+xml;base64,/)
    await expect(visualAssetDataUrl(project, asset)).rejects.toMatchObject({ code: 'ASSET_TOO_LARGE' })
  })

  it('keeps the Host event loop responsive while a large PNG thumbnail is decoded', async () => {
    const project = await fixture()
    const source = new PngImage({ width: 1800, height: 1200 })
    for (let offset = 0; offset < source.data.length; offset += 4) {
      const pixel = offset / 4
      source.data[offset] = pixel % 251
      source.data[offset + 1] = Math.floor(pixel / 251) % 241
      source.data[offset + 2] = Math.floor(pixel / 60491) % 239
      source.data[offset + 3] = 255
    }
    const relative = 'assets/ui/event_loop_preview.png'
    await writeFile(path.join(project.root, ...relative.split('/')), PngImage.sync.write(source))
    const asset = (await allVisualAssets({ ...project, id: `${project.id}-event-loop-preview` })).find((candidate) => candidate.path === relative)!
    const previewTask = visualAssetDataUrl(project, asset, 384).then((value) => ({ first: 'thumbnail' as const, value }))
    const first = await Promise.race([
      previewTask,
      new Promise<{ first: 'host'; value?: never }>((resolve) => setTimeout(() => resolve({ first: 'host' }), 0)),
    ])
    expect(first.first).toBe('host')
    const previewUrl = (await previewTask).value
    expect(PngImage.sync.read(Buffer.from(previewUrl.split(',')[1], 'base64'))).toMatchObject({ width: 384, height: 256 })
  })

  it('ignores an asset symlink that resolves outside the project', async () => {
    const project = await fixture()
    const outside = path.join(os.tmpdir(), `gdu-outside-${Date.now()}.png`)
    await writeFile(outside, PNG)
    await symlink(outside, path.join(project.root, 'assets', 'outside.png'))
    const assets = await allVisualAssets({ ...project, id: `${project.id}-symlink` })
    expect(assets.some((asset) => asset.path === 'assets/outside.png')).toBe(false)
    await rm(outside, { force: true })
  })

  it('ranks Gameplay HUD first and creates a useful deterministic five-skill draft', async () => {
    const project = await fixture()
    const suggestions = await suggestDesignPages(project)
    expect(suggestions.map((item) => item.kind)).toEqual(['gameplay-hud', 'chest-popup', 'main-menu'])
    expect(suggestions[0]).toMatchObject({ confidence: 'high', targetScene: 'Scenes/UI/HUD.tscn' })
    const design = await createScreenDesign(project, suggestions[0].id)
    expect(design.elements.find((element) => element.id === 'context-background')).toMatchObject({ locked: true, contextOnly: true, assetPath: 'assets/bg/bg_arena.png' })
    expect(design.elements.filter((element) => element.id.startsWith('group-skill-'))).toHaveLength(5)
    expect(design.elements.filter((element) => element.id.startsWith('skill-icon-'))).toHaveLength(5)
    const assets = await allVisualAssets(project)
    const assetsById = new Map(assets.map((asset) => [asset.id, asset]))
    expect(design.elements.filter((element) => element.id.startsWith('skill-slot-'))).toHaveLength(5)
    expect(design.elements.filter((element) => element.id.startsWith('skill-slot-')).every((element) => assetsById.get(element.assetId!)?.kind === 'image' && /skill_slot/i.test(element.assetPath ?? ''))).toBe(true)
    expect(lintScreenDesign(design, assets).errorCount).toBe(0)
    const referenced = [...new Set(design.elements.flatMap((element) => [element.assetId, element.fontAssetId, ...Object.values(element.stateAssets ?? {})]).filter((id): id is string => Boolean(id)))]
    const assetById = new Map(assets.map((asset) => [asset.id, asset]))
    const extId = new Map(referenced.map((id, index) => [id, `asset_${index + 1}`]))
    const lines = [`[gd_scene load_steps=${referenced.length + 1} format=3]`, '', ...referenced.map((id) => `[ext_resource type="Texture2D" path="res://${assetById.get(id)!.path}" id="${extId.get(id)}"]`), '', '[node name="DshScreenDesign" type="Control"]']
    const designById = new Map(design.elements.map((element) => [element.id, element]))
    for (const item of design.elements.filter((element) => !element.contextOnly)) {
      const parent = item.parentId ? designById.get(item.parentId)! : { x: 0, y: 0, width: design.viewport.width, height: design.viewport.height }
      const left = item.x - parent.x - item.anchors.left * parent.width
      const top = item.y - parent.y - item.anchors.top * parent.height
      const right = item.x - parent.x + item.width - item.anchors.right * parent.width
      const bottom = item.y - parent.y + item.height - item.anchors.bottom * parent.height
      lines.push('', `[node name="${item.id}" type="${item.godotType}" parent="${item.parentId ?? '.'}"]`)
      if (item.anchors.left) lines.push(`anchor_left = ${item.anchors.left}`)
      if (item.anchors.top) lines.push(`anchor_top = ${item.anchors.top}`)
      if (item.anchors.right) lines.push(`anchor_right = ${item.anchors.right}`)
      if (item.anchors.bottom) lines.push(`anchor_bottom = ${item.anchors.bottom}`)
      lines.push(`offset_left = ${left}`, `offset_top = ${top}`, `offset_right = ${right}`, `offset_bottom = ${bottom}`, `z_index = ${item.zIndex}`)
      if (item.assetId) lines.push(`texture = ExtResource("${extId.get(item.assetId)}")`)
      if (item.godotType === 'TextureRect' && item.stretchMode) lines.push(`stretch_mode = ${{ scale: 0, tile: 1, 'keep-aspect': 5, 'keep-aspect-covered': 6 }[item.stretchMode]}`)
      if (item.text !== undefined) lines.push(`text = ${JSON.stringify(item.text)}`)
      lines.push(`metadata/dsh_design_id = ${JSON.stringify(item.id)}`)
    }
    expect(verifySerializedScreenDesign(lines.join('\n'), design, assets)).toMatchObject({ structureCoverage: 1, assetCoverage: 1, layoutCoverage: 1, issues: [] })
    const chest = await createScreenDesign(project, suggestions[1].id)
    expect(chest).toMatchObject({ targetScene: undefined, createScenePath: 'Scenes/UI/ChestRewardDesign.tscn' })
    const main = await createScreenDesign(project, suggestions[2].id)
    expect(main.elements.filter((element) => element.kind === 'button').every((element) => ['normal', 'hover', 'pressed', 'disabled'].every((state) => element.stateAssets?.[state as keyof NonNullable<typeof element.stateAssets>]))).toBe(true)
    expect(lintScreenDesign(main, assets).errorCount).toBe(0)
  })

  it('falls back to an honest blank page when no supported page pattern is proven', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-generic-project-'))
    roots.push(root)
    await mkdir(path.join(root, 'Scenes'), { recursive: true })
    await mkdir(path.join(root, 'assets'), { recursive: true })
    await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Generic"\nrun/main_scene="res://Scenes/Main.tscn"\nconfig/features=PackedStringArray("4.4")\n')
    await writeFile(path.join(root, 'Scenes', 'Main.tscn'), '[gd_scene format=3]\n[node name="Main" type="Node"]\n')
    await writeFile(path.join(root, 'assets', 'logo.png'), PNG)
    const project: DiscoveredProject = { id: `project-${path.basename(root)}`, root, name: 'Generic', relativePath: '.', godotVersion: '4.4', mainScene: 'Scenes/Main.tscn' }
    const suggestions = await suggestDesignPages(project)
    expect(suggestions).toEqual([{ id: 'page-blank', kind: 'blank', title: 'Blank screen', confidence: 'low', description: expect.any(String), reason: expect.any(String), referenceChain: ['Scenes/Main.tscn'], heroAssetIds: [] }])
    await expect(createScreenDesign(project, 'page-blank')).resolves.toMatchObject({ pageKind: 'blank', elements: [], createScenePath: 'Scenes/UI/NewScreenDesign.tscn' })
  })

  it('exports a complete seven-file contract without changing project.godot', async () => {
    const project = await fixture()
    const before = await readFile(path.join(project.root, 'project.godot'))
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const image = new PngImage(project.viewport!)
    const dataUrl = `data:image/png;base64,${PngImage.sync.write(image).toString('base64')}`
    const result = await exportScreenDesign(project, { design, initialImageDataUrl: dataUrl, targetImageDataUrl: dataUrl })
    expect(Object.keys(result.files)).toEqual(['design', 'assets', 'tokens', 'lint', 'instructions', 'initial', 'target'])
    await Promise.all(Object.values(result.files).map((file) => expect(readFile(file)).resolves.toBeDefined()))
    expect(await readFile(path.join(project.root, 'project.godot'))).toEqual(before)
    expect(await readFile(result.files.instructions, 'utf8')).toContain('extract the visual hierarchy into a reusable scene')
    const targetBeforeInvalidExport = await readFile(result.files.target)
    const wrongSize = `data:image/png;base64,${PNG.toString('base64')}`
    await expect(exportScreenDesign(project, { design, initialImageDataUrl: dataUrl, targetImageDataUrl: wrongSize })).rejects.toMatchObject({ code: 'DESIGN_IMAGE_INVALID' })
    const truncated = `data:image/png;base64,${Buffer.from('89504e470d0a1a0a', 'hex').toString('base64')}`
    await expect(exportScreenDesign(project, { design, initialImageDataUrl: dataUrl, targetImageDataUrl: truncated })).rejects.toMatchObject({ code: 'DESIGN_IMAGE_INVALID' })
    expect(await readFile(result.files.target)).toEqual(targetBeforeInvalidExport)
  })

  it('never reports PASS without exact serialized structure and screenshot evidence', async () => {
    const project = await fixture()
    const base = await createScreenDesign(project, 'page-main-menu')
    const heading = { id: 'screen-heading', name: 'Screen heading', kind: 'text' as const, godotType: 'Label' as const, parentId: null, childIds: [], x: 100, y: 100, width: 400, height: 60, rotation: 0, opacity: 1, zIndex: 2, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('top-left'), text: '刀盾', fontSize: 32, color: '#f7ead0', confidence: 'exact' as const, provenance: 'Verification fixture.' }
    const design = { ...base, id: 'design-verifier-pass', name: 'Verifier pass', targetScene: undefined, createScenePath: 'Scenes/UI/VerifierPass.tscn', elements: [heading] }
    await writeFile(path.join(project.root, 'Scenes', 'UI', 'VerifierPass.tscn'), `[gd_scene format=3]\n[node name="DshScreenDesign" type="Control"]\n[node name="screen-heading" type="Label" parent="."]\noffset_left = 100.0\noffset_top = 100.0\noffset_right = 500.0\noffset_bottom = 160.0\nz_index = 2\ntext = "刀盾"\nmetadata/dsh_design_id = "screen-heading"\n`)
    const image = new PngImage(project.viewport!)
    image.data.fill(24)
    for (let offset = 3; offset < image.data.length; offset += 4) image.data[offset] = 255
    const dataUrl = `data:image/png;base64,${PngImage.sync.write(image).toString('base64')}`
    await exportScreenDesign(project, { design, layoutId: 'independent-layout-copy', initialImageDataUrl: dataUrl, targetImageDataUrl: dataUrl })
    await expect(verifyScreenDesign(project, design, undefined, { layoutId: 'independent-layout-copy' })).resolves.toMatchObject({ status: 'partial', structureCoverage: 1, assetCoverage: 1, layoutCoverage: 1, screenshotSimilarity: undefined })
    await expect(verifyScreenDesign(project, design, undefined, { layoutId: 'independent-layout-copy', render: async () => dataUrl })).resolves.toMatchObject({ status: 'pass', structureCoverage: 1, assetCoverage: 1, layoutCoverage: 1, screenshotSimilarity: 1, issues: [] })
  })

  it('keeps Chinese, punctuation-equivalent, and same-name export packages independent by layout identity', async () => {
    const project = await fixture()
    const base = await createScreenDesign(project, 'page-gameplay-hud')
    const dataUrl = `data:image/png;base64,${PngImage.sync.write(new PngImage(project.viewport!)).toString('base64')}`
    const variants = ['背包', '商店', 'HUD!', 'HUD?', 'Same name', 'Same name'].map((name, index) => ({ ...base, id: `design-${index}`, name }))
    const results = []
    for (const design of variants) results.push(await exportScreenDesign(project, { design, initialImageDataUrl: dataUrl, targetImageDataUrl: dataUrl }))
    expect(new Set(results.map(result => result.directory)).size).toBe(variants.length)
    for (let index = 0; index < variants.length; index += 1) expect(JSON.parse(await readFile(results[index].files.design, 'utf8'))).toMatchObject({ id: variants[index].id, name: variants[index].name })
    const updated = await exportScreenDesign(project, { design: { ...variants[0], notes: 'Updated' }, initialImageDataUrl: dataUrl, targetImageDataUrl: dataUrl })
    expect(updated.directory).toBe(results[0].directory)
    expect(JSON.parse(await readFile(updated.files.design, 'utf8')).notes).toBe('Updated')
    const legacyCopy = await exportScreenDesign(project, { design: variants[0], layoutId: 'legacy-copy-with-same-design-id', initialImageDataUrl: dataUrl, targetImageDataUrl: dataUrl })
    expect(legacyCopy.directory).not.toBe(updated.directory)
    expect(JSON.parse(await readFile(updated.files.design, 'utf8')).notes).toBe('Updated')
  })

  it('round-trips fifty consecutive design states without history drift', async () => {
    const project = await fixture()
    const initial = await createScreenDesign(project, 'page-gameplay-hud')
    let history: DesignHistoryV1 = { past: [], present: initial, future: [] }
    for (let step = 1; step <= 50; step += 1) {
      history = pushDesignHistory(history, { ...history.present, elements: history.present.elements.map((element) => element.id === 'group-vitals' ? { ...element, x: element.x + 1 } : element) })
    }
    const final = JSON.stringify(history.present)
    for (let step = 0; step < 50; step += 1) history = undoDesignHistory(history)
    expect(history.present).toEqual(initial)
    for (let step = 0; step < 50; step += 1) history = redoDesignHistory(history)
    expect(JSON.stringify(history.present)).toBe(final)
  })

  it('caps full-design undo snapshots while preserving the retained round trip', async () => {
    const project = await fixture()
    const initial = await createScreenDesign(project, 'page-gameplay-hud')
    let history: DesignHistoryV1 = { past: [], present: initial, future: [] }
    for (let step = 1; step <= 150; step += 1) history = pushDesignHistory(history, { ...history.present, notes: `state-${step}` })
    expect(history.past).toHaveLength(100)
    for (let step = 0; step < 100; step += 1) history = undoDesignHistory(history)
    expect(history).toMatchObject({ past: [], present: { notes: 'state-50' } })
    for (let step = 0; step < 100; step += 1) history = redoDesignHistory(history)
    expect(history).toMatchObject({ present: { notes: 'state-150' }, future: [] })
    expect(history.past).toHaveLength(100)
  })

  it('rejects forged display paths and wrong asset kinds even when the opaque ID is valid', async () => {
    const project = await fixture()
    const assets = await allVisualAssets(project)
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const background = design.elements.find((element) => element.id === 'context-background')!
    const forged = { ...design, elements: design.elements.map((element) => element.id === background.id ? { ...element, assetPath: '../../outside.png' } : element) }
    expect(lintScreenDesign(forged, assets)).toMatchObject({ canExport: false, errorCount: 1 })
    expect(lintScreenDesign(forged, assets).issues[0].code).toBe('ASSET_PATH_MISMATCH')
    await expect(saveScreenDesign(project, forged)).rejects.toThrow(/canonical path/i)
    await expect(lintSavedDesign(project, forged)).rejects.toThrow(/canonical path/i)

    const scene = assets.find((asset) => asset.path === 'Scenes/UI/HUD.tscn')!
    const wrongKind = { ...design, elements: design.elements.map((element) => element.id === background.id ? { ...element, assetId: scene.id, assetPath: scene.path } : element) }
    await expect(saveScreenDesign(project, wrongKind)).rejects.toThrow(/cannot be used as TextureRect/i)
  })

  it('rejects non-boolean element state at the Host persistence boundary', async () => {
    const project = await fixture()
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    for (const [key, value] of [['visible', 'false'], ['locked', 0], ['contextOnly', null]] as const) {
      const invalid = { ...design, elements: design.elements.map((element, index) => index === 0 ? { ...element, [key]: value } : element) }
      await expect(saveScreenDesign(project, invalid)).rejects.toMatchObject({ code: 'DESIGN_INVALID' })
    }
    await expect(saveScreenDesign(project, design)).resolves.toMatchObject({ id: design.id })
  })

  it('rejects a child whose parent omits it from childIds', async () => {
    const project = await fixture()
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const group = design.elements.find((element) => element.id === 'group-vitals')!
    const childId = group.childIds[0]
    const inconsistent = { ...design, elements: design.elements.map((element) => element.id === group.id ? { ...element, childIds: element.childIds.filter((id) => id !== childId) } : element) }
    await expect(saveScreenDesign(project, inconsistent)).rejects.toMatchObject({ code: 'DESIGN_INVALID' })
    await expect(saveScreenDesign(project, design)).resolves.toMatchObject({ id: design.id })
  })

  it('rejects an inverted or out-of-viewport safe area', async () => {
    const project = await fixture()
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const invalidAreas = [
      { ...design.safeArea, left: design.safeArea.right },
      { ...design.safeArea, left: -1 },
      { ...design.safeArea, right: design.viewport.width + 1 },
    ]
    for (const safeArea of invalidAreas) await expect(saveScreenDesign(project, { ...design, safeArea })).rejects.toMatchObject({ code: 'DESIGN_INVALID' })
    await expect(saveScreenDesign(project, design)).resolves.toMatchObject({ id: design.id })
  })

  it('rejects a non-positive or non-finite optional font size', async () => {
    const project = await fixture()
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const text = design.elements.find((element) => element.kind === 'text')!
    for (const fontSize of [0, -10, Number.POSITIVE_INFINITY]) {
      const invalid = { ...design, elements: design.elements.map((element) => element.id === text.id ? { ...element, fontSize } : element) }
      await expect(saveScreenDesign(project, invalid)).rejects.toMatchObject({ code: 'DESIGN_INVALID' })
    }
    await expect(saveScreenDesign(project, design)).resolves.toMatchObject({ id: design.id })
  })

  it('expands group moves to every visible descendant and reconciles its bounds', async () => {
    const project = await fixture()
    const design = await createScreenDesign(project, 'page-gameplay-hud')
    const group = design.elements.find((element) => element.id === 'group-vitals')!
    const moving = expandDesignSelection(design.elements, [group.id])
    const childBefore = design.elements.find((element) => element.id === group.childIds[0])!
    const moved = reconcileDesignGroups(design.elements.map((element) => moving.has(element.id) ? { ...element, x: element.x + 64, y: element.y - 32 } : element))
    const childAfter = moved.find((element) => element.id === childBefore.id)!
    const groupAfter = moved.find((element) => element.id === group.id)!
    expect(childAfter).toMatchObject({ x: childBefore.x + 64, y: childBefore.y - 32 })
    expect(groupAfter).toMatchObject({ x: group.x + 64, y: group.y - 32 })
  })
})
