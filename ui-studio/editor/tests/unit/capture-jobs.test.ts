import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { describe, expect, it, vi } from 'vitest'
import { apply, type HostContext } from '../../src/host/plugin.js'

const capture = vi.hoisted(() => vi.fn())
vi.mock('../../src/host/runtime-capture.js', () => ({ captureRuntime: capture }))
vi.mock('../../src/host/godot-binary.js', () => ({ discoverGodot: async () => ({ path: 'fixture-godot', version: '4.5' }) }))

describe('runtime capture jobs', () => {
  it('returns immediately, reports phases, isolates projects, and waits for cancellation cleanup', async () => {
    const root = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-job-test-'))
    let handler!: Parameters<HostContext['connection']['rpc']['handle']>[1]
    let finishCleanup: (() => void) | undefined
    let signalAborted = false
    let active = 0
    capture.mockImplementation((_project, _binary, _input, signal: AbortSignal, progress: (phase: string) => void) => {
      progress('Importing game assets')
      return new Promise((_resolve, reject) => signal.addEventListener('abort', () => {
        signalAborted = true
        finishCleanup = () => reject(new Error('cancelled after cleanup'))
      }, { once: true }))
    })
    for (const name of ['one', 'two']) {
      await mkdir(path.join(root, name))
      await writeFile(path.join(root, name, 'project.godot'), `[application]\nconfig/features=PackedStringArray("4.5")\nconfig/name="${name}"\nrun/main_scene="res://main.tscn"\n`)
      await writeFile(path.join(root, name, 'main.tscn'), '[gd_scene format=3]\n[node name="Root" type="Control"]\n')
    }
    const dispose = apply({ activity: { begin: () => { active++; return () => { active-- } } }, connection: { rpc: { handle: (_channel, callback) => { handler = callback } } }, agents: { get: () => undefined }, workspaceRegistry: { get: () => ({ path: root }) } })
    const call = (endpoint: string, params = {}) => handler(endpoint, { workspaceId: 'fixture', ...params }, new AbortController().signal)
    try {
      const discovery = await call('project.discover')
      if (!discovery.ok) throw new Error(discovery.error.message)
      const projects = (discovery.value as { projects: Array<{ id: string }> }).projects
      const params = { projectId: projects[0].id, scenePath: 'main.tscn', allowScripts: true }
      const started = await call('layout.startCapture', params)
      expect(started.ok).toBe(true)
      if (!started.ok) return
      const captureId = (started.value as { captureId: string }).captureId
      const job = { projectId: params.projectId, captureId }
      await expect.poll(() => capture.mock.calls.length).toBe(1)
      expect(active).toBe(1)
      const pending = await call('layout.captureStatus', job)
      expect(pending).toMatchObject({ ok: true, value: { state: 'running', phase: 'Importing game assets' } })
      expect(await call('scene.list', { projectId: params.projectId })).toMatchObject({ ok: true })
      expect(await call('layout.startCapture', params)).toMatchObject({ ok: false, error: { details: { pluginCode: 'CAPTURE_BUSY' } } })
      expect(await call('layout.captureStatus', { ...job, projectId: projects[1].id })).toMatchObject({ ok: false, error: { details: { pluginCode: 'CAPTURE_NOT_FOUND' } } })
      expect(await call('layout.cancelCapture', job)).toMatchObject({ ok: true, value: { state: 'cancelling' } })
      expect(signalAborted).toBe(true)
      expect(active).toBe(1)
      expect(await call('layout.captureStatus', job)).toMatchObject({ ok: true, value: { state: 'cancelling' } })
      finishCleanup!()
      await expect.poll(() => call('layout.captureStatus', job)).toMatchObject({ ok: true, value: { state: 'cancelled' } })
      expect(active).toBe(0)
    } finally {
      const disposal = dispose?.()
      await new Promise(resolve => setImmediate(resolve))
      finishCleanup?.()
      await disposal
      await rm(root, { recursive: true, force: true })
    }
  })
})
