import { randomBytes } from 'node:crypto'
import { spawn, spawnSync, type ChildProcess } from 'node:child_process'
import { existsSync } from 'node:fs'
import { realpath } from 'node:fs/promises'
import net from 'node:net'
import { fileURLToPath } from 'node:url'

import type { LayoutOperation, SceneDiagnostic, SceneNodeSnapshot, ViewportSpec } from '../shared/types.js'
import { PluginError } from './errors.js'
import type { GodotBinary } from './godot-binary.js'
import { findXvfbRun } from './godot-binary.js'

interface WorkerResponse {
  id: string
  ok: boolean
  value?: {
    pngBase64: string
    nodes: SceneNodeSnapshot[]
    diagnostics: SceneDiagnostic[]
    targetAlphaCoverage: number
    contextApplied: boolean
  }
  error?: { code?: string; message?: string; issues?: string[] }
}

type WorkerValue = NonNullable<WorkerResponse['value']>

export interface WorkerRenderRequest {
  scenePath: string
  viewport: ViewportSpec
  operations: LayoutOperation[]
  context?: {
    mode: 'asset' | 'solid'
    resourcePath?: string
    color?: string
    onlyWhenSparse: boolean
  }
}

function packagedWorkerPath(): string {
  const built = fileURLToPath(new URL('../godot/worker.gd', import.meta.url))
  if (existsSync(built)) return built
  return fileURLToPath(new URL('../../godot/worker.gd', import.meta.url))
}

async function reservePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer()
    server.once('error', reject)
    server.listen(0, '127.0.0.1', () => {
      const address = server.address()
      if (!address || typeof address === 'string') return reject(new Error('Unable to reserve a worker port.'))
      server.close((error) => error ? reject(error) : resolve(address.port))
    })
  })
}

function delay(milliseconds: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, milliseconds))
}

interface MacFrontApplication {
  asn: string
  bundlePath: string
  pid: number
}

async function captureProcess(executable: string, args: string[]): Promise<string | undefined> {
  return new Promise((resolve) => {
    const child = spawn(executable, args, { stdio: ['ignore', 'pipe', 'ignore'] })
    let output = ''
    const timer = setTimeout(() => child.kill('SIGKILL'), 2_000)
    child.stdout.on('data', (chunk) => { output += chunk.toString() })
    child.once('error', () => { clearTimeout(timer); resolve(undefined) })
    child.once('exit', (code) => { clearTimeout(timer); resolve(code === 0 ? output.trim() : undefined) })
  })
}

export function parseMacFrontApplication(asnOutput: string, infoOutput: string): MacFrontApplication | undefined {
  const asn = asnOutput.trim()
  const bundlePath = infoOutput.match(/"LSBundlePath"="([^"]+)"/)?.[1]
  const pid = Number(infoOutput.match(/"pid"=(\d+)/)?.[1])
  return asn.startsWith('ASN:') && bundlePath && Number.isInteger(pid) && pid > 0 ? { asn, bundlePath, pid } : undefined
}

async function macFrontApplication(): Promise<MacFrontApplication | undefined> {
  if (process.platform !== 'darwin') return undefined
  const asn = await captureProcess('/usr/bin/lsappinfo', ['front'])
  if (!asn) return undefined
  const info = await captureProcess('/usr/bin/lsappinfo', ['info', '-only', 'bundlepath', '-only', 'pid', asn])
  return info ? parseMacFrontApplication(asn, info) : undefined
}

async function activateMacApplication(bundlePath: string): Promise<void> {
  await new Promise<void>((resolve) => {
    const child = spawn('/usr/bin/open', ['-a', bundlePath], { stdio: 'ignore' })
    const timer = setTimeout(() => child.kill('SIGKILL'), 2_000)
    child.once('error', () => { clearTimeout(timer); resolve() })
    child.once('exit', () => { clearTimeout(timer); resolve() })
  })
}

async function restoreMacFocus(target: MacFrontApplication | undefined, godotBundle: string, workerPid?: number): Promise<void> {
  if (!target || target.bundlePath === godotBundle || !processExists(target.pid)) return
  const current = await macFrontApplication()
  if (!current || current.pid === target.pid) return
  if (current.pid !== workerPid && current.bundlePath !== godotBundle) return
  await activateMacApplication(target.bundlePath)
}

async function macApplicationBundle(executable: string): Promise<string | undefined> {
  if (process.platform !== 'darwin') return undefined
  const resolved = await realpath(executable).catch(() => executable)
  const marker = '.app/Contents/MacOS/'
  const index = resolved.indexOf(marker)
  if (index < 0) return undefined
  return resolved.slice(0, index + '.app'.length)
}

