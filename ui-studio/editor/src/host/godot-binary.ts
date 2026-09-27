import { constants as fsConstants } from 'node:fs'
import { access } from 'node:fs/promises'
import path from 'node:path'
import { spawn } from 'node:child_process'

import { PluginError } from './errors.js'

export interface GodotBinary {
  path: string
  version: string
}

async function isExecutable(value: string): Promise<boolean> {
  try {
    await access(value, process.platform === 'win32' ? fsConstants.F_OK : fsConstants.X_OK)
    return true
  } catch {
    return false
  }
}

function pathCandidates(name: string): string[] {
  if (path.isAbsolute(name) || name.includes(path.sep)) return [name]
  const directories = (process.env.PATH ?? '').split(path.delimiter).filter(Boolean)
  const extensions = process.platform === 'win32' ? ['', '.exe', '.cmd', '.bat'] : ['']
  return directories.flatMap((directory) => extensions.map((extension) => path.join(directory, `${name}${extension}`)))
}

function platformCandidates(): string[] {
  if (process.platform === 'darwin') return ['/Applications/Godot.app/Contents/MacOS/Godot', '/Applications/Godot_mono.app/Contents/MacOS/Godot']
  if (process.platform === 'win32') return [
    'C:\\Program Files\\Godot\\Godot.exe',
    'C:\\Program Files\\Godot Engine\\Godot.exe',
  ]
  return ['/usr/local/bin/godot4', '/usr/bin/godot4', '/usr/local/bin/godot', '/usr/bin/godot']
}

async function readVersion(executable: string): Promise<string | undefined> {
  return new Promise((resolve) => {
    const child = spawn(executable, ['--headless', '--version'], { stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true })
    let output = ''
    const timer = setTimeout(() => child.kill('SIGKILL'), 5_000)
    child.stdout.on('data', (chunk) => { output += chunk.toString() })
    child.stderr.on('data', (chunk) => { output += chunk.toString() })
    child.once('error', () => { clearTimeout(timer); resolve(undefined) })
    child.once('exit', (code) => {
      clearTimeout(timer)
      resolve(code === 0 ? output.trim().split(/\r?\n/)[0] : undefined)
    })
  })
}

export async function discoverGodot(configuredPath?: string): Promise<GodotBinary> {
  const requested = [configuredPath, process.env.GODOT_BIN, 'godot', 'godot4'].filter((value): value is string => Boolean(value))
  const candidates = [...new Set([...requested.flatMap(pathCandidates), ...platformCandidates()])]
  const wrongVersions: string[] = []
  for (const candidate of candidates) {
    if (!(await isExecutable(candidate))) continue
    const version = await readVersion(candidate)
    if (!version) continue
    if (/^4(?:\.|$)/.test(version)) return { path: candidate, version }
    wrongVersions.push(`${candidate}: ${version}`)
  }
  if (wrongVersions.length > 0) throw new PluginError('GODOT_VERSION_UNSUPPORTED', 'Godot was found, but this plugin requires Godot 4.x.', wrongVersions)
  throw new PluginError('GODOT_NOT_FOUND', 'Godot 4 was not found. Configure godotPath or set GODOT_BIN.')
}

export async function findXvfbRun(): Promise<string | undefined> {
  if (process.platform !== 'linux' || process.env.DISPLAY) return undefined
  for (const candidate of pathCandidates('xvfb-run')) if (await isExecutable(candidate)) return candidate
  return undefined
}
