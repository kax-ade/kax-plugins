import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { createRequire } from 'node:module'
import os from 'node:os'
import path from 'node:path'
import vm from 'node:vm'

const root = process.cwd()
const temporary = await mkdtemp(path.join(os.tmpdir(), 'ui-studio-e2e-'))
const dshHome = path.join(temporary, 'dsh-home')
const pnpm = process.platform === 'win32' ? 'pnpm.cmd' : 'pnpm'
const npm = process.platform === 'win32' ? 'npm.cmd' : 'npm'
const dshArguments = ['dlx', '@deepseek-ai/dsh@0.1.1-rc.2']

function run(executable, args, options = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(executable, args, { cwd: root, env: { ...process.env, DSH_HOME: dshHome }, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true, ...options })
    let stdout = ''
    let stderr = ''
    child.stdout?.on('data', (chunk) => { stdout += chunk })
    child.stderr?.on('data', (chunk) => { stderr += chunk })
    child.once('error', reject)
    child.once('exit', (code) => code === 0 ? resolve({ stdout, stderr }) : reject(new Error(`${executable} ${args.join(' ')} failed (${code})\n${stdout}\n${stderr}`)))
  })
}

async function waitForServer(child) {
  return new Promise((resolve, reject) => {
    let output = ''
    const timeout = setTimeout(() => reject(new Error(`Timed out waiting for dsh web.\n${output}`)), 30_000)
    const consume = (chunk) => {
      output += chunk.toString()
      const url = output.match(/dsh web:\s+(http:\/\/[^\s]+)/)?.[1]
      if (url) {
        clearTimeout(timeout)
        resolve(url)
      }
    }
    child.stdout.on('data', consume)
    child.stderr.on('data', consume)
    child.once('error', (error) => { clearTimeout(timeout); reject(error) })
    child.once('exit', (code) => { clearTimeout(timeout); reject(new Error(`dsh web exited before readiness (${code}).\n${output}`)) })
  })
}

let web
try {
  // The real publish path, `prepack` included: packing with --ignore-scripts
  // skipped the build and, on a clean checkout where `lib/` does not exist
  // yet, would have produced an archive with no code in it.
  const packed = await run(npm, ['pack', '--pack-destination', temporary])
  const archiveName = packed.stdout.trim().split(/\r?\n/).at(-1)
  assert.ok(archiveName?.endsWith('.tgz'), 'npm pack did not produce an archive')
  const archive = path.join(temporary, archiveName)
  await run(pnpm, [...dshArguments, 'plugin', '--profile', 'web', 'add', archive])
  const config = await run(pnpm, [...dshArguments, '--profile', 'web', '--dump-config'])
  assert.match(config.stdout, /id: ui-studio\s+name: ui-studio/)

  web = spawn(pnpm, [...dshArguments, '--profile', 'web', '--no-open', '--port', '0'], {
    cwd: root,
    env: { ...process.env, DSH_HOME: dshHome },
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  })
  const url = await waitForServer(web)
  const html = await (await fetch(url)).text()
  assert.match(html, /"id":"ui-studio"/)
  const clientPath = html.match(/"id":"ui-studio","url":"([^"]+)"/)?.[1]?.replaceAll('\\u0026', '&')
  assert.ok(clientPath, 'plugin client entry missing from DSH boot manifest')
  const client = await (await fetch(new URL(clientPath, url))).text()
  assert.match(client, /^window\.__ModuleLoader__\.load\(\{ id: "ui-studio"/)
  let loadedModule
  vm.runInNewContext(client, {
    window: { __ModuleLoader__: { load: (value) => { loadedModule = value } } },
  })
  assert.equal(loadedModule?.id, 'ui-studio')
  const clientModule = loadedModule.factory(createRequire(import.meta.url))
  assert.deepEqual(Array.from(clientModule.inject), ['slots', 'connection', 'sessions', 'workspaces'])

  const registered = []
  const sessionScope = { get: (name) => name === 'conversation' ? { input: { for: () => ({}) }, send: async () => undefined } : undefined }
  const clientContext = {
    get: (name) => name === 'connection' ? { rpc: { call() {} } } : undefined,
    sessions: { scope: () => sessionScope, open() {} },
    workspaces: { connectWorkspace: async () => 'session-e2e' },
    slots: {
      inject: (name, callback) => {
        assert.ok(['conversation.view', 'sidebar.footer.action', 'shell.overlay'].includes(name))
        callback()
      },
      register: (config, component) => {
        const entry = { config, component }
        registered.push(entry)
        return entry
      },
    },
  }
  clientModule.apply(clientContext)
  const registeredView = registered.find(entry => entry.config.id === 'ui-studio')
  assert.equal(registeredView?.config.id, 'ui-studio')
  assert.equal(registeredView?.config.label, 'UI Studio')
  assert.equal(typeof registeredView?.component, 'function')
  assert.equal(typeof registeredView?.config.inject('session-e2e').call, 'function')
  assert.ok(registered.some(entry => entry.config.id === 'ui-studio-project'))
  assert.ok(registered.some(entry => entry.config.id === 'ui-studio-project-page'))
  assert.equal((await readFile(path.join(dshHome, 'profiles/web/node_modules/ui-studio/godot/worker.gd'), 'utf8')).includes('ResourceLoader.load'), true)
  console.log(`DSH install/client registration E2E passed at ${url}`)
} finally {
  if (web && web.exitCode === null) {
    web.kill('SIGTERM')
    await Promise.race([new Promise((resolve) => web.once('exit', resolve)), new Promise((resolve) => setTimeout(resolve, 2_000))])
    if (web.exitCode === null) web.kill('SIGKILL')
  }
  await rm(temporary, { recursive: true, force: true })
}
