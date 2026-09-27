import { PNG } from 'pngjs'
import { describe, expect, it } from 'vitest'

import { comparePngSimilarity, verifySerializedScreenDesign } from '../../src/host/screen-verifier.js'
import { defaultAnchors } from '../../src/shared/screen-design.js'
import type { DesignElementV1, GodotScreenDesignV1, VisualAssetV1 } from '../../src/shared/types.js'

const asset: VisualAssetV1 = {
  id: 'asset-frame', path: 'assets/ui/frame.png', canonicalPath: 'assets/ui/frame.png', label: 'frame.png', kind: 'image', category: 'gameplay-hud', availability: 'editable', sha256: 'hash', byteSize: 10, width: 40, height: 40, tags: ['frame'], usageCount: 1, references: [],
}

function element(input: Partial<DesignElementV1> & Pick<DesignElementV1, 'id' | 'name' | 'kind' | 'godotType' | 'x' | 'y' | 'width' | 'height'>): DesignElementV1 {
  return { parentId: null, childIds: [], rotation: 0, opacity: 1, zIndex: 1, visible: true, locked: false, contextOnly: false, anchors: defaultAnchors('top-left'), confidence: 'exact', provenance: 'Verifier fixture.', ...input }
}

const design: GodotScreenDesignV1 = {
  schemaVersion: 1, pluginVersion: '0.4.0', id: 'design-verifier', projectId: 'project', name: 'Verifier', pageKind: 'blank', viewport: { width: 200, height: 100 }, safeArea: { left: 2, top: 2, right: 198, bottom: 98 }, baseFingerprint: [], notes: '', createdAt: '2026-01-01T00:00:00.000Z', updatedAt: '2026-01-01T00:00:00.000Z',
  elements: [
    element({ id: 'group-status', name: 'Status', kind: 'group', godotType: 'Control', childIds: ['status-frame', 'status-copy'], x: 10, y: 10, width: 180, height: 80, zIndex: 1 }),
    element({ id: 'status-frame', name: 'Frame', kind: 'image', godotType: 'TextureRect', parentId: 'group-status', assetId: asset.id, assetPath: asset.path, x: 10, y: 10, width: 40, height: 40, zIndex: 2, stretchMode: 'scale' }),
    element({ id: 'status-copy', name: 'Copy', kind: 'text', godotType: 'Label', parentId: 'group-status', x: 60, y: 20, width: 100, height: 20, zIndex: 3, text: '100 / 100' }),
  ],
}

const faithful = `[gd_scene load_steps=2 format=3]

[ext_resource type="Texture2D" path="res://assets/ui/frame.png" id="1_frame"]

[node name="DshScreenDesign" type="Control"]

[node name="group-status" type="Control" parent="."]
offset_left = 10.0
offset_top = 10.0
offset_right = 190.0
offset_bottom = 90.0
z_index = 1
metadata/dsh_design_id = "group-status"

[node name="status-frame" type="TextureRect" parent="group-status"]
offset_right = 40.0
offset_bottom = 40.0
texture = ExtResource("1_frame")
z_index = 2
metadata/dsh_design_id = "status-frame"

[node name="status-copy" type="Label" parent="group-status"]
offset_left = 50.0
offset_top = 10.0
offset_right = 150.0
offset_bottom = 30.0
text = "100 / 100"
z_index = 3
metadata/dsh_design_id = "status-copy"
`

