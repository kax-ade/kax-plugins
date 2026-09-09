import { cp, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterAll, beforeAll, describe, expect, it } from 'vitest'
import { PNG } from 'pngjs'

import { exportDesign } from '../../src/host/exporter.js'
import { apply } from '../../src/host/plugin.js'
import { discoverGodot } from '../../src/host/godot-binary.js'
import { discoverProjects, type DiscoveredProject } from '../../src/host/projects.js'
import { RenderService } from '../../src/host/render-service.js'
import { appendOperation, createPatch } from '../../src/shared/operations.js'
import type { ExportResult, GodotLayoutPatchV1, LayoutOperation, ProjectLayoutRecordV1, RpcResult, SceneNodeSnapshot } from '../../src/shared/types.js'

/**
 * The invariant this plugin exists to uphold: an agent that implements the
 * exported package must reproduce the design exactly.
 *
 * Every defect that reached a release gate was a version of the same failure —
 * the package described something the render did not, or told the agent to
 * write a value a `.tscn` does not store. Reviewing the generator by eye kept
 * missing them because the generator always *looked* right. So this test does
 * what a receiving agent does: it reads only the `Target state` table out of
 * `agent-instructions.md`, writes those assignments into a copy of the scene,
 * re-renders, and requires the result to be pixel-identical to `after.png`.
 *
 * A new export field, a new operation kind or a new property is covered the
 * moment a case is added here; nothing has to remember to re-audit the prose.
 */
const fixtureRoot = path.resolve('fixtures/godot-project')
const godotAvailable = await discoverGodot().then(() => true, () => false)
const viewport = { width: 640, height: 360 }

let workspace: string
let projectRoot: string
let project: DiscoveredProject
let service: RenderService | undefined
const originalDshHome = process.env.DSH_HOME

beforeAll(async () => {
  workspace = await mkdtemp(path.join(os.tmpdir(), 'gdu-reproduces-'))
  projectRoot = path.join(workspace, 'project')
  process.env.DSH_HOME = path.join(workspace, 'dsh-home')
  await cp(fixtureRoot, projectRoot, { recursive: true })
  await rm(path.join(projectRoot, '.ui-studio'), { recursive: true, force: true })
  project = (await discoverProjects(projectRoot))[0]
  service = new RenderService(await discoverGodot(), 45_000)
}, 120_000)

afterAll(async () => {
  await service?.dispose()
  if (originalDshHome === undefined) delete process.env.DSH_HOME; else process.env.DSH_HOME = originalDshHome
  if (workspace) await rm(workspace, { recursive: true, force: true })
})

interface SceneBlock {
  header: string
  lines: string[]
}

/** Minimal `.tscn` block model — enough to apply what the instructions describe. */
function parseScene(source: string): SceneBlock[] {
  const blocks: SceneBlock[] = []
  let current: SceneBlock = { header: '', lines: [] }
  for (const line of source.replaceAll('\r\n', '\n').split('\n')) {
    if (line.startsWith('[') && line.endsWith(']')) {
      blocks.push(current)
      current = { header: line, lines: [] }
    } else current.lines.push(line)
  }
  blocks.push(current)
  return blocks
}

function serializeScene(blocks: SceneBlock[]): string {
  return blocks.map((block) => [block.header, ...block.lines].filter((line, index) => index > 0 || line).join('\n')).join('\n')
}

function blockFor(blocks: SceneBlock[], nodePath: string): SceneBlock | undefined {
  const segments = nodePath.split('/').filter(Boolean)
  const name = segments.at(-1)!
  const parent = segments.length <= 1 ? undefined : segments.slice(1, -1).join('/') || '.'
  return blocks.find((block) => {
    if (!block.header.startsWith('[node ')) return false
    if (block.header.match(/\sname="([^"]+)"/)?.[1] !== name) return false
    const declared = block.header.match(/\sparent="([^"]*)"/)?.[1]
    return parent === undefined ? declared === undefined : declared === parent
  })
}

