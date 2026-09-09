import { createHash, randomBytes } from 'node:crypto'
import { mkdir, open, readFile, realpath, rename, rm, stat, writeFile } from 'node:fs/promises'
import path from 'node:path'

import { PluginError } from './errors.js'

export function sha256(value: string | Buffer): string {
  return createHash('sha256').update(value).digest('hex')
}

export function portablePath(value: string): string {
  return value.split(path.sep).join('/')
}

export function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
}

export function isPathInside(parent: string, candidate: string): boolean {
  const relative = path.relative(parent, candidate)
  return relative === '' || (!relative.startsWith(`..${path.sep}`) && relative !== '..' && !path.isAbsolute(relative))
}

export async function assertRealPathInside(parent: string, candidate: string): Promise<string> {
  const [realParent, realCandidate] = await Promise.all([realpath(parent), realpath(candidate)])
  if (!isPathInside(realParent, realCandidate)) {
    throw new PluginError('PATH_OUTSIDE_WORKSPACE', 'Resolved path is outside the active session workspace.')
  }
  return realCandidate
}

export function safeRelativePath(value: unknown, extension?: string): string {
  if (typeof value !== 'string' || value.length === 0 || value.includes('\0')) {
    throw new PluginError('INVALID_PATH', 'A non-empty relative path is required.')
  }
  const normalized = path.posix.normalize(value.replaceAll('\\', '/'))
  if (normalized === '..' || normalized.startsWith('../') || normalized.startsWith('/') || path.win32.isAbsolute(value)) {
    throw new PluginError('PATH_OUTSIDE_PROJECT', 'Only paths inside the selected project are allowed.')
  }
  if (extension && path.posix.extname(normalized).toLowerCase() !== extension) {
    throw new PluginError('UNSUPPORTED_SCENE', `Expected a ${extension} file.`)
  }
  return normalized
}

/**
 * Scratch names must be unique per call, not per millisecond: two writes from
 * the same process in the same tick would otherwise share a directory and
 * corrupt each other.
 */
function scratchSuffix(): string {
  return `${process.pid}.${randomBytes(6).toString('hex')}`
}

export async function atomicWriteFile(filePath: string, data: string | Buffer): Promise<void> {
  await mkdir(path.dirname(filePath), { recursive: true })
  const temporary = `${filePath}.${scratchSuffix()}.tmp`
  const handle = await open(temporary, 'wx')
  try {
    await handle.writeFile(data)
    await handle.sync()
  } finally {
    await handle.close()
  }
  await rename(temporary, filePath)
}

export async function atomicWriteJson(filePath: string, value: unknown): Promise<void> {
  await atomicWriteFile(filePath, `${JSON.stringify(value, null, 2)}\n`)
}

export async function readJsonIfExists<T>(filePath: string): Promise<T | undefined> {
  try {
    return JSON.parse(await readFile(filePath, 'utf8')) as T
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return undefined
    throw error
  }
}

export async function replaceDirectoryAtomically(target: string, populate: (directory: string) => Promise<void>): Promise<void> {
  await mkdir(path.dirname(target), { recursive: true })
  const temporary = `${target}.${scratchSuffix()}.tmp`
  await rm(temporary, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 })
  await mkdir(temporary, { recursive: true })
  try {
    await populate(temporary)
    const backup = `${target}.${scratchSuffix()}.previous`
    let existed = false
    try {
      await stat(target)
      existed = true
      await rename(target, backup)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') throw error
    }
    try {
      await rename(temporary, target)
      if (existed) await rm(backup, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 })
    } catch (error) {
      if (existed) await rename(backup, target)
      throw error
    }
  } catch (error) {
    await rm(temporary, { recursive: true, force: true, maxRetries: 20, retryDelay: 50 })
    throw error
  }
}
