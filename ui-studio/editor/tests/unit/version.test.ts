import { readFile } from 'node:fs/promises'
import { describe, expect, it } from 'vitest'

import { PLUGIN_VERSION } from '../../src/shared/types.js'

describe('plugin version', () => {
  it('matches package.json so patches and status report the shipped version', async () => {
    const manifest = JSON.parse(await readFile('package.json', 'utf8')) as { version: string }
    expect(PLUGIN_VERSION).toBe(manifest.version)
  })
})
