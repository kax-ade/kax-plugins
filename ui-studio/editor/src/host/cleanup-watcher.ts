import { spawn, type ChildProcess } from 'node:child_process'
import path from 'node:path'

/**
 * A tiny detached Node process owns no project data and only watches the Host
 * IPC lease. Stock `dsh web` can terminate its Host subprocess without
 * delivering Node lifecycle events to plugins; when that happens the IPC pipe
 * closes and this process removes the plugin-owned temporary mirror.
 */
export const CLEANUP_WATCHER_SOURCE = String.raw`
const fs = require('node:fs')
const path = require('node:path')
const os = require('node:os')
const target = process.argv[1]
const userData = process.argv[2]
const dataRoot = process.platform === 'darwin' ? path.join(os.homedir(), 'Library', 'Application Support')
  : process.platform === 'win32' ? process.env.APPDATA || path.join(os.homedir(), 'AppData', 'Roaming')
  : process.env.XDG_DATA_HOME || path.join(os.homedir(), '.local', 'share')
// Both halves matter: this process removes a tree recursively, so it confirms
// the target is one of the plugin's own roots directly inside the temp dir.
const safe = typeof target === 'string'
  && path.basename(target).startsWith('ui-studio-')
  && path.dirname(target) === os.tmpdir()
if (!safe || (userData && (path.dirname(userData) !== dataRoot || !/^ui-studio-capture-[a-f0-9-]+$/.test(path.basename(userData))))) process.exit(2)
const children = new Set()

let cancelled = false
// Budget the retries from when removal is actually attempted, not from spawn.
// Computing it at startup meant a session older than 15 s got zero retries and
// stranded a whole-project mirror the moment anything was still writing.
let deadline = 0

function removeTarget() {
  if (cancelled) return process.exit(0)
  if (deadline === 0) deadline = Date.now() + 15000
  try {
    fs.rmSync(target, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 })
    if (userData) fs.rmSync(userData, { recursive: true, force: true, maxRetries: 20, retryDelay: 100 })
  } catch {}
  if (!fs.existsSync(target) && (!userData || !fs.existsSync(userData))) return process.exit(0)
  if (Date.now() >= deadline) return process.exit(1)
  setTimeout(removeTarget, 100)
}

process.on('message', (message) => {
  if (message && Number.isSafeInteger(message.pid) && message.pid > 0) {
    if (message.action === 'watch-process') children.add(message.pid)
    if (message.action === 'forget-process') children.delete(message.pid)
  }
  if (message && message.action === 'cancel') {
    cancelled = true
    process.exit(0)
  }
})
process.once('disconnect', () => {
  for (const pid of children) {
    try {
      if (process.platform === 'win32') require('node:child_process').spawnSync('taskkill', ['/pid', String(pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true, timeout: 3000 })
      else process.kill(-pid, 'SIGKILL')
    } catch {}
  }
  removeTarget()
})
if (process.connected) {
  setInterval(() => {}, 60000)
  process.send({ action: 'ready' })
} else removeTarget()
`

export function startCleanupWatcher(temporaryRoot: string, userData?: string): ChildProcess {
  if (!path.basename(temporaryRoot).startsWith('ui-studio-')) {
    throw new Error('Refusing to watch a non-plugin temporary directory.')
  }
  const watcher = spawn(process.execPath, ['-e', CLEANUP_WATCHER_SOURCE, temporaryRoot, ...(userData ? [userData] : [])], {
    detached: true,
    stdio: ['ignore', 'ignore', 'ignore', 'ipc'],
    windowsHide: true,
  })
  // A missing watcher must not crash the Host through an unhandled child
  // `error` event. Integration tests exercise the successful lease path.
  watcher.once('error', () => {})
  watcher.unref()
  watcher.channel?.unref()
  return watcher
}

export function cancelCleanupWatcher(watcher: ChildProcess | undefined): void {
  if (!watcher) return
  if (!watcher.connected) {
    if (watcher.exitCode === null && watcher.signalCode === null) watcher.kill('SIGTERM')
    return
  }
  watcher.send({ action: 'cancel' }, () => {
    if (watcher.connected) watcher.disconnect()
  })
}
