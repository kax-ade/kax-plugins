import { EventEmitter } from 'node:events'
import { spawn } from 'node:child_process'
import { access, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises'
import { randomUUID } from 'node:crypto'
import os from 'node:os'
import path from 'node:path'

import { describe, expect, it, vi } from 'vitest'

import {
  registerHostExitCleanup,
  registerHostSignalCleanup,
  type ProcessExitTarget,
  type ProcessSignalTarget,
} from '../../src/host/plugin.js'
import { cancelCleanupWatcher, CLEANUP_WATCHER_SOURCE, startCleanupWatcher } from '../../src/host/cleanup-watcher.js'

describe('host process lifecycle', () => {
  it('cleans capture saves and its process group after immediate Host exit', async () => {
    const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-capture-'))
    const dataRoot = process.platform === 'darwin' ? path.join(os.homedir(), 'Library', 'Application Support') : process.platform === 'win32' ? process.env.APPDATA! : process.env.XDG_DATA_HOME ?? path.join(os.homedir(), '.local', 'share')
    const userData = path.join(dataRoot, `ui-studio-capture-${randomUUID()}`)
    await mkdir(userData, { recursive: true })
    await writeFile(path.join(userData, 'save'), 'temporary save')
    const owner = spawn(process.execPath, ['-e', String.raw`
      const { spawn } = require('node:child_process')
      const watcher = spawn(process.execPath, ['-e', Buffer.from(process.env.WATCHER_SOURCE, 'base64').toString(), process.env.WATCHER_TARGET, process.env.WATCHER_DATA], { detached: true, stdio: ['ignore', 'ignore', 'ignore', 'ipc'] })
      watcher.on('message', message => {
        if (message.action !== 'ready') return
        const worker = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { detached: process.platform !== 'win32', stdio: 'ignore' })
        worker.unref()
        process.stdout.write(String(worker.pid))
        watcher.send({ action: 'watch-process', pid: worker.pid }, () => process.exit(0))
      })
    `], { stdio: ['ignore', 'pipe', 'ignore'], env: { ...process.env, WATCHER_SOURCE: Buffer.from(CLEANUP_WATCHER_SOURCE).toString('base64'), WATCHER_TARGET: temporaryRoot, WATCHER_DATA: userData } })
    let output = ''
    owner.stdout.on('data', chunk => { output += chunk })
    try {
      await new Promise<void>((resolve, reject) => { owner.once('error', reject); owner.once('close', code => code === 0 ? resolve() : reject(new Error(`owner exited ${code}`))) })
      await expect.poll(async () => Promise.all([temporaryRoot, userData].map(file => access(file).then(() => true, () => false))), { timeout: 5000 }).toEqual([false, false])
      await expect.poll(() => { try { process.kill(Number(output), 0); return true } catch { return false } }, { timeout: 5000 }).toBe(false)
    } finally {
      if (owner.exitCode === null) owner.kill('SIGKILL')
      if (Number(output) > 0) { try { process.kill(Number(output), 'SIGKILL') } catch {} }
      await rm(temporaryRoot, { recursive: true, force: true })
      await rm(userData, { recursive: true, force: true })
    }
  }, 15000)

  it('still tears down and re-delivers the signal when cleanup throws', () => {
    // These hooks run from `exit` and from a prepended signal listener. An
    // exception there skips the listener's own removal and the signal
    // re-delivery, stops later listeners including the host's own shutdown
    // handler, and turns Ctrl-C into an uncaught exception.
    const listeners = new Map<string, Array<() => void>>()
    const killed: NodeJS.Signals[] = []
    const target: ProcessSignalTarget = {
      pid: 4242,
      prependListener(signal, listener) {
        listeners.set(signal, [listener as () => void, ...(listeners.get(signal) ?? [])])
        return target
      },
      removeListener(signal, listener) {
        listeners.set(signal, (listeners.get(signal) ?? []).filter((entry) => entry !== listener))
        return target
      },
      listenerCount: (signal) => (listeners.get(signal) ?? []).length,
      kill: (_pid, signal) => { killed.push(signal); return true },
    }
    const remove = registerHostSignalCleanup(() => { throw new Error('teardown blew up') }, target)
    expect(() => listeners.get('SIGINT')![0]()).not.toThrow()
    expect(listeners.get('SIGINT')).toHaveLength(0)
    expect(killed).toEqual(['SIGINT'])
    remove()

    const exitListeners: Array<() => void> = []
    const exitTarget: ProcessExitTarget = {
      once(_event, listener) { exitListeners.push(listener as () => void); return exitTarget },
      removeListener(_event, listener) {
        const index = exitListeners.indexOf(listener as () => void)
        if (index >= 0) exitListeners.splice(index, 1)
        return exitTarget
      },
    }
    registerHostExitCleanup(() => { throw new Error('exit teardown blew up') }, exitTarget)
    expect(() => exitListeners[0]()).not.toThrow()
  })


  it('removes the plugin temporary mirror when the detached Host IPC lease closes', async () => {
    const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-'))
    await writeFile(path.join(temporaryRoot, 'mirror-sentinel'), 'temporary')
    const watcher = startCleanupWatcher(temporaryRoot)
    try {
      await new Promise<void>((resolve, reject) => {
        watcher.once('error', reject)
        watcher.on('message', (message) => {
          if ((message as { action?: unknown })?.action === 'ready') resolve()
        })
      })
      watcher.disconnect()
      await expect.poll(async () => access(temporaryRoot).then(() => true, () => false), {
        timeout: 5_000,
        interval: 50,
      }).toBe(false)
    } finally {
      cancelCleanupWatcher(watcher)
      await rm(temporaryRoot, { recursive: true, force: true })
    }
  })

  it('removes the mirror after an owning Node Host exits without running disposal', async () => {
    const temporaryRoot = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-'))
    await writeFile(path.join(temporaryRoot, 'mirror-sentinel'), 'temporary')
    const ownerSource = String.raw`
      const { spawn } = require('node:child_process')
      const watcherSource = Buffer.from(process.env.WATCHER_SOURCE, 'base64').toString('utf8')
      const watcher = spawn(process.execPath, ['-e', watcherSource, process.env.WATCHER_TARGET], {
        detached: true,
        stdio: ['ignore', 'ignore', 'ignore', 'ipc'],
      })
      watcher.unref()
      watcher.on('message', (message) => {
        if (message && message.action === 'ready') process.exit(0)
      })
    `
    const owner = spawn(process.execPath, ['-e', ownerSource], {
      stdio: 'ignore',
      env: {
        ...process.env,
        WATCHER_SOURCE: Buffer.from(CLEANUP_WATCHER_SOURCE).toString('base64'),
        WATCHER_TARGET: temporaryRoot,
      },
    })
    try {
      await new Promise<void>((resolve, reject) => {
        owner.once('error', reject)
        owner.once('exit', (code) => code === 0 ? resolve() : reject(new Error(`owner exited ${code}`)))
      })
      await expect.poll(async () => access(temporaryRoot).then(() => true, () => false), {
        timeout: 5_000,
        interval: 50,
      }).toBe(false)
    } finally {
      if (owner.exitCode === null) owner.kill('SIGKILL')
      await rm(temporaryRoot, { recursive: true, force: true })
    }
  })

  it('runs synchronous worker cleanup exactly once when the host exits', () => {
    const target = new EventEmitter()
    const cleanup = vi.fn()

    registerHostExitCleanup(cleanup, target as ProcessExitTarget)
    target.emit('exit')
    target.emit('exit')

    expect(cleanup).toHaveBeenCalledTimes(1)
  })

  it('removes the exit hook after the normal async plugin disposer takes ownership', () => {
    const target = new EventEmitter()
    const cleanup = vi.fn()

    const remove = registerHostExitCleanup(cleanup, target as ProcessExitTarget)
    remove()
    target.emit('exit')

    expect(cleanup).not.toHaveBeenCalled()
  })

  it('cleans workers before an existing CLI SIGINT handler runs', () => {
    const target = Object.assign(new EventEmitter(), { pid: 42, kill: vi.fn(() => true) })
    const order: string[] = []
    target.on('SIGINT', () => { order.push('cli') })

    const remove = registerHostSignalCleanup(() => { order.push('cleanup') }, target as ProcessSignalTarget)
    target.emit('SIGINT')
    remove()

    expect(order).toEqual(['cleanup', 'cli'])
    expect(target.kill).not.toHaveBeenCalled()
  })

  it('restores Node default signal termination when no CLI handler exists', () => {
    const target = Object.assign(new EventEmitter(), { pid: 73, kill: vi.fn(() => true) })
    const cleanup = vi.fn()

    const remove = registerHostSignalCleanup(cleanup, target as ProcessSignalTarget)
    target.emit('SIGTERM')
    remove()

    expect(cleanup).toHaveBeenCalledTimes(1)
    expect(target.kill).toHaveBeenCalledWith(73, 'SIGTERM')
  })
})
