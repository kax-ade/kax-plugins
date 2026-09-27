import { describe, expect, it } from 'vitest'

import { macOpenArguments, parseMacFrontApplication } from '../../src/host/worker-client.js'

describe('macOS Godot worker launch', () => {
  it('starts a new hidden background app instance and forwards worker arguments', () => {
    expect(macOpenArguments('/Applications/Godot.app', ['--path', '/tmp/mirror'])).toEqual([
      '-n',
      '-g',
      '-j',
      '-a',
      '/Applications/Godot.app',
      '--args',
      '--path',
      '/tmp/mirror',
    ])
  })

  it('parses the front application without requiring Accessibility automation', () => {
    expect(parseMacFrontApplication(
      'ASN:0x0-0x14ab4aa:',
      '"LSBundlePath"="/Applications/Google Chrome.app"\n"pid"=28499',
    )).toEqual({
      asn: 'ASN:0x0-0x14ab4aa:',
      bundlePath: '/Applications/Google Chrome.app',
      pid: 28499,
    })
    expect(parseMacFrontApplication('not-an-asn', '"pid"=2')).toBeUndefined()
  })
})