export function macOpenArguments(appBundle: string, godotArguments: string[]): string[] {
  // `-g` asks LaunchServices not to activate the app and `-j` keeps the
  // application hidden while Godot creates its native rendering window.
  // The latter is required because Godot can activate itself after `open`
  // exits, despite the foreground hint alone.
  return ['-n', '-g', '-j', '-a', appBundle, '--args', ...godotArguments]
}

async function macWorkerPid(port: number, token: string): Promise<number | undefined> {
  if (process.platform !== 'darwin') return undefined
  return new Promise((resolve) => {
    const child = spawn('/bin/ps', ['-axo', 'pid=,command='], { stdio: ['ignore', 'pipe', 'ignore'] })
    let output = ''
    child.stdout.on('data', (chunk) => { output += chunk.toString() })
    child.once('error', () => resolve(undefined))
    child.once('exit', () => {
      for (const line of output.split(/\r?\n/)) {
        const match = line.trim().match(/^(\d+)\s+(.+)$/)
        if (match?.[2].includes(`--port ${port}`) && match[2].includes(`--token ${token}`)) return resolve(Number(match[1]))
      }
      resolve(undefined)
    })
  })
}

function macWorkerPidSync(port: number, token: string): number | undefined {
  if (process.platform !== 'darwin') return undefined
  const result = spawnSync('/bin/ps', ['-axo', 'pid=,command='], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] })
  if (result.status !== 0 || typeof result.stdout !== 'string') return undefined
  for (const line of result.stdout.split(/\r?\n/)) {
    const match = line.trim().match(/^(\d+)\s+(.+)$/)
    if (match?.[2].includes(`--port ${port}`) && match[2].includes(`--token ${token}`)) return Number(match[1])
  }
  return undefined
}

function processExists(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch {
    return false
  }
}

function signalProcess(pid: number, signal: NodeJS.Signals): void {
  try {
    process.kill(pid, signal)
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'ESRCH') throw error
  }
}

export class GodotWorkerClient {
  private child?: ChildProcess
  private macLaunch?: { port: number; token: string; appBundle: string; previousFront?: MacFrontApplication; pid?: number }
  private socket?: net.Socket
  private buffer = ''
  private readonly pending = new Map<string, { resolve(value: WorkerValue): void; reject(error: Error): void; timer: NodeJS.Timeout }>()
  private counter = 0
  private stopped = false
  private logs: string[] = []
  private startPromise?: Promise<void>
  private stopPromise?: Promise<void>
  private retired = false
  private tail: Promise<void> = Promise.resolve()

  constructor(
    readonly binary: GodotBinary,
    readonly projectRoot: string,
    readonly workerPath = packagedWorkerPath(),
  ) {}

  async start(): Promise<void> {
    // A stopped client is retired for good. Renders queued before the stop
    // would otherwise relaunch a worker the service has already abandoned,
    // producing a Godot process nothing holds a reference to — one that
    // outlives `dispose()` and keeps running against a deleted mirror. The
    // caller retries, and RenderService hands it the current worker.
    if (this.retired) throw new PluginError('WORKER_STOPPED', 'This Godot preview worker has been replaced.')
    if (this.socket && !this.socket.destroyed) return
    // Concurrent callers must share one launch: without this memo, two renders
    // arriving while the socket is down would each spawn a Godot process.
    this.startPromise ??= this.doStart().finally(() => { this.startPromise = undefined })
    return this.startPromise
  }

