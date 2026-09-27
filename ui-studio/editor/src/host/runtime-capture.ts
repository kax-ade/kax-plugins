import { spawn, spawnSync, type ChildProcess } from 'node:child_process'
import { existsSync } from 'node:fs'
import { cp, copyFile, lstat, mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { randomUUID } from 'node:crypto'
import os from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

import type { ViewportSpec } from '../shared/types.js'
import { PluginError } from './errors.js'
import { assertRealPathInside, replaceDirectoryAtomically, sha256 } from './fs.js'
import { findXvfbRun, type GodotBinary } from './godot-binary.js'
import { resolveScene, SKIPPED_DIRECTORIES, type DiscoveredProject } from './projects.js'
import { cancelCleanupWatcher, startCleanupWatcher } from './cleanup-watcher.js'

/** Change a project setting in its section, including projects without that section. */
export function setProjectSetting(source: string, section: string, key: string, value: string): string {
  const lines = source.replaceAll('\r\n', '\n').split('\n')
  const start = lines.indexOf(`[${section}]`)
  if (start < 0) return `${source}\n[${section}]\n${key}=${value}\n`
  let end = start + 1
  while (end < lines.length && !/^\[/.test(lines[end])) end += 1
  const index = lines.findIndex((line, index) => index > start && index < end && line.split('=')[0].trim() === key)
  lines.splice(index < 0 ? end : index, index < 0 ? 0 : 1, `${key}=${value}`)
  return lines.join('\n')
}

async function run(binary: string, args: string[], signal: AbortSignal, timeout: number, watcher: ChildProcess): Promise<void> {
  signal.throwIfAborted()
  await new Promise<void>((resolve, reject) => {
    const child = spawn(binary, args, { stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true, detached: process.platform !== 'win32' })
    const track = (action: string) => { if (watcher.connected) { try { watcher.send({ action, pid: child.pid }, () => {}) } catch {} } }
    track('watch-process')
    let output = ''
    let failure: Error | undefined
    const kill = () => {
      // A launcher may exit while its descendants still hold our output pipes.
      if (!child.pid) return
      if (process.platform === 'win32') spawnSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore', timeout: 3000 })
      else { try { process.kill(-child.pid, 'SIGKILL') } catch { child.kill('SIGKILL') } }
    }
    const stop = (problem: Error) => { failure = problem; kill() }
    process.once('exit', kill)
    const abort = () => stop(new PluginError('REQUEST_CANCELLED', 'Runtime capture was cancelled.'))
    const timer = setTimeout(() => stop(new PluginError('CAPTURE_TIMEOUT', args.includes('--import') ? 'Godot did not finish importing the game assets in time.' : 'The game did not finish capturing in time. Try a shorter capture delay or a smaller scene.', [output])), timeout)
    const collect = (chunk: Buffer) => { output = (output + chunk.toString()).slice(-12_000) }
    child.stdout.on('data', collect); child.stderr.on('data', collect)
    signal.addEventListener('abort', abort, { once: true })
    child.once('error', error => { failure = error })
    child.once('close', code => {
      track('forget-process')
      clearTimeout(timer); signal.removeEventListener('abort', abort); process.removeListener('exit', kill)
      if (failure) reject(failure)
      else if (code !== 0) reject(new PluginError('CAPTURE_FAILED', 'Godot could not capture this game.', [output]))
      else resolve()
    })
    if (signal.aborted) abort()
  })
}

/** Explicit opt-in only. This executes trusted project code, NOT the script-free preview. */
export async function captureRuntime(project: DiscoveredProject, binary: GodotBinary, input: {
  scenePath: unknown; allowScripts: unknown; delaySeconds: unknown; viewport: ViewportSpec
}, signal: AbortSignal, progress: (phase: string) => void = () => undefined): Promise<{ scenePath: string; sourceScene: string; nativeNodes: number }> {
  if (input.allowScripts !== true) throw new PluginError('CAPTURE_TRUST_REQUIRED', 'Runtime capture runs this game’s scripts. Enable the trust checkbox to continue.')
  const sourceScene = await resolveScene(project, input.scenePath)
  const delaySeconds = input.delaySeconds === undefined ? 3 : Number(input.delaySeconds)
  if (!Number.isFinite(delaySeconds) || delaySeconds < 1 || delaySeconds > 15) throw new PluginError('CAPTURE_DELAY_INVALID', 'Capture delay must be between 1 and 15 seconds.')
  const id = randomUUID()
  const scratch = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-capture-'))
  const copy = path.join(scratch, 'project')
  // https://docs.godotengine.org/en/stable/tutorials/io/data_paths.html
  // A unique native user directory keeps existing game saves out of capture.
  const dataRoot = process.platform === 'darwin' ? path.join(os.homedir(), 'Library', 'Application Support')
    : process.platform === 'win32' ? process.env.APPDATA ?? path.join(os.homedir(), 'AppData', 'Roaming')
    : process.env.XDG_DATA_HOME ?? path.join(os.homedir(), '.local', 'share')
  const userDataName = `ui-studio-capture-${id}`
  const userData = path.join(dataRoot, userDataName)
  const watcher = startCleanupWatcher(scratch, userData)
  const captureRelative = `.ui-studio/captures/${id}`
  const generated = path.join(copy, ...captureRelative.split('/'))
  const sourceFingerprint: Array<{ path: string; sha256: string }> = []
  const skipped = new Set([...SKIPPED_DIRECTORIES, 'artifacts', 'screenshots', 'exports'])
  try {
    async function copyDirectory(from: string, to: string): Promise<void> {
      signal.throwIfAborted()
      await mkdir(to, { recursive: true })
      for (const entry of await readdir(from, { withFileTypes: true })) {
        signal.throwIfAborted()
        if (entry.isSymbolicLink() || ['.git', '.godot', '.ui-studio', 'node_modules', '.cache'].includes(entry.name)
          || (from === project.root && (skipped.has(entry.name) || entry.name === 'override.cfg'))) continue
        const source = path.join(from, entry.name), target = path.join(to, entry.name)
        if (entry.isDirectory()) await copyDirectory(source, target)
        else if (entry.isFile() && !/\.(?:pck|zip|dmg|exe|dll|dylib|so|gdextension)$/i.test(entry.name)) {
          await copyFile(source, target)
          if (!entry.name.endsWith('.import')) sourceFingerprint.push({ path: path.relative(project.root, source).split(path.sep).join('/'), sha256: sha256(await readFile(target)) })
        }
      }
    }
    progress('Copying the game into a temporary project')
    await copyDirectory(project.root, copy)
    await mkdir(generated, { recursive: true })
    let settings = await readFile(path.join(copy, 'project.godot'), 'utf8')
    // Feature-tag settings override their base keys. Remove both those and
    // alternate override files before ANY autoload or project script can run.
    settings = settings.split('\n').filter(line => !/^\s*(?:config\/(?:use_custom_user_dir|custom_user_dir_name|project_settings_override)|window\/size\/(?:mode|no_focus))(?:\.[^=\s]+)?\s*=/.test(line)).join('\n')
    for (const [section, key, value] of [
      ['application', 'config/use_custom_user_dir', 'true'],
      ['application', 'config/custom_user_dir_name', JSON.stringify(userDataName)],
      ['application', 'run/main_scene', JSON.stringify(`res://${sourceScene.path}`)],
      ['autoload', 'UIStudioCapture', '"*res://ui_studio_capture.gd"'],
      ['editor_plugins', 'enabled', 'PackedStringArray()'],
      ['display', 'window/size/viewport_width', String(input.viewport.width)],
      ['display', 'window/size/viewport_height', String(input.viewport.height)],
      ['display', 'window/size/window_width_override', String(input.viewport.width)],
      ['display', 'window/size/window_height_override', String(input.viewport.height)],
      ['display', 'window/size/no_focus', 'true'],
      ['display', 'window/size/mode', '1'],
      ['rendering', 'renderer/rendering_method', '"gl_compatibility"'],
    ]) settings = setProjectSetting(settings, section, key, value)
    await writeFile(path.join(copy, 'project.godot'), settings)
    const built = fileURLToPath(new URL('../godot/capture.gd', import.meta.url))
    const script = existsSync(built) ? built : fileURLToPath(new URL('../../godot/capture.gd', import.meta.url))
    await copyFile(script, path.join(copy, 'ui_studio_capture.gd'))
    await writeFile(path.join(copy, 'ui_studio_capture.json'), JSON.stringify({ directory: captureRelative, delaySeconds, sourceScene: sourceScene.path, userData }))
    progress('Importing game assets')
    await run(binary.path, ['--headless', '--path', copy, '--editor', '--import', '--recovery-mode'], signal, 60_000, watcher)
    const args = ['--path', copy, '--audio-driver', 'Dummy', '--rendering-method', 'gl_compatibility', '--single-window']
    const xvfb = await findXvfbRun()
    progress(`Running the game; capturing after ${delaySeconds} seconds`)
    await run(xvfb ?? binary.path, xvfb ? ['-a', binary.path, ...args] : args, signal, Math.ceil(delaySeconds * 1000) + 25_000, watcher)
    const result = JSON.parse(await readFile(path.join(generated, 'capture.json'), 'utf8')) as { nativeNodes: number; userData: string }
    if (!Number.isInteger(result.nativeNodes) || result.nativeNodes < 0 || path.resolve(result.userData) !== path.resolve(userData)) throw new PluginError('CAPTURE_FAILED', 'The game did not produce a valid isolated layout capture.')
    // Refuse redirected output locations even though the selected game is trusted.
    await assertRealPathInside(copy, generated)
    for (const name of ['scene.tscn', 'background.png', 'capture.json']) {
      if (!(await lstat(path.join(generated, name))).isFile()) throw new PluginError('CAPTURE_FAILED', 'The capture output is incomplete.')
    }
    const destination = path.join(project.root, ...captureRelative.split('/'))
    await mkdir(path.dirname(destination), { recursive: true })
    await assertRealPathInside(project.root, path.dirname(destination))
    signal.throwIfAborted()
    await writeFile(path.join(generated, 'capture.json'), JSON.stringify({ ...result, sourceScene: sourceScene.path, sourceFingerprint }, null, 2))
    // Stage beside the destination so projects on another filesystem work too.
    await replaceDirectoryAtomically(destination, temporary => cp(generated, temporary, { recursive: true }))
    return { scenePath: `${captureRelative}/scene.tscn`, sourceScene: sourceScene.path, nativeNodes: result.nativeNodes }
  } finally {
    await rm(scratch, { recursive: true, force: true, maxRetries: 5 })
    await rm(userData, { recursive: true, force: true, maxRetries: 5 })
    cancelCleanupWatcher(watcher)
  }
}
