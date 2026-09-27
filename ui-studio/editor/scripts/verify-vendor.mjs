// Check the actual shipped dependency against a fresh source build.
import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { pathToFileURL } from 'node:url'

const require = createRequire(new URL('../../package.json', import.meta.url))
const shipped = pathToFileURL(require.resolve('ui-studio/package.json'))
for (const file of ['lib/index.js', 'lib/client.js', 'godot/worker.gd', 'godot/capture.gd']) {
  const built = await readFile(new URL(`../${file}`, import.meta.url))
  const packaged = await readFile(new URL(file, shipped))
  assert.ok(built.equals(packaged), `Vendored ${file} differs from editor source. Repack and update pnpm-lock.yaml.`)
}
console.log('UI Studio vendored runtime matches editor source.')
