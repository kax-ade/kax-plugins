import { mkdtemp, readFile, rm, writeFile, mkdir, lstat } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import { createSafeMirror, parseStaticScriptBindings, sanitizeGodotText, sanitizeProjectSettings } from '../../src/host/mirror.js'
import { discoverProjects } from '../../src/host/projects.js'

const temporary: string[] = []
afterEach(async () => Promise.all(temporary.splice(0).map((value) => rm(value, { recursive: true, force: true }))))

describe('safe Godot mirror', () => {
  it('removes used, unused, and embedded scripts before ResourceLoader sees the scene', () => {
    const source = `[gd_scene load_steps=3 format=3]\n\n[ext_resource type="Script" path="res://danger.gd" id="1"]\n[sub_resource type="GDScript" id="GDScript_x"]\nscript/source = "touch()"\n[node name="Root" type="Control"]\nscript = ExtResource("1")\nmetadata/danger = SubResource("GDScript_x")\n`
    const result = sanitizeGodotText(source, 'main.tscn')
    expect(result.source).not.toMatch(/danger\.gd|GDScript|script\s*=/)
    expect(result.diagnostics).toMatchObject([{ code: 'PROJECT_SCRIPT_IGNORED' }])
  })

  it('materializes a narrowly parsed exported texture binding without copying or executing its script', () => {
    const script = `extends Control\n@export var icon: Texture2D:\n\tset(value):\n\t\ticon = value\n\t\tif _icon != null:\n\t\t\t_icon.texture = value\n@onready var _icon: TextureRect = $Icon\nfunc _ready() -> void:\n\t_icon.texture = icon\n`
    const bindings = parseStaticScriptBindings(script)
    expect(bindings).toEqual([{ exportedProperty: 'icon', nodePath: 'Icon', targetProperty: 'texture' }])

    const source = `[gd_scene load_steps=3 format=3]\n[ext_resource type="PackedScene" path="res://SkillRing.tscn" id="1_ring"]\n[ext_resource type="Texture2D" path="res://icon.png" id="2_icon"]\n[node name="HUD" type="Control"]\n[node name="Skill" parent="." instance=ExtResource("1_ring")]\nicon = ExtResource("2_icon")\n`
    const result = sanitizeGodotText(source, 'HUD.tscn', new Map([['SkillRing.tscn', bindings]]))
    expect(result.source).not.toContain('\nicon =')
    expect(result.source).toContain('metadata/_dsh_static_visual_bindings = [{ "nodePath": "Icon", "property": "texture", "value": ExtResource("2_icon") }]')
    expect(result.diagnostics).toContainEqual(expect.objectContaining({ code: 'STATIC_SCRIPT_BINDING_APPLIED' }))
  })

  it('copies only safe project settings and never mirrors source scripts', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-mirror-source-'))
    const targetBase = await mkdtemp(path.join(os.tmpdir(), 'gdu-mirror-target-'))
    temporary.push(root, targetBase)
    await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Safe"\nconfig/features=PackedStringArray("4.0")\nrun/main_scene="res://main.tscn"\n[autoload]\nDanger="*res://danger.gd"\n[rendering]\nrenderer/rendering_method="gl_compatibility"\n')
    await writeFile(path.join(root, 'main.tscn'), '[gd_scene format=3]\n[node name="Root" type="Control"]\n')
    await writeFile(path.join(root, 'danger.gd'), 'extends Node\n')
    await mkdir(path.join(root, '.godot'))
    const project = (await discoverProjects(root))[0]
    const target = path.join(targetBase, 'mirror')
    await createSafeMirror(project, target)
    await expect(readFile(path.join(target, 'danger.gd'), 'utf8')).rejects.toMatchObject({ code: 'ENOENT' })
    const settings = await readFile(path.join(target, 'project.godot'), 'utf8')
    expect(settings).toContain('config/name="Safe"')
    expect(settings).not.toContain('autoload')
  })

  it('filters project settings deterministically', () => {
    const output = sanitizeProjectSettings('[editor_plugins]\nenabled=PackedStringArray("res://x")\n[display]\nwindow/size/viewport_width=800\n')
    expect(output).toContain('window/size/viewport_width=800')
    expect(output).not.toContain('editor_plugins')
    expect(output).toContain('renderer/rendering_method="gl_compatibility"')
  })

  it('preserves the project UI theme pointers while dropping other gui settings', () => {
    const output = sanitizeProjectSettings('[gui]\ntheme/custom="res://ui/theme.tres"\ntheme/custom_font="res://ui/font.ttf"\ntimers/tooltip_delay_sec=0.5\n')
    expect(output).toContain('theme/custom="res://ui/theme.tres"')
    expect(output).toContain('theme/custom_font="res://ui/font.ttf"')
    expect(output).not.toContain('tooltip_delay_sec')
  })

  it('strips signal connections, which can only target removed scripts', () => {
    const source = '[gd_scene format=3]\n\n[node name="Root" type="Control"]\n\n[node name="Button" type="Button" parent="."]\ntext = "OK"\n\n[connection signal="pressed" from="Button" to="." method="_on_button_pressed"]\n'
    const result = sanitizeGodotText(source, 'main.tscn')
    expect(result.source).not.toContain('[connection')
    expect(result.source).toContain('text = "OK"')
  })

  it('copies referenced imported texture caches and never links writable import metadata to the source', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-import-source-'))
    const targetBase = await mkdtemp(path.join(os.tmpdir(), 'gdu-import-target-'))
    temporary.push(root, targetBase)
    await mkdir(path.join(root, 'assets'), { recursive: true })
    await mkdir(path.join(root, '.godot', 'imported'), { recursive: true })
    await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Imported"\nconfig/features=PackedStringArray("4.0")\n')
    await writeFile(path.join(root, 'main.tscn'), '[gd_scene format=3]\n[node name="Root" type="Control"]\n')
    await writeFile(path.join(root, 'assets', 'icon.png'), 'source image bytes')
    await writeFile(path.join(root, 'assets', 'icon.png.import'), '[remap]\npath="res://.godot/imported/icon.png-safe.ctex"\n[deps]\ndest_files=["res://.godot/imported/icon.png-safe.ctex"]\n')
    await writeFile(path.join(root, '.godot', 'imported', 'icon.png-safe.ctex'), 'compiled texture bytes')

    const project = (await discoverProjects(root))[0]
    const target = path.join(targetBase, 'mirror')
    const result = await createSafeMirror(project, target)

    expect(await readFile(path.join(target, '.godot', 'imported', 'icon.png-safe.ctex'), 'utf8')).toBe('compiled texture bytes')
    expect((await lstat(path.join(target, 'assets', 'icon.png.import'))).isSymbolicLink()).toBe(false)
    expect(result.diagnostics).toContainEqual(expect.objectContaining({ code: 'IMPORTED_ASSET_CACHE_COPIED' }))
  })
})

