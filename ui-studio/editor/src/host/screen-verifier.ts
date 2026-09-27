import { PNG } from 'pngjs'

import type { DesignElementV1, DesignLintIssueV1, GodotScreenDesignV1, VisualAssetV1 } from '../shared/types.js'

interface Section {
  kind: string
  attributes: Map<string, string>
  properties: Map<string, string>
}

interface ParsedNode extends Section {
  name: string
  type: string
  path: string
  parentPath: string | null
  designId: string
}

export interface StaticScreenVerification {
  structureCoverage: number
  assetCoverage: number
  layoutCoverage: number
  issues: DesignLintIssueV1[]
  notes: string[]
}

const TEXTURE_STRETCH_MODES = { scale: 0, tile: 1, 'keep-aspect': 5, 'keep-aspect-covered': 6 } as const

function decodeString(value: string | undefined): string | undefined {
  if (value === undefined) return undefined
  try { return JSON.parse(`"${value}"`) as string } catch { return value.replaceAll('\\"', '"').replaceAll('\\\\', '\\') }
}

function parseAttributes(header: string): Map<string, string> {
  const result = new Map<string, string>()
  for (const match of header.matchAll(/([A-Za-z_][A-Za-z0-9_]*)=(?:"((?:\\.|[^"\\])*)"|([^\s\]]+))/g)) result.set(match[1], decodeString(match[2]) ?? match[3])
  return result
}

function parseSections(source: string): Section[] {
  const sections: Section[] = []
  let current: Section | undefined
  for (const line of source.split(/\r?\n/)) {
    const header = line.match(/^\[([A-Za-z_][A-Za-z0-9_]*)\s*([^\]]*)\]\s*$/)
    if (header) {
      current = { kind: header[1], attributes: parseAttributes(header[2]), properties: new Map() }
      sections.push(current)
      continue
    }
    if (!current || !line || /^\s*[;#]/.test(line)) continue
    const property = line.match(/^([^=]+?)\s*=\s*(.+)$/)
    if (property) current.properties.set(property[1].trim(), property[2].trim())
  }
  return sections
}

function stringProperty(section: Section, key: string): string | undefined {
  const raw = section.properties.get(key)
  const match = raw?.match(/^"((?:\\.|[^"\\])*)"$/)
  return decodeString(match?.[1])
}

function numberProperty(section: Section, key: string, fallback = 0): number {
  const raw = Number(section.properties.get(key))
  return Number.isFinite(raw) ? raw : fallback
}

function booleanProperty(section: Section, key: string, fallback: boolean): boolean {
  const raw = section.properties.get(key)
  return raw === 'true' ? true : raw === 'false' ? false : fallback
}

function vectorProperty(section: Section, key: string): { x: number; y: number } | undefined {
  const match = section.properties.get(key)?.match(/^Vector2\(\s*([-+\d.eE]+)\s*,\s*([-+\d.eE]+)\s*\)$/)
  if (!match) return undefined
  const x = Number(match[1]); const y = Number(match[2])
  return Number.isFinite(x) && Number.isFinite(y) ? { x, y } : undefined
}

function colorAlphaProperty(section: Section, key: string, fallback = 1): number {
  const match = section.properties.get(key)?.match(/^Color\(\s*[-+\d.eE]+\s*,\s*[-+\d.eE]+\s*,\s*[-+\d.eE]+\s*,\s*([-+\d.eE]+)\s*\)$/)
  const alpha = Number(match?.[1])
  return Number.isFinite(alpha) ? alpha : fallback
}