describe('screen-design implementation verifier', () => {
  it('matches one unique serialized node per design ID, with attached assets, hierarchy and geometry', () => {
    expect(verifySerializedScreenDesign(faithful, design, [asset])).toMatchObject({ structureCoverage: 1, assetCoverage: 1, layoutCoverage: 1, issues: [] })
  })

  it('cannot reuse one node or unused ext_resource declarations to cover a complete design', () => {
    const deceptive = `[gd_scene load_steps=2 format=3]
[ext_resource type="Texture2D" path="res://assets/ui/frame.png" id="1_frame"]
[node name="DshScreenDesign" type="Control"]
[node name="status-frame" type="TextureRect" parent="."]
offset_right = 40.0
offset_bottom = 40.0
metadata/dsh_design_id = "status-frame"
[node name="one-label" type="Label" parent="."]
`
    const result = verifySerializedScreenDesign(deceptive, design, [asset])
    expect(result.structureCoverage).toBeLessThan(1)
    expect(result.assetCoverage).toBe(0)
    expect(result.layoutCoverage).toBeLessThan(1)
    expect(result.issues.map((issue) => issue.code)).toEqual(expect.arrayContaining(['MISSING_NODE', 'MISSING_ASSET', 'HIERARCHY_MISMATCH']))
  })

  it('requires the contract rotation and a centered Control pivot', () => {
    const rotated = { ...design, elements: design.elements.map((item) => item.id === 'status-frame' ? { ...item, rotation: 30 } : item) }
    const missing = verifySerializedScreenDesign(faithful, rotated, [asset])
    expect(missing.layoutCoverage).toBeLessThan(1)
    expect(missing.issues).toEqual(expect.arrayContaining([expect.objectContaining({ code: 'LAYOUT_MISMATCH', elementIds: ['status-frame'] })]))

    const implemented = faithful.replace(
      'z_index = 2\nmetadata/dsh_design_id = "status-frame"',
      'rotation = 0.523599\npivot_offset = Vector2(20, 20)\nz_index = 2\nmetadata/dsh_design_id = "status-frame"',
    )
    expect(verifySerializedScreenDesign(implemented, rotated, [asset])).toMatchObject({ layoutCoverage: 1, issues: [] })
  })

  it('requires element opacity through self_modulate alpha', () => {
    const translucent = { ...design, elements: design.elements.map((item) => item.id === 'status-frame' ? { ...item, opacity: .25 } : item) }
    expect(verifySerializedScreenDesign(faithful, translucent, [asset]).layoutCoverage).toBeLessThan(1)

    const implemented = faithful.replace(
      'z_index = 2\nmetadata/dsh_design_id = "status-frame"',
      'self_modulate = Color(1, 1, 1, 0.25)\nz_index = 2\nmetadata/dsh_design_id = "status-frame"',
    )
    expect(verifySerializedScreenDesign(implemented, translucent, [asset])).toMatchObject({ layoutCoverage: 1, issues: [] })
  })

  it('requires hidden contract elements to be serialized as invisible', () => {
    const hidden = { ...design, elements: design.elements.map((item) => item.id === 'status-copy' ? { ...item, visible: false } : item) }
    expect(verifySerializedScreenDesign(faithful, hidden, [asset]).layoutCoverage).toBeLessThan(1)

    const implemented = faithful.replace(
      'text = "100 / 100"\nz_index = 3',
      'text = "100 / 100"\nvisible = false\nz_index = 3',
    )
    expect(verifySerializedScreenDesign(implemented, hidden, [asset])).toMatchObject({ layoutCoverage: 1, issues: [] })
  })

  it('requires the Godot TextureRect stretch mode from the contract', () => {
    const tiled = { ...design, elements: design.elements.map((item) => item.id === 'status-frame' ? { ...item, stretchMode: 'tile' as const } : item) }
    expect(verifySerializedScreenDesign(faithful, tiled, [asset]).layoutCoverage).toBeLessThan(1)

    const implemented = faithful.replace(
      'texture = ExtResource("1_frame")\nz_index = 2',
      'texture = ExtResource("1_frame")\nstretch_mode = 1\nz_index = 2',
    )
    expect(verifySerializedScreenDesign(implemented, tiled, [asset])).toMatchObject({ layoutCoverage: 1, issues: [] })
  })

  it('accepts only a direct PackedScene instance of the contracted scene asset', () => {
    const sceneAsset: VisualAssetV1 = { ...asset, id: 'asset-skill-ring', path: 'Scenes/UI/SkillRing.tscn', canonicalPath: 'Scenes/UI/SkillRing.tscn', label: 'SkillRing.tscn', kind: 'scene' }
    const component = element({ id: 'skill-ring', name: 'Skill ring', kind: 'scene-instance', godotType: 'Control', assetId: sceneAsset.id, assetPath: sceneAsset.path, x: 20, y: 20, width: 80, height: 40, zIndex: 2 })
    const componentDesign = { ...design, elements: [component] }
    const source = `[gd_scene load_steps=2 format=3]
[ext_resource type="PackedScene" path="res://Scenes/UI/SkillRing.tscn" id="1_ring"]
[node name="DshScreenDesign" type="Control"]
[node name="skill-ring" parent="." instance=ExtResource("1_ring")]
offset_left = 20.0
offset_top = 20.0
offset_right = 100.0
offset_bottom = 60.0
z_index = 2
metadata/dsh_design_id = "skill-ring"
`
    expect(verifySerializedScreenDesign(source, componentDesign, [sceneAsset])).toMatchObject({ structureCoverage: 1, assetCoverage: 1, layoutCoverage: 1, issues: [] })

    const ordinaryNode = source.replace('[node name="skill-ring" parent="." instance=ExtResource("1_ring")]', '[node name="skill-ring" type="Control" parent="."]\ncomponent = ExtResource("1_ring")')
    expect(verifySerializedScreenDesign(ordinaryNode, componentDesign, [sceneAsset]).issues).toEqual(expect.arrayContaining([expect.objectContaining({ code: 'NODE_TYPE_MISMATCH' })]))
    const wrongInstance = source.replace('path="res://Scenes/UI/SkillRing.tscn"', 'path="res://Scenes/UI/Other.tscn"')
    expect(verifySerializedScreenDesign(wrongInstance, componentDesign, [sceneAsset]).issues.map((issue) => issue.code)).toEqual(expect.arrayContaining(['NODE_TYPE_MISMATCH', 'MISSING_ASSET']))
  })

  it('follows only the Button node subresource graph when checking a complete state family', () => {
    const states = ['normal', 'hover', 'pressed', 'disabled'] as const
    const stateAssets = states.map((state) => ({ ...asset, id: `asset-${state}`, path: `assets/ui/button_${state}.png`, canonicalPath: `assets/ui/button_${state}.png`, state }))
    const button = element({ id: 'confirm-button', name: 'Confirm', kind: 'button', godotType: 'Button', x: 20, y: 20, width: 120, height: 40, zIndex: 4, text: '确认', assetId: 'asset-normal', assetPath: 'assets/ui/button_normal.png', stateAssets: Object.fromEntries(states.map((state) => [state, `asset-${state}`])) })
    const buttonDesign = { ...design, elements: [button] }
    const source = `[gd_scene load_steps=9 format=3]
${states.map((state) => `[ext_resource type="Texture2D" path="res://assets/ui/button_${state}.png" id="${state}"]`).join('\n')}
${states.map((state) => `[sub_resource type="StyleBoxTexture" id="style_${state}"]\ntexture = ExtResource("${state}")`).join('\n')}
[node name="DshScreenDesign" type="Control"]
[node name="confirm-button" type="Button" parent="."]
offset_left = 20.0
offset_top = 20.0
offset_right = 140.0
offset_bottom = 60.0
z_index = 4
text = "确认"
${states.map((state) => `theme_override_styles/${state} = SubResource("style_${state}")`).join('\n')}
metadata/dsh_design_id = "confirm-button"
`
    expect(verifySerializedScreenDesign(source, buttonDesign, stateAssets)).toMatchObject({ structureCoverage: 1, assetCoverage: 1, layoutCoverage: 1, issues: [] })
    const swapped = source
      .replace('theme_override_styles/hover = SubResource("style_hover")', 'theme_override_styles/hover = SubResource("style_pressed")')
      .replace('theme_override_styles/pressed = SubResource("style_pressed")', 'theme_override_styles/pressed = SubResource("style_hover")')
    const mismatch = verifySerializedScreenDesign(swapped, buttonDesign, stateAssets)
    expect(mismatch.assetCoverage).toBe(0)
    expect(mismatch.issues).toEqual(expect.arrayContaining([
      expect.objectContaining({ code: 'MISSING_ASSET', message: expect.stringMatching(/hover.*pressed/) }),
    ]))
  })

  it('computes windowed screenshot similarity and rejects a visibly different frame', () => {
    const make = (color: [number, number, number]) => {
      const png = new PNG({ width: 16, height: 16 })
      for (let offset = 0; offset < png.data.length; offset += 4) { png.data[offset] = color[0]; png.data[offset + 1] = color[1]; png.data[offset + 2] = color[2]; png.data[offset + 3] = 255 }
      return PNG.sync.write(png)
    }
    const dark = make([10, 20, 30])
    expect(comparePngSimilarity(dark, dark)).toBe(1)
    expect(comparePngSimilarity(dark, make([220, 80, 20]))).toBeLessThan(.97)
  })
})
