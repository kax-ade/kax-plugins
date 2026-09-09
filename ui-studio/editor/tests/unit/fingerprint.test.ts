import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import { sceneFingerprint } from '../../src/host/fingerprint.js'
import { discoverProjects } from '../../src/host/projects.js'

const temporary: string[] = []
afterEach(async () => Promise.all(temporary.splice(0).map((value) => rm(value, { recursive: true, force: true }))))

describe('scene fingerprint', () => {
  it('tracks recursive .tscn/.tres dependencies and the project theme', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-fingerprint-'))
    temporary.push(root)
    await mkdir(path.join(root, 'ui'), { recursive: true })
    await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="F"\nconfig/features=PackedStringArray("4.0")\n\n[gui]\ntheme/custom="res://ui/theme.tres"\n')
    await writeFile(path.join(root, 'ui', 'theme.tres'), '[gd_resource type="Theme" load_steps=2 format=3]\n[ext_resource type="StyleBox" path="res://ui/panel.tres" id="1"]\n')
    await writeFile(path.join(root, 'ui', 'panel.tres'), '[gd_resource type="StyleBoxFlat" format=3]\n')
    await writeFile(path.join(root, 'main.tscn'), '[gd_scene load_steps=2 format=3]\n[ext_resource type="PackedScene" path="res://card.tscn" id="1"]\n[node name="Main" type="Control"]\n[node name="Card" parent="." instance=ExtResource("1")]\n')
    await writeFile(path.join(root, 'card.tscn'), '[gd_scene format=3]\n[node name="Card" type="Panel"]\n')

    const project = (await discoverProjects(root))[0]
    const fingerprint = await sceneFingerprint(project, 'main.tscn')
    const paths = fingerprint.map((item) => item.path)
    expect(paths).toEqual(['card.tscn', 'main.tscn', 'project.godot', 'ui/panel.tres', 'ui/theme.tres'])
    expect(fingerprint.every((item) => /^[0-9a-f]{64}$/.test(item.sha256))).toBe(true)
  })

  it('skips dangling references instead of failing to open', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-fingerprint-dangling-'))
    temporary.push(root)
    await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="F"\nconfig/features=PackedStringArray("4.0")\n')
    await writeFile(path.join(root, 'main.tscn'), '[gd_scene format=3]\n[ext_resource type="PackedScene" path="res://missing.tscn" id="1"]\n[node name="Main" type="Control"]\n')
    const project = (await discoverProjects(root))[0]
    const fingerprint = await sceneFingerprint(project, 'main.tscn')
    expect(fingerprint.map((item) => item.path)).toEqual(['main.tscn', 'project.godot'])
  })
})
