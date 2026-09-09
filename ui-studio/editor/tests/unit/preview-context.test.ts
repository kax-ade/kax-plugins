import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'

import { applyContextSelection, contextCatalog, discoverPreviewContexts, saveContextPreference } from '../../src/host/preview-context.js'
import { discoverProjects } from '../../src/host/projects.js'

const temporary: string[] = []
const originalDshHome = process.env.DSH_HOME

afterEach(async () => {
  if (originalDshHome === undefined) delete process.env.DSH_HOME
  else process.env.DSH_HOME = originalDshHome
  await Promise.all(temporary.splice(0).map((value) => rm(value, { recursive: true, force: true })))
})

async function fixture() {
  const root = await mkdtemp(path.join(os.tmpdir(), 'gdu-context-'))
  temporary.push(root)
  process.env.DSH_HOME = path.join(root, '.dsh-home')
  await mkdir(path.join(root, 'Scenes', 'UI'), { recursive: true })
  await mkdir(path.join(root, 'Scripts'), { recursive: true })
  await mkdir(path.join(root, 'assets', 'bg'), { recursive: true })
  await writeFile(path.join(root, 'project.godot'), '[application]\nconfig/name="Context"\nconfig/features=PackedStringArray("4.4")\n')
  await writeFile(path.join(root, 'Scenes', 'UI', 'HUD.tscn'), '[gd_scene format=3]\n[node name="HUD" type="CanvasLayer"]\n')
  await writeFile(path.join(root, 'Scripts', 'Arena.gd'), 'const HUD := preload("res://Scenes/UI/HUD.tscn")\nfunc setup():\n\t_apply_world_background("bg_arena")\n')
  await writeFile(path.join(root, 'assets', 'MANIFEST.json'), JSON.stringify({ assets: {
    bg_arena: { path: 'res://assets/bg/bg_arena.png' },
    malicious: { path: 'res://../../outside.png' },
  } }))
  await writeFile(path.join(root, 'assets', 'bg', 'bg_arena.png'), 'safe passive image bytes')
  return (await discoverProjects(root))[0]
}

describe('read-only preview context', () => {
  it('resolves DaoDun-style HUD -> host script -> manifest background without executing scripts', async () => {
    const project = await fixture()
    const contexts = await discoverPreviewContexts(project, 'Scenes/UI/HUD.tscn')
    expect(contexts).toHaveLength(1)
    expect(contexts[0]).toMatchObject({ sourcePath: 'assets/bg/bg_arena.png', confidence: 'high', locked: true })
    expect((await contextCatalog(project, 'Scenes/UI/HUD.tscn')).selected?.id).toBe(contexts[0].id)
    const catalog = await contextCatalog(project, 'Scenes/UI/HUD.tscn')
    expect(applyContextSelection(catalog, contexts[0].id).selected?.sourcePath).toBe('assets/bg/bg_arena.png')
    expect(() => applyContextSelection(catalog, '../../secret')).toThrow(/not a valid candidate/)
  })

  it('persists mode separately and refuses client-supplied asset identifiers', async () => {
    const project = await fixture()
    const transparent = await saveContextPreference(project, 'Scenes/UI/HUD.tscn', { mode: 'transparent', solidColor: '#334455' })
    expect(transparent.preference.mode).toBe('transparent')
    expect(transparent.selected).toBeUndefined()
    expect((await contextCatalog(project, 'Scenes/UI/HUD.tscn')).preference.solidColor).toBe('#334455')
    await expect(saveContextPreference(project, 'Scenes/UI/HUD.tscn', { mode: 'auto', contextId: '../../secret', solidColor: '#000000' }))
      .rejects.toMatchObject({ code: 'CONTEXT_NOT_FOUND' })
  })

  it('allows leaving Auto mode after its previously selected asset disappears', async () => {
    const project = await fixture()
    const selected = (await contextCatalog(project, 'Scenes/UI/HUD.tscn', true)).selected
    expect(selected?.id).toBeTruthy()
    await saveContextPreference(project, 'Scenes/UI/HUD.tscn', {
      mode: 'auto',
      contextId: selected!.id,
      solidColor: '#263044',
    })

    await rm(path.join(project.root, 'assets', 'bg', 'bg_arena.png'))
    const transparent = await saveContextPreference(project, 'Scenes/UI/HUD.tscn', {
      mode: 'transparent',
      contextId: selected!.id,
      solidColor: '#263044',
    })

    expect(transparent.preference).toMatchObject({ mode: 'transparent' })
    expect(transparent.preference.contextId).toBeUndefined()
    expect(transparent.selected).toBeUndefined()
  })
})