  private async doStart(): Promise<void> {
    if (this.socket && !this.socket.destroyed) return
    this.stopped = false
    const port = await reservePort()
    const token = randomBytes(24).toString('hex')
    const godotArguments = [
      '--path', this.projectRoot,
      '--rendering-method', 'gl_compatibility',
      '--rendering-driver', 'opengl3',
      '--audio-driver', 'Dummy',
      '--windowed',
      '--resolution', '1x1',
      '--position', '10000,10000',
      '--single-window',
      '--xr-mode', 'off',
      '--disable-render-loop',
      '--quiet',
      '--no-header',
      '--script', this.workerPath,
      '--', '--port', String(port), '--token', token,
    ]
    const xvfb = await findXvfbRun()
    const appBundle = xvfb ? undefined : await macApplicationBundle(this.binary.path)
    if (appBundle) {
      this.macLaunch = { port, token, appBundle, previousFront: await macFrontApplication() }
      await this.launchMacApplication(appBundle, godotArguments)
    } else {
      const executable = xvfb ?? this.binary.path
      const args = xvfb ? ['-a', this.binary.path, ...godotArguments] : godotArguments
      const child = spawn(executable, args, { cwd: this.projectRoot, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true })
      this.child = child
      child.stdout?.on('data', (chunk) => this.rememberLog(chunk.toString()))
      child.stderr?.on('data', (chunk) => this.rememberLog(chunk.toString()))
      child.once('exit', (code, signal) => this.handleExit(code, signal))
      child.once('error', (error) => this.rejectAll(new PluginError('WORKER_START_FAILED', error.message)))
    }

    const deadline = Date.now() + 15_000
    let lastError: unknown
    while (Date.now() < deadline && !this.stopped) {
      try {
        const socket = await this.connect(port)
        this.socket = socket
        socket.setEncoding('utf8')
        socket.on('data', (chunk) => this.handleData(chunk.toString()))
        socket.once('close', () => this.rejectAll(new PluginError('WORKER_DISCONNECTED', 'Godot preview worker disconnected.', this.logs)))
        socket.once('error', (error) => this.rejectAll(new PluginError('WORKER_CONNECTION_FAILED', error.message, this.logs)))
        socket.write(`${JSON.stringify({ token })}\n`)
        if (this.macLaunch) this.macLaunch.pid = await macWorkerPid(port, token)
        if (this.macLaunch) await restoreMacFocus(this.macLaunch.previousFront, this.macLaunch.appBundle, this.macLaunch.pid)
        return
      } catch (error) {
        lastError = error
        if (this.child?.exitCode !== null && this.child?.exitCode !== undefined) break
        await delay(100)
      }
    }
    // A concurrent stop aborts the readiness loop immediately. Reporting that
    // as a timeout would blame Godot for a shutdown the host asked for.
    if (this.stopped) throw new PluginError('WORKER_STOPPED', 'Godot preview worker stopped while starting.')
    // Tear down through `doStop`, never `stop()`: `stop()` waits for the
    // in-flight start to settle, and the in-flight start is this function.
    // Going through it deadlocked here — the timeout could never be raised,
    // the tab kept a spinner forever, and every later stop (including the one
    // `dispose()` awaits) inherited the promise that never settles.
    this.retired = true
    await this.doStop()
    throw new PluginError('WORKER_START_TIMEOUT', 'Godot preview worker did not become ready.', [...this.logs, String(lastError ?? '')].filter(Boolean))
  }

  private async launchMacApplication(appBundle: string, godotArguments: string[]): Promise<void> {
    await new Promise<void>((resolve, reject) => {
      const launcher = spawn('/usr/bin/open', macOpenArguments(appBundle, godotArguments), {
        cwd: this.projectRoot,
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      })
      let output = ''
      launcher.stdout.on('data', (chunk) => { output += chunk.toString() })
      launcher.stderr.on('data', (chunk) => { output += chunk.toString() })
      launcher.once('error', (error) => reject(new PluginError('WORKER_START_FAILED', error.message)))
      launcher.once('exit', (code, signal) => {
        if (code === 0) resolve()
        else reject(new PluginError('WORKER_START_FAILED', `macOS could not launch the hidden Godot worker (${code ?? signal ?? 'unknown'}).`, output.trim() ? [output.trim()] : undefined))
      })
    })
  }

  private connect(port: number): Promise<net.Socket> {
    return new Promise((resolve, reject) => {
      const socket = net.createConnection({ port, host: '127.0.0.1' })
      socket.once('connect', () => resolve(socket))
      socket.once('error', reject)
    })
  }

  private rememberLog(value: string): void {
    this.logs.push(...value.split(/\r?\n/).filter(Boolean))
    this.logs = this.logs.slice(-30)
  }

  private handleData(value: string): void {
    this.buffer += value
    for (;;) {
      const index = this.buffer.indexOf('\n')
      if (index < 0) return
      const line = this.buffer.slice(0, index)
      this.buffer = this.buffer.slice(index + 1)
      if (!line.trim()) continue
      let response: WorkerResponse
      try { response = JSON.parse(line) as WorkerResponse } catch { continue }
      const pending = this.pending.get(response.id)
      if (!pending) continue
      clearTimeout(pending.timer)
      this.pending.delete(response.id)
      if (response.ok && response.value) pending.resolve(response.value)
      else pending.reject(new PluginError(response.error?.code ?? 'WORKER_RENDER_FAILED', response.error?.message ?? 'Godot failed to render the scene.', response.error?.issues))
    }
  }

  private handleExit(code: number | null, signal: NodeJS.Signals | null): void {
    if (!this.stopped) this.rejectAll(new PluginError('WORKER_CRASHED', `Godot preview worker exited (${code ?? signal ?? 'unknown'}).`, this.logs))
  }

  private rejectAll(error: Error): void {
    for (const pending of this.pending.values()) {
      clearTimeout(pending.timer)
      pending.reject(error)
    }
    this.pending.clear()
  }