/** Applies `key = value` into a node block, replacing any existing assignment. */
function assign(block: SceneBlock, key: string, value: string): void {
  const index = block.lines.findIndex((line) => line.startsWith(`${key} = `))
  if (index >= 0) block.lines[index] = `${key} = ${value}`
  else {
    const last = block.lines.reduce((best, line, at) => (line.trim() ? at : best), -1)
    block.lines.splice(last + 1, 0, `${key} = ${value}`)
  }
}

/** Reads the Target state table exactly as an implementing agent would. */
function targetStateRows(instructions: string): Array<{ nodePath: string; assignments: Array<[string, string]>; where: string }> {
  const rows: Array<{ nodePath: string; assignments: Array<[string, string]>; where: string }> = []
  for (const line of instructions.split('\n')) {
    if (!line.startsWith('| `/')) continue
    const cells = line.split('|').map((cell) => cell.trim())
    const nodePath = cells[1]?.match(/^`([^`]+)`/)?.[1]
    if (!nodePath) continue
    const assignments: Array<[string, string]> = []
    for (const match of (cells[3] ?? '').matchAll(/`([A-Za-z_]\w*) = ([^`]+)`/g)) assignments.push([match[1], match[2]])
    rows.push({ nodePath, assignments, where: cells[4] ?? '' })
  }
  return rows
}

