import { cp, mkdtemp, mkdir, readFile, symlink, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import { PluginError } from '../../src/host/errors.js'
import { safeRelativePath } from '../../src/host/fs.js'
import { discoverProjects, listScenes, resolveScene } from '../../src/host/projects.js'

const temporary: string[] = []
afterEach(async () => Promise.all(temporary.splice(0).map(async (directory) => {
  const { rm } = await import('node:fs/promises')
  await rm(directory, { recursive: true, force: true })
})))

async function temp(): Promise<string> {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'gdu-projects-'))
  temporary.push(directory)
  return directory
}

describe('Godot project discovery and path boundaries', () => {
  it('discovers projects to depth three, skips dependencies, and marks the main scene', async () => {
    const root = await temp()
    const project = path.join(root, 'one', 'two', 'three')
    await mkdir(project, { recursive: true })
    await writeFile(path.join(project, 'project.godot'), '[application]\nconfig/name="Nested"\nrun/main_scene="res://ui/main.tscn"\nconfig/features=PackedStringArray("4.4")\n')
    await mkdir(path.join(project, 'ui'))
    await writeFile(path.join(project, 'ui/main.tscn'), '[gd_scene format=3]\n')
    await writeFile(path.join(project, 'other.tscn'), '[gd_scene format=3]\n')
    await mkdir(path.join(root, 'node_modules', 'ignored'), { recursive: true })
    await writeFile(path.join(root, 'node_modules/ignored/project.godot'), 'config_version=5\n')

    const projects = await discoverProjects(root)
    expect(projects).toHaveLength(1)
    expect(projects[0]).toMatchObject({ name: 'Nested', relativePath: 'one/two/three', godotVersion: '4.4' })
    expect(await listScenes(projects[0])).toEqual([
      { path: 'ui/main.tscn', name: 'main', isMain: true },
      { path: 'other.tscn', name: 'other', isMain: false },
    ])
  })

  it('rejects traversal, absolute paths, unsupported extensions, and escaping symlinks', async () => {
    expect(() => safeRelativePath('../secret.tscn', '.tscn')).toThrow(/inside/)
    expect(() => safeRelativePath('/tmp/secret.tscn', '.tscn')).toThrow(/inside/)
    expect(() => safeRelativePath('scene.scn', '.tscn')).toThrow(/\.tscn/)

    const root = await temp()
    const outside = await temp()
    await writeFile(path.join(root, 'project.godot'), 'config_version=5\nconfig/features=PackedStringArray("4.0")\n')
    await writeFile(path.join(outside, 'outside.tscn'), '[gd_scene format=3]\n')
    await symlink(path.join(outside, 'outside.tscn'), path.join(root, 'escape.tscn'))
    const project = (await discoverProjects(root))[0]
    await expect(resolveScene(project, 'escape.tscn')).rejects.toMatchObject<Partial<PluginError>>({ code: 'PATH_OUTSIDE_WORKSPACE' })
  })

  it('does not advertise Godot 3 or ambiguous projects', async () => {
    const root = await temp()
    await mkdir(path.join(root, 'legacy'))
    await writeFile(path.join(root, 'legacy/project.godot'), '[application]\nconfig/name="Legacy"\nconfig_version=4\n')
    await mkdir(path.join(root, 'unknown'))
    await writeFile(path.join(root, 'unknown/project.godot'), '[application]\nconfig/name="Unknown"\nconfig_version=5\n')
    await mkdir(path.join(root, 'modern'))
    await writeFile(path.join(root, 'modern/project.godot'), '[application]\nconfig/name="Modern"\nconfig_version=5\nconfig/features=PackedStringArray("4.7")\n')

    expect(await discoverProjects(root)).toMatchObject([
      { name: 'Modern', relativePath: 'modern', godotVersion: '4.7' },
    ])
  })

  it('persists project identity inside the repo so clone paths do not change it', async () => {
    const first = await temp()
    await writeFile(path.join(first, 'project.godot'), '[application]\nconfig/name="Portable"\nconfig/features=PackedStringArray("4.4")\n')
    const discovered = (await discoverProjects(first))[0]
    const metadata = JSON.parse(await readFile(path.join(first, '.ui-studio', 'project.json'), 'utf8'))
    expect(metadata.projectId).toBe(discovered.id)

    const second = await temp()
    await cp(first, second, { recursive: true, force: true })
    expect((await discoverProjects(second))[0].id).toBe(discovered.id)
  })

  it('offers a HUD directly through one runtime-built scene hop', async () => {
    const root = await temp()
    await mkdir(path.join(root, 'Scenes', 'UI'), { recursive: true })
    await mkdir(path.join(root, 'Scripts'), { recursive: true })
    await writeFile(path.join(root, 'project.godot'), '[application]\nrun/main_scene="res://Scenes/Main.tscn"\nconfig/features=PackedStringArray("4.7")\n')
    await writeFile(path.join(root, 'Scenes', 'Main.tscn'), '[gd_scene load_steps=2 format=3]\n[ext_resource type="Script" path="res://Scripts/Main.gd" id="1"]\n[node name="Main" type="Node"]\nscript = ExtResource("1")\n')
    await writeFile(path.join(root, 'Scenes', 'Arena.tscn'), '[gd_scene load_steps=2 format=3]\n[ext_resource type="Script" path="res://Scripts/Arena.gd" id="1"]\n[node name="Arena" type="Node2D"]\nscript = ExtResource("1")\n')
    await writeFile(path.join(root, 'Scenes', 'UI', 'HUD.tscn'), '[gd_scene format=3]\n[node name="HUD" type="CanvasLayer"]\n')
    await writeFile(path.join(root, 'Scripts', 'Main.gd'), 'const ARENA = preload("res://Scenes/Arena.tscn")\n')
    await writeFile(path.join(root, 'Scripts', 'Arena.gd'), 'const HUD = preload("res://Scenes/UI/HUD.tscn")\n')

    const project = (await discoverProjects(root))[0]
    const scenes = await listScenes(project)
    expect(scenes.find((scene) => scene.path === 'Scenes/Main.tscn')).toMatchObject({
      runtimeBuilt: true,
      suggestedScenes: ['Scenes/UI/HUD.tscn', 'Scenes/Arena.tscn'],
    })
  })
})