  /**
   * The Godot worker handles one render at a time, so requests are serialized
   * host-side instead of surfacing WORKER_BUSY. Cancellation releases the
   * caller immediately but keeps the worker alive: an in-flight render simply
   * has its response discarded, which is far cheaper than restarting Godot.
   * Only a timeout (hung engine) forces a worker restart.
   */
  async render(request: WorkerRenderRequest, signal?: AbortSignal, timeoutMs = 30_000): Promise<WorkerValue> {
    return new Promise((resolve, reject) => {
      let settled = false
      const settleResolve = (value: WorkerValue) => { if (!settled) { settled = true; resolve(value) } }
      const settleReject = (error: unknown) => { if (!settled) { settled = true; reject(error) } }
      const abort = () => settleReject(new PluginError('REQUEST_CANCELLED', 'Godot preview was cancelled.'))
      if (signal?.aborted) return abort()
      signal?.addEventListener('abort', abort, { once: true })
      this.tail = this.tail.then(async () => {
        try {
          if (settled) return
          settleResolve(await this.performRender(request, timeoutMs))
        } catch (error) {
          settleReject(error)
        } finally {
          signal?.removeEventListener('abort', abort)
        }
      })
    })
  }

  private async performRender(request: WorkerRenderRequest, timeoutMs: number): Promise<WorkerValue> {
    await this.start()
    if (!this.socket || this.socket.destroyed) throw new PluginError('WORKER_DISCONNECTED', 'Godot preview worker is unavailable.')
    const id = `${process.pid}-${Date.now()}-${++this.counter}`
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id)
        reject(new PluginError('WORKER_TIMEOUT', 'Godot preview timed out. The worker will restart for the next request.', this.logs))
        void this.stop()
      }, timeoutMs)
      this.pending.set(id, { resolve, reject, timer })
      this.socket!.write(`${JSON.stringify({ id, action: 'render', ...request })}\n`, (error) => {
        if (error) {
          clearTimeout(timer)
          this.pending.delete(id)
          reject(error)
        }
      })
    })
  }

  async stop(): Promise<void> {
    // Serialize with any in-flight start, and with other stops: the teardown
    // below waits on process signals, and a second caller racing through it
    // would clear records the first still needs.
    this.stopped = true
    this.retired = true
    const pending = this.startPromise?.catch(() => undefined)
    this.stopPromise ??= (async () => {
      if (pending) await pending
      await this.doStop()
    })().finally(() => { this.stopPromise = undefined })
    return this.stopPromise
  }

  private async doStop(): Promise<void> {
    this.stopped = true
    const focusBeforeStop = this.macLaunch ? await macFrontApplication() : undefined
    if (this.macLaunch && this.socket && !this.socket.destroyed) {
      this.socket.end(`${JSON.stringify({ id: `stop-${process.pid}-${Date.now()}`, action: 'shutdown' })}\n`)
    } else this.socket?.destroy()
    this.socket = undefined
    this.rejectAll(new PluginError('WORKER_STOPPED', 'Godot preview worker stopped.'))
    if (this.macLaunch) {
      const launch = this.macLaunch
      const pid = launch.pid ?? await macWorkerPid(launch.port, launch.token)
      if (pid && processExists(pid)) {
        await delay(300)
        if (processExists(pid)) signalProcess(pid, 'SIGTERM')
        await delay(1_500)
        if (processExists(pid)) signalProcess(pid, 'SIGKILL')
      }
      const restoreTarget = focusBeforeStop?.bundlePath !== launch.appBundle ? focusBeforeStop : launch.previousFront
      await restoreMacFocus(restoreTarget, launch.appBundle, pid)
      this.macLaunch = undefined
    }
    if (this.child && this.child.exitCode === null) {
      this.child.kill('SIGTERM')
      await Promise.race([
        new Promise<void>((resolve) => this.child!.once('exit', () => resolve())),
        delay(1_500).then(() => { if (this.child?.exitCode === null) this.child.kill('SIGKILL') }),
      ])
    }
    this.child = undefined
  }

  /**
   * Synchronous best-effort termination for Node's `exit` event. DSH can exit
   * before Cordis awaits the plugin disposer, so the normal JSON shutdown path
   * is not always available. Never perform focus restoration here: the host is
   * already terminating and must not spawn more asynchronous work.
   */
  stopImmediately(): void {
    this.stopped = true
    this.retired = true
    this.socket?.destroy()
    this.socket = undefined
    this.rejectAll(new PluginError('WORKER_STOPPED', 'Godot preview worker stopped because the host is exiting.'))

    if (this.macLaunch) {
      const pid = this.macLaunch.pid ?? macWorkerPidSync(this.macLaunch.port, this.macLaunch.token)
      if (pid && processExists(pid)) signalProcess(pid, 'SIGTERM')
      this.macLaunch = undefined
    }

    if (this.child && this.child.exitCode === null) this.child.kill('SIGTERM')
    this.child = undefined
  }
}