/** Deletions are described only in the Operations list, so the harness reads that too. */
function deletedPaths(instructions: string): string[] {
  return [...instructions.matchAll(/^\d+\. Delete `([^`]+)`/gm)].map((match) => match[1])
}

/**
 * Carries out the "Where the block goes" column literally. An implementing
 * agent has to add, move or delete `[node]` blocks; a harness that could only
 * edit existing ones would pass every structural defect unnoticed.
 */
function placeBlock(blocks: SceneBlock[], nodePath: string, where: string): SceneBlock | undefined {
  const declare = where.match(/add `\[node ([^\]]+)\]`/)
  const relocate = where.match(/move its existing block — declared as `name="([^"]+)" parent="([^"]*)"` — to `parent="([^"]*)"`/)
  const order = where.match(/at sibling index (\d+)/)

  const copy = where.match(/copy the block declared as `name="([^"]+)" parent="([^"]*)"` together with its descendant blocks, rename the copy to `([^`]+)`/)

  let block = blockFor(blocks, nodePath)
  if (!block && copy) {
    const source = blocks.find((candidate) => candidate.header.startsWith('[node ')
      && candidate.header.match(/\sname="([^"]+)"/)?.[1] === copy[1]
      && candidate.header.match(/\sparent="([^"]*)"/)?.[1] === copy[2])
    if (source) {
      block = { header: source.header.replace(/\sname="[^"]+"/, ` name="${copy[3]}"`), lines: [...source.lines] }
      blocks.push(block)
      // Descendants of the source come along, re-pointed at the copy.
      const below = copy[2] === '.' ? copy[1] : `${copy[2]}/${copy[1]}`
      for (const candidate of [...blocks]) {
        const declared = candidate.header.match(/\sparent="([^"]*)"/)?.[1]
        if (candidate === block || declared === undefined) continue
        if (declared !== below && !declared.startsWith(`${below}/`)) continue
        const renamed = (copy[2] === '.' ? copy[3] : `${copy[2]}/${copy[3]}`) + declared.slice(below.length)
        blocks.push({ header: candidate.header.replace(/\sparent="[^"]*"/, ` parent="${renamed}"`), lines: [...candidate.lines] })
      }
    }
  }
  if (!block && relocate) {
    // The block still lives at its old declaration; the instruction says so.
    block = blocks.find((candidate) => candidate.header.startsWith('[node ')
      && candidate.header.match(/\sname="([^"]+)"/)?.[1] === relocate[1]
      && candidate.header.match(/\sparent="([^"]*)"/)?.[1] === relocate[2])
    if (block) block.header = block.header.replace(/\sparent="[^"]*"/, ` parent="${relocate[3]}"`)
  }
  if (!block && declare) {
    block = { header: `[node ${declare[1]}]`, lines: [''] }
    blocks.push(block)
    const marker = where.match(/\[editable path="[^"]+"\]/)?.[0]
    if (marker && !blocks.some((candidate) => candidate.header === marker)) blocks.push({ header: marker, lines: [''] })
  }
  if (!block) return undefined

  // Block order under a parent is what sets sibling order, so a row that names
  // an index has to be positioned, not merely written.
  if (order) {
    const parent = block.header.match(/\sparent="([^"]*)"/)?.[1]
    if (parent !== undefined) {
      const name = block.header.match(/\sname="([^"]+)"/)![1]
      const below = parent === '.' ? name : `${parent}/${name}`
      // A `.tscn` is depth-first: the block's descendants follow it and travel
      // with it. Leaving them behind puts a child before its parent.
      const subtree = [block, ...blocks.filter((candidate) => {
        const declared = candidate.header.match(/\sparent="([^"]*)"/)?.[1]
        return candidate !== block && declared !== undefined && (declared === below || declared.startsWith(`${below}/`))
      })]
      const siblings = blocks.filter((candidate) => !subtree.includes(candidate)
        && candidate.header.startsWith('[node ')
        && candidate.header.match(/\sparent="([^"]*)"/)?.[1] === parent)
      for (const member of subtree) blocks.splice(blocks.indexOf(member), 1)

      const target = siblings[Number(order[1])]
      let anchor = target ? blocks.indexOf(target) : -1
      if (anchor < 0) {
        const previous = siblings.at(-1)
        if (previous) {
          // Land after the previous sibling *and* everything beneath it.
          const previousName = previous.header.match(/\sname="([^"]+)"/)![1]
          const previousBelow = parent === '.' ? previousName : `${parent}/${previousName}`
          anchor = blocks.indexOf(previous) + 1
          while (anchor < blocks.length) {
            const declared = blocks[anchor].header.match(/\sparent="([^"]*)"/)?.[1]
            if (declared === undefined || (declared !== previousBelow && !declared.startsWith(`${previousBelow}/`))) break
            anchor += 1
          }
        } else {
          const tail = blocks.findIndex((candidate) => candidate.header.startsWith('[editable ') || candidate.header.startsWith('[connection '))
          anchor = tail >= 0 ? tail : blocks.length
        }
      }
      blocks.splice(anchor, 0, ...subtree)
    }
  }
  return block
}

function removeBlocks(blocks: SceneBlock[], nodePath: string): void {
  const segments = nodePath.split('/').filter(Boolean)
  const name = segments.at(-1)!
  const below = segments.slice(1).join('/')
  for (let index = blocks.length - 1; index >= 0; index -= 1) {
    const header = blocks[index].header
    if (!header.startsWith('[node ')) continue
    const declared = header.match(/\sparent="([^"]*)"/)?.[1]
    const blockName = header.match(/\sname="([^"]+)"/)?.[1]
    const isTarget = blockName === name && declared === (segments.slice(1, -1).join('/') || '.')
    const isDescendant = declared !== undefined && (declared === below || declared.startsWith(`${below}/`))
    if (isTarget || isDescendant) blocks.splice(index, 1)
  }
}

function decode(dataUrl: string): PNG {
  return PNG.sync.read(Buffer.from(dataUrl.split(',')[1], 'base64'))
}

function differingPixels(a: PNG, b: PNG): number {
  if (a.width !== b.width || a.height !== b.height) return Number.POSITIVE_INFINITY
  let count = 0
  for (let index = 0; index < a.data.length; index += 4) {
    if (a.data[index] !== b.data[index] || a.data[index + 1] !== b.data[index + 1]
      || a.data[index + 2] !== b.data[index + 2] || a.data[index + 3] !== b.data[index + 3]) count += 1
  }
  return count
}

/**
 * Exports the design, re-implements it into a copy of the scene using only the
 * instructions, and returns how many pixels differ from the exported after.png.
 */
async function reimplementFromInstructions(scene: string, patch: GodotLayoutPatchV1): Promise<number> {
  const exported = await exportDesign({ project, scenePath: scene, patchValue: patch, renderService: service! })
  const instructions = await readFile(exported.files.instructions, 'utf8')
  const after = PNG.sync.read(await readFile(exported.files.after))

  const applied = path.join(projectRoot, 'reimplemented.tscn')
  const blocks = parseScene(await readFile(path.join(projectRoot, ...scene.split('/')), 'utf8'))
  for (const nodePath of deletedPaths(instructions)) removeBlocks(blocks, nodePath)
  for (const row of targetStateRows(instructions)) {
    const block = placeBlock(blocks, row.nodePath, row.where)
    // A row the "Where the block goes" column cannot resolve is a defect: the
    // agent has nowhere to write it.
    expect(block, `Target state names ${row.nodePath}, which ${scene} does not declare and the instructions do not explain how to add ("${row.where}")`).toBeDefined()
    for (const [key, value] of row.assignments) assign(block!, key, value)
  }
  await writeFile(applied, serializeScene(blocks), 'utf8')

  const rendered = await service!.render(project, 'reimplemented.tscn', patch.viewport, undefined)
  const difference = differingPixels(decode(rendered.imageDataUrl), after)
  if (difference !== 0) {
    // The scene an agent would have produced, so a failure says what went
    // wrong rather than only that something did.
    // eslint-disable-next-line no-console
    console.log(`\n--- re-implemented ${scene} (${difference} px differ) ---\n${await readFile(applied, 'utf8')}\n--- instructions ---\n${instructions}`)
  }
  await rm(applied, { force: true })
  await rm(path.join(projectRoot, '.ui-studio'), { recursive: true, force: true })
  return difference
}

async function open(scene: string): Promise<{ draft: GodotLayoutPatchV1; nodes: SceneNodeSnapshot[] }> {
  const result = await service!.open(project, scene, viewport)
  return { draft: result.draft!, nodes: result.snapshot.nodes }
}

function withOperations(draft: GodotLayoutPatchV1, operations: LayoutOperation[]): GodotLayoutPatchV1 {
  return operations.reduce(appendOperation, createPatch({
    projectId: draft.projectId, scenePath: draft.scenePath, viewport: draft.viewport, fingerprint: draft.baseFingerprint,
  }))
}

function vectorOf(node: SceneNodeSnapshot, key: string): { x: number; y: number } {
  const value = node.properties[key] as { x?: number; y?: number } | undefined
  return { x: value?.x ?? 0, y: value?.y ?? 0 }
}

describe.skipIf(!godotAvailable)('an agent implementing the exported package reproduces the design', () => {
  it('exports two saved copies of one scene independently through the real Godot RPC', async () => {
    let handler!: (endpoint: string, payload: unknown, signal: AbortSignal) => Promise<RpcResult<unknown>>
    const dispose = apply({ agents: { get: () => ({ session: { header: { cwd: projectRoot } } }) }, connection: { rpc: { handle: (_channel, next) => { handler = next } } } })
    const rpc = async <T>(endpoint: string, payload: Record<string, unknown>): Promise<T> => {
      const result = await handler(endpoint, { sessionId: 'export-copies', projectId: project.id, ...payload }, new AbortController().signal)
      if (!result.ok) throw new Error(result.error.message)
      return result.value as T
    }
    try {
      const { draft } = await open('main.tscn')
      const copies: Array<{ patch: GodotLayoutPatchV1; exported: ExportResult; bytes: Buffer }> = []
      for (const [index, text] of ['COPY A', 'COPY B'].entries()) {
        const patch = appendOperation(draft, { id: `copy-${index}`, kind: 'set_properties', nodePath: '/Main/Title', nodeType: 'Label', before: { text: 'UI STUDIO FIXTURE' }, after: { text } })
        const { layout } = await rpc<{ layout: ProjectLayoutRecordV1 }>('layout.copyLocal', { name: text, payload: { kind: 'scene-patch', scenePath: 'main.tscn', patch } })
        const exported = await rpc<ExportResult>('design.export', { scenePath: 'main.tscn', layoutId: layout.document.id, patch })
        copies.push({ patch, exported, bytes: await readFile(exported.files.after) })
      }
      expect(copies[0].exported.directory).not.toBe(copies[1].exported.directory)
      expect(copies[0].bytes).not.toEqual(copies[1].bytes)
      for (const copy of copies) {
        expect(JSON.parse(await readFile(copy.exported.files.patch, 'utf8'))).toEqual(copy.patch)
        expect(await readFile(copy.exported.files.after)).toEqual(copy.bytes)
        expect(copy.exported.agentPrompt).toContain(path.basename(copy.exported.directory))
      }
    } finally { if (typeof dispose === 'function') await dispose() }
  }, 120_000)

  it('for a freely positioned Control moved and resized', async () => {
    const { draft, nodes } = await open('main.tscn')
    const title = nodes.find((node) => node.path === '/Main/Title')!
    const position = vectorOf(title, 'position')
    const size = vectorOf(title, 'size')
    const patch = withOperations(draft, [
      { id: 'move', kind: 'set_properties', nodePath: title.path, nodeType: title.type, before: { position: { type: 'Vector2', ...position } }, after: { position: { type: 'Vector2', x: position.x + 61, y: position.y + 27 } } },
      { id: 'resize', kind: 'set_properties', nodePath: title.path, nodeType: title.type, before: { size: { type: 'Vector2', ...size } }, after: { size: { type: 'Vector2', x: size.x - 37, y: size.y + 13 } } },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for text, colour and visibility edits', async () => {
    const { draft, nodes } = await open('main.tscn')
    const title = nodes.find((node) => node.path === '/Main/Title')!
    const secondary = nodes.find((node) => node.path === '/Main/Cards/Secondary')!
    const patch = withOperations(draft, [
      { id: 'text', kind: 'set_properties', nodePath: title.path, nodeType: title.type, before: { text: title.properties.text ?? null }, after: { text: 'REPRODUCED' } },
      { id: 'tint', kind: 'set_properties', nodePath: secondary.path, nodeType: secondary.type, before: { modulate: { type: 'Color', r: 1, g: 1, b: 1, a: 1 } }, after: { modulate: { type: 'Color', r: 1, g: 0.35, b: 0.2, a: 0.8 } } },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for fractional rotation and scale, which rounding would corrupt', async () => {
    const { draft, nodes } = await open('main.tscn')
    const title = nodes.find((node) => node.path === '/Main/Title')!
    const patch = withOperations(draft, [
      { id: 'rotate', kind: 'set_properties', nodePath: title.path, nodeType: title.type, before: { rotation_degrees: 0 }, after: { rotation_degrees: 7.531 } },
      { id: 'scale', kind: 'set_properties', nodePath: title.path, nodeType: title.type, before: { scale: { type: 'Vector2', x: 1, y: 1 } }, after: { scale: { type: 'Vector2', x: 1.375, y: 0.8125 } } },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for a Container child driven through size flags and minimum size', async () => {
    const { draft, nodes } = await open('main.tscn')
    const primary = nodes.find((node) => node.path === '/Main/Cards/Primary')!
    expect(primary.constraints.containerManaged).toBe(true)
    const patch = withOperations(draft, [
      { id: 'min', kind: 'set_properties', nodePath: primary.path, nodeType: primary.type, before: { custom_minimum_size: primary.properties.custom_minimum_size ?? null }, after: { custom_minimum_size: { type: 'Vector2', x: 210, y: 96 } } },
      { id: 'flags', kind: 'set_properties', nodePath: primary.path, nodeType: primary.type, before: { size_flags_vertical: primary.properties.size_flags_vertical ?? null }, after: { size_flags_vertical: 3 } },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for a Node2D whose position is genuinely serialized', async () => {
    const { draft, nodes } = await open('main.tscn')
    const world = nodes.find((node) => node.path === '/Main/World')!
    const position = vectorOf(world, 'position')
    const patch = withOperations(draft, [
      { id: 'move2d', kind: 'set_properties', nodePath: world.path, nodeType: world.type, before: { position: { type: 'Vector2', ...position } }, after: { position: { type: 'Vector2', x: position.x - 84, y: position.y - 41 } } },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for a reorder among Container siblings', async () => {
    const { draft, nodes } = await open('main.tscn')
    const secondary = nodes.find((node) => node.path === '/Main/Cards/Secondary')!
    const patch = withOperations(draft, [
      { id: 'reorder', kind: 'reorder', nodePath: secondary.path, parentPath: '/Main/Cards', fromIndex: 1, toIndex: 0 },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for a duplicate, which needs a brand-new block with its type', async () => {
    const { draft, nodes } = await open('main.tscn')
    const title = nodes.find((node) => node.path === '/Main/Title')!
    const patch = withOperations(draft, [
      { id: 'dup', kind: 'duplicate', nodePath: title.path, nodeType: title.type, newName: 'TitleCopy', parentPath: '/Main', toIndex: 2 },
      { id: 'shift', kind: 'set_properties', nodePath: '/Main/TitleCopy', nodeType: title.type, before: { offset_top: null }, after: { offset_top: 120, offset_bottom: 156 } },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for a temporary duplicate edited and deleted before export', async () => {
    const { draft, nodes } = await open('main.tscn')
    const title = nodes.find((node) => node.path === '/Main/Title')!
    const patch = withOperations(draft, [
      { id: 'dup-temp', kind: 'duplicate', nodePath: title.path, nodeType: title.type, newName: 'TitleCopy', parentPath: '/Main', toIndex: 2 },
      { id: 'shift-temp', kind: 'set_properties', nodePath: '/Main/TitleCopy', nodeType: title.type, before: { offset_top: null }, after: { offset_top: 120, offset_bottom: 156 } },
      { id: 'delete-temp', kind: 'delete', nodePath: '/Main/TitleCopy', nodeType: title.type },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for a delete, which removes the block and its descendants', async () => {
    const { draft, nodes } = await open('main.tscn')
    const world = nodes.find((node) => node.path === '/Main/World')!
    const patch = withOperations(draft, [
      { id: 'del', kind: 'delete', nodePath: world.path, nodeType: world.type },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for a reparent, which relocates an existing block', async () => {
    const { draft, nodes } = await open('main.tscn')
    const secondary = nodes.find((node) => node.path === '/Main/Cards/Secondary')!
    const patch = withOperations(draft, [
      { id: 'lift', kind: 'reparent', nodePath: secondary.path, fromParentPath: '/Main/Cards', toParentPath: '/Main', toIndex: 3, preserveGlobalTransform: true },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)

  it('for an inherited scene, whose nodes it does not declare', async () => {
    // `inherited.tscn` instances main.tscn at its root, so almost every node
    // the designer can see has no block here at all.
    const { draft, nodes } = await open('inherited.tscn')
    const cards = nodes.find((node) => node.path === '/Main/Cards')!
    const patch = withOperations(draft, [
      { id: 'inherited-move', kind: 'set_properties', nodePath: cards.path, nodeType: cards.type, before: { offset_left: null }, after: { offset_left: 96, offset_right: 656 } },
    ])
    expect(await reimplementFromInstructions('inherited.tscn', patch)).toBe(0)
  }, 240_000)

  it('for an override on a node inside an instanced sub-scene', async () => {
    // The override belongs to the scene doing the instancing, so it is the
    // designer's to make here — and the table must say how.
    const { draft, nodes } = await open('main.tscn')
    const inner = nodes.find((node) => node.path === '/Main/Badge/Label')
    expect(inner, 'the fixture should instance a sub-scene with an inner Label').toBeDefined()
    const patch = withOperations(draft, [
      { id: 'override', kind: 'set_properties', nodePath: inner!.path, nodeType: inner!.type, before: { modulate: { type: 'Color', r: 1, g: 1, b: 1, a: 1 } }, after: { modulate: { type: 'Color', r: 0.2, g: 1, b: 0.4, a: 1 } } },
    ])
    expect(await reimplementFromInstructions('main.tscn', patch)).toBe(0)
  }, 240_000)
})