function references(value: string): { external: string[]; sub: string[] } {
  return {
    external: [...value.matchAll(/ExtResource\(\s*"([^"]+)"\s*\)/g)].map((match) => match[1]),
    sub: [...value.matchAll(/SubResource\(\s*"([^"]+)"\s*\)/g)].map((match) => match[1]),
  }
}

function parseNodes(sections: Section[]): { nodes: ParsedNode[]; externalPaths: Map<string, string>; subResources: Map<string, Section> } {
  const externalPaths = new Map<string, string>()
  const subResources = new Map<string, Section>()
  for (const section of sections) {
    if (section.kind === 'ext_resource') {
      const id = section.attributes.get('id'); const resourcePath = section.attributes.get('path')
      if (id && resourcePath?.startsWith('res://')) externalPaths.set(id, resourcePath.slice(6))
    }
    if (section.kind === 'sub_resource') {
      const id = section.attributes.get('id')
      if (id) subResources.set(id, section)
    }
  }
  const nodes: ParsedNode[] = []
  let rootPath = ''
  for (const section of sections.filter((candidate) => candidate.kind === 'node')) {
    const name = section.attributes.get('name') ?? ''
    if (!nodes.length) rootPath = `/${name}`
    const parent = section.attributes.get('parent')
    const parentPath = !nodes.length ? null : parent === '.' || !parent ? rootPath : `${rootPath}/${parent}`
    const nodePath = !nodes.length ? rootPath : `${parentPath}/${name}`
    nodes.push({ ...section, name, type: section.attributes.get('type') ?? '', path: nodePath, parentPath, designId: stringProperty(section, 'metadata/dsh_design_id') ?? name })
  }
  return { nodes, externalPaths, subResources }
}

function referencedPathsFrom(values: Iterable<string>, externalPaths: Map<string, string>, subResources: Map<string, Section>): Set<string> {
  const paths = new Set<string>()
  const pending: string[] = []
  const consume = (value: string) => {
    const found = references(value)
    found.external.forEach((id) => { const resourcePath = externalPaths.get(id); if (resourcePath) paths.add(resourcePath) })
    pending.push(...found.sub)
  }
  for (const value of values) consume(value)
  const visited = new Set<string>()
  while (pending.length) {
    const id = pending.pop()!
    if (visited.has(id)) continue
    visited.add(id)
    subResources.get(id)?.properties.forEach(consume)
  }
  return paths
}

function referencedPaths(node: ParsedNode, externalPaths: Map<string, string>, subResources: Map<string, Section>): Set<string> {
  const values = [...node.properties.values()]
  const instance = node.attributes.get('instance')
  if (instance) values.push(instance)
  return referencedPathsFrom(values, externalPaths, subResources)
}

function close(actual: number, expected: number, tolerance = 2): boolean {
  return Math.abs(actual - expected) <= tolerance
}

function closeAngle(actual: number, expected: number, tolerance = .1): boolean {
  const delta = ((actual - expected + 180) % 360 + 360) % 360 - 180
  return Math.abs(delta) <= tolerance
}

function rotationDegrees(node: ParsedNode): number {
  return node.properties.has('rotation_degrees')
    ? numberProperty(node, 'rotation_degrees')
    : numberProperty(node, 'rotation') * 180 / Math.PI
}

function requiredAssetPaths(element: DesignElementV1, assetsById: Map<string, VisualAssetV1>): string[] {
  const ids = [element.assetId, element.fontAssetId, ...Object.values(element.stateAssets ?? {})].filter((id): id is string => Boolean(id))
  return [...new Set(ids.map((id) => assetsById.get(id)?.canonicalPath).filter((value): value is string => Boolean(value)))]
}

function expectedParent(element: DesignElementV1, elementsById: Map<string, DesignElementV1>, design: GodotScreenDesignV1): { x: number; y: number; width: number; height: number } {
  if (!element.parentId) return { x: 0, y: 0, ...design.viewport }
  const parent = elementsById.get(element.parentId)
  return parent ? { x: parent.x, y: parent.y, width: parent.width, height: parent.height } : { x: 0, y: 0, ...design.viewport }
}

function actualBounds(node: ParsedNode, nodesByPath: Map<string, ParsedNode>, design: GodotScreenDesignV1, memo: Map<string, { x: number; y: number; width: number; height: number }>): { x: number; y: number; width: number; height: number } {
  const cached = memo.get(node.path)
  if (cached) return cached
  if (node.parentPath === null) {
    const root = { x: 0, y: 0, ...design.viewport }
    memo.set(node.path, root)
    return root
  }
  const parentNode = nodesByPath.get(node.parentPath)
  const parent = parentNode ? actualBounds(parentNode, nodesByPath, design, memo) : { x: 0, y: 0, ...design.viewport }
  if (node.type === 'Node2D' || node.type === 'Sprite2D') {
    const position = vectorProperty(node, 'position') ?? { x: 0, y: 0 }
    const result = { x: parent.x + position.x, y: parent.y + position.y, width: 0, height: 0 }
    memo.set(node.path, result)
    return result
  }
  const left = numberProperty(node, 'anchor_left') * parent.width + numberProperty(node, 'offset_left')
  const top = numberProperty(node, 'anchor_top') * parent.height + numberProperty(node, 'offset_top')
  const right = numberProperty(node, 'anchor_right') * parent.width + numberProperty(node, 'offset_right')
  const bottom = numberProperty(node, 'anchor_bottom') * parent.height + numberProperty(node, 'offset_bottom')
  const result = { x: parent.x + left, y: parent.y + top, width: right - left, height: bottom - top }
  memo.set(node.path, result)
  return result
}

export function verifySerializedScreenDesign(source: string, design: GodotScreenDesignV1, assets: VisualAssetV1[]): StaticScreenVerification {
  const parsed = parseNodes(parseSections(source))
  const required = design.elements.filter((element) => !element.contextOnly)
  const requiredById = new Map(required.map((element) => [element.id, element]))
  const assetsById = new Map(assets.map((asset) => [asset.id, asset]))
  const nodesByPath = new Map(parsed.nodes.map((node) => [node.path, node]))
  const nodesByDesignId = new Map<string, ParsedNode[]>()
  for (const node of parsed.nodes) {
    if (!requiredById.has(node.designId)) continue
    const matches = nodesByDesignId.get(node.designId) ?? []
    matches.push(node); nodesByDesignId.set(node.designId, matches)
  }
  const issues: DesignLintIssueV1[] = []
  const notes: string[] = []
  const add = (code: DesignLintIssueV1['code'], message: string, elementId: string) => issues.push({ id: `verify-${issues.length + 1}`, severity: 'error', code, message, elementIds: [elementId] })
  let structurePassed = 0
  let assetPassed = 0
  const assetTotal = required.filter((element) => requiredAssetPaths(element, assetsById).length > 0).length
  let layoutPassed = 0
  const geometry = new Map<string, { x: number; y: number; width: number; height: number }>()

  for (const element of required) {
    const matches = nodesByDesignId.get(element.id) ?? []
    if (matches.length !== 1) {
      add('MISSING_NODE', matches.length ? `${element.name} has ${matches.length} nodes claiming design ID ${element.id}; exactly one is required.` : `${element.name} is missing the required node ID ${element.id}.`, element.id)
      continue
    }
    const node = matches[0]
    let structureOk = true
    const sceneAssetPath = element.kind === 'scene-instance' && element.assetId ? assetsById.get(element.assetId)?.canonicalPath : undefined
    const instance = node.attributes.get('instance')
    const validSceneInstance = element.kind === 'scene-instance' && node.type === '' && Boolean(sceneAssetPath && instance && referencedPathsFrom([instance], parsed.externalPaths, parsed.subResources).has(sceneAssetPath))
    if ((element.kind === 'scene-instance' && !validSceneInstance) || (element.kind !== 'scene-instance' && node.type !== element.godotType)) {
      add('NODE_TYPE_MISMATCH', `${element.name} must be ${element.godotType}, but ${node.path} is ${node.type || 'an untyped instance'}.`, element.id)
      structureOk = false
    }
    if (element.parentId) {
      const parentMatches = nodesByDesignId.get(element.parentId) ?? []
      if (parentMatches.length !== 1 || node.parentPath !== parentMatches[0].path) {
        add('HIERARCHY_MISMATCH', `${element.name} must be a direct child of ${element.parentId}.`, element.id)
        structureOk = false
      }
    } else {
      const actualParent = node.parentPath ? nodesByPath.get(node.parentPath) : undefined
      if (actualParent && requiredById.has(actualParent.designId)) {
        add('HIERARCHY_MISMATCH', `${element.name} is nested under unexpected design element ${actualParent.designId}.`, element.id)
        structureOk = false
      }
    }
    if (structureOk) structurePassed += 1

    const expectedPaths = requiredAssetPaths(element, assetsById)
    if (expectedPaths.length) {
      const actualPaths = referencedPaths(node, parsed.externalPaths, parsed.subResources)
      const missing = expectedPaths.filter((resourcePath) => !actualPaths.has(resourcePath))
      if (missing.length) add('MISSING_ASSET', `${element.name} does not attach the required asset${missing.length > 1 ? 's' : ''}: ${missing.join(', ')}. Unused ext_resource declarations do not count.`, element.id)
      const wrongStates = Object.entries(element.stateAssets ?? {}).flatMap(([state, assetId]) => {
        const expected = assetId ? assetsById.get(assetId)?.canonicalPath : undefined
        const value = node.properties.get(`theme_override_styles/${state}`)
        const actual = value ? referencedPathsFrom([value], parsed.externalPaths, parsed.subResources) : new Set<string>()
        return expected && !actual.has(expected) ? [state] : []
      })
      if (wrongStates.length) add('MISSING_ASSET', `${element.name} does not bind the required asset to Button state${wrongStates.length > 1 ? 's' : ''}: ${wrongStates.join(', ')}.`, element.id)
      if (!missing.length && !wrongStates.length) assetPassed += 1
    }

    let layoutOk = true
    const parent = expectedParent(element, requiredById, design)
    if (node.type === 'Node2D' || node.type === 'Sprite2D') {
      const position = vectorProperty(node, 'position') ?? { x: 0, y: 0 }
      const expectedX = element.x - parent.x + (node.type === 'Sprite2D' ? element.width / 2 : 0)
      const expectedY = element.y - parent.y + (node.type === 'Sprite2D' ? element.height / 2 : 0)
      if (!close(position.x, expectedX) || !close(position.y, expectedY)) layoutOk = false
    } else {
      const bounds = actualBounds(node, nodesByPath, design, geometry)
      if (!close(bounds.x, element.x) || !close(bounds.y, element.y) || !close(bounds.width, element.width) || !close(bounds.height, element.height)) layoutOk = false
      const anchors = ['left', 'top', 'right', 'bottom'] as const
      if (anchors.some((edge) => !close(numberProperty(node, `anchor_${edge}`), element.anchors[edge], .002))) layoutOk = false
      if (element.rotation !== 0) {
        const pivot = vectorProperty(node, 'pivot_offset')
        if (!pivot || !close(pivot.x, element.width / 2) || !close(pivot.y, element.height / 2)) layoutOk = false
      }
    }
    if (!closeAngle(rotationDegrees(node), element.rotation)) layoutOk = false
    if (!close(colorAlphaProperty(node, 'self_modulate'), element.opacity, .002)) layoutOk = false
    if (booleanProperty(node, 'visible', true) !== element.visible) layoutOk = false
    if (node.type === 'TextureRect' && element.stretchMode && numberProperty(node, 'stretch_mode') !== TEXTURE_STRETCH_MODES[element.stretchMode]) layoutOk = false
    if (numberProperty(node, 'z_index') !== element.zIndex) layoutOk = false
    if (element.text !== undefined && stringProperty(node, 'text') !== element.text) layoutOk = false
    if (!layoutOk) add('LAYOUT_MISMATCH', `${element.name} does not match its required global bounds, anchors, rotation/pivot, opacity, visibility, stretch mode, z-index or text within tolerance.`, element.id)
    else layoutPassed += 1
  }

  const unexpectedClaims = parsed.nodes.filter((node) => node.properties.has('metadata/dsh_design_id') && !requiredById.has(node.designId))
  if (unexpectedClaims.length) notes.push(`${unexpectedClaims.length} node(s) carry design IDs that are not present in this contract; they were not counted as coverage.`)
  return {
    structureCoverage: required.length ? structurePassed / required.length : 1,
    assetCoverage: assetTotal ? assetPassed / assetTotal : 1,
    layoutCoverage: required.length ? layoutPassed / required.length : 1,
    issues,
    notes,
  }
}

function luminance(data: Uint8Array, offset: number): number {
  const alpha = data[offset + 3] / 255
  return alpha * (.2126 * data[offset] + .7152 * data[offset + 1] + .0722 * data[offset + 2])
}

/** Windowed luminance SSIM; returns 0 for incompatible or undecodable images. */
export function comparePngSimilarity(expected: Buffer, actual: Buffer, dimensions?: { width: number; height: number }): number {
  let left: PNG; let right: PNG
  try { left = PNG.sync.read(expected); right = PNG.sync.read(actual) } catch { return 0 }
  if (left.width !== right.width || left.height !== right.height || !left.width || !left.height || (dimensions && (left.width !== dimensions.width || left.height !== dimensions.height))) return 0
  const c1 = (0.01 * 255) ** 2
  const c2 = (0.03 * 255) ** 2
  let total = 0; let blocks = 0
  for (let top = 0; top < left.height; top += 8) {
    for (let start = 0; start < left.width; start += 8) {
      const a: number[] = []; const b: number[] = []
      for (let y = top; y < Math.min(top + 8, left.height); y += 1) for (let x = start; x < Math.min(start + 8, left.width); x += 1) {
        const offset = (y * left.width + x) * 4
        a.push(luminance(left.data, offset)); b.push(luminance(right.data, offset))
      }
      const meanA = a.reduce((sum, value) => sum + value, 0) / a.length
      const meanB = b.reduce((sum, value) => sum + value, 0) / b.length
      let varianceA = 0; let varianceB = 0; let covariance = 0
      for (let index = 0; index < a.length; index += 1) {
        const da = a[index] - meanA; const db = b[index] - meanB
        varianceA += da * da; varianceB += db * db; covariance += da * db
      }
      const divisor = Math.max(1, a.length - 1)
      varianceA /= divisor; varianceB /= divisor; covariance /= divisor
      total += ((2 * meanA * meanB + c1) * (2 * covariance + c2)) / ((meanA ** 2 + meanB ** 2 + c1) * (varianceA + varianceB + c2))
      blocks += 1
    }
  }
  return Math.max(0, Math.min(1, total / Math.max(1, blocks)))
}