it('leaves historical captures out of the initial mirror and adds only requested passive scenes', async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-capture-source-'))
  const targetBase = await mkdtemp(path.join(os.tmpdir(), 'gdu-capture-target-'))
  temporary.push(root, targetBase)
  await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Captures"\nconfig/features=PackedStringArray("4.3")\n')
  for (const id of ['one', 'two']) {
    await mkdir(path.join(root, '.ui-studio/captures', id), { recursive: true })
    await writeFile(path.join(root, '.ui-studio/captures', id, 'scene.tscn'), '[gd_scene load_steps=2 format=3]\n[ext_resource type="Script" path="res://danger.gd" id="1"]\n[node name="Snapshot" type="Control"]\nscript=ExtResource("1")\n')
  }
  const project = (await discoverProjects(root))[0]
  const target = path.join(targetBase, 'mirror')
  const mirror = await createSafeMirror(project, target)
  expect([...mirror.sources.keys()].some(key => key.startsWith('.ui-studio/'))).toBe(false)
  await expect(lstat(path.join(target, '.ui-studio/captures'))).rejects.toMatchObject({ code: 'ENOENT' })
  const { mirrorCapturedScene } = await import('../../src/host/mirror.js')
  await mirrorCapturedScene(project, target, '.ui-studio/captures/one/scene.tscn')
  await expect(lstat(path.join(target, '.ui-studio/captures/two'))).rejects.toMatchObject({ code: 'ENOENT' })
  await mirrorCapturedScene(project, target, '.ui-studio/captures/two/scene.tscn')
  for (const id of ['one', 'two']) {
    expect(await readFile(path.join(target, '.ui-studio/captures', id, 'scene.tscn'), 'utf8')).not.toContain('Script')
    expect(await readFile(path.join(root, '.ui-studio/captures', id, 'scene.tscn'), 'utf8')).toContain('Script')
  }
})
