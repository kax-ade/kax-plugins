import type { GodotJsonValue, GodotLayoutPatchV1, SceneNodeSnapshot, SceneSnapshotV1, SourceFingerprint } from '../shared/types.js'

/** Renders a property value the way a person reads it, at full precision. */
function describeValue(value: GodotJsonValue): string {
  if (value === null) return 'null'
  if (typeof value === 'string') return JSON.stringify(value)
  if (typeof value === 'number') return exact(value)
  if (typeof value === 'boolean') return String(value)
  if (Array.isArray(value)) return `[${value.map(describeValue).join(', ')}]`
  const record = value as { type?: string; [key: string]: unknown }
  if (record.type === 'Vector2') return `Vector2(${exact(Number(record.x))}, ${exact(Number(record.y))})`
  if (record.type === 'Color') return `Color(${[record.r, record.g, record.b, record.a].map((component) => exact(Number(component))).join(', ')})`
  if (record.type === 'Rect2') return `Rect2(${[record.x, record.y, record.width, record.height].map((component) => exact(Number(component))).join(', ')})`
  return JSON.stringify(value)
}

function assignments(values: Record<string, GodotJsonValue>): string {
  return Object.entries(values).map(([key, value]) => `${key} = ${describeValue(value)}`).join(', ')
}

function operationSummary(patch: GodotLayoutPatchV1, snapshot: SceneSnapshotV1): string {
  if (patch.operations.length === 0) return '- No layout operations were recorded.'
  // The snapshot is post-patch, so an operation recorded against a path that a
  // later reparent or delete removed resolves to nothing. Falling back to the
  // operation's own node type keeps the runtime-property filter honest instead
  // of quietly printing `position = …` for a Control.
  const controlTypes = new Set(snapshot.nodes.filter((node) => node.kind === 'control').map((node) => node.type))
  const isControl = (nodePath: string, nodeType: string) => {
    const found = snapshot.nodes.find((node) => node.path === nodePath)
    return found ? found.kind === 'control' : controlTypes.has(nodeType)
  }
  return patch.operations.map((operation, index) => {
    switch (operation.kind) {
      case 'set_properties': {
        // `position`/`size` on a Control are the runtime values the designer
        // manipulated, not something a `.tscn` stores. Printing them beside
        // "the operations are authoritative" is how an agent ends up writing
        // them; the resulting offsets are in the Target state table.
        const runtimeOnly = isControl(operation.nodePath, operation.nodeType) ? CONTROL_RUNTIME_ONLY : new Set<string>()
        const runtime = Object.keys(operation.after).filter((key) => runtimeOnly.has(key))
        const serialized = Object.fromEntries(Object.entries(operation.after).filter(([key]) => !runtimeOnly.has(key)))
        const written = Object.keys(serialized).length > 0 ? `set ${assignments(serialized)}` : ''
        const moved = runtime.length > 0
          ? `${written ? '; ' : ''}change its ${runtime.join(' and ')} — runtime values a \`.tscn\` does not store, so write the resulting \`offset_*\` from the Target state table instead`
          : ''
        return `${index + 1}. On \`${operation.nodePath}\` (${operation.nodeType}) ${written}${moved}.`
      }
      case 'reorder': return `${index + 1}. Move \`${operation.nodePath}\` from sibling index ${operation.fromIndex} to ${operation.toIndex}. Sibling order in a \`.tscn\` is the order of the \`[node ...]\` blocks under the same \`parent=\`, so this means relocating the block itself.`
      case 'reparent': return `${index + 1}. Reparent \`${operation.nodePath}\` from \`${operation.fromParentPath}\` to \`${operation.toParentPath}\` at index ${operation.toIndex}, preserving its global transform.`
      case 'duplicate': return `${index + 1}. Duplicate \`${operation.nodePath}\` as \`${operation.newName}\` under \`${operation.parentPath}\` at index ${operation.toIndex}.`
      case 'delete': return `${index + 1}. Delete \`${operation.nodePath}\` (${operation.nodeType}).`
    }
  }).join('\n')
}

/** Human-readable, for the reference rect only — never for a value to be written. */
function round(value: number): string {
  return Number.isInteger(value) ? String(value) : value.toFixed(2)
}

/**
 * Full precision. Rounding a value the agent types into a `.tscn` is a real
 * divergence: a scale of 1.375 rendered as 1.38, or a thirds anchor as 0.33,
 * moves pixels.
 */
function exact(value: number): string {
  return Number.isInteger(value) ? String(value) : String(Number(value.toPrecision(12)))
}

// `layout_mode` first: it decides whether the offsets below are honoured at
// all, and a Control that has left a Container still carries the Container's
// value until it is written.
const CONTROL_WRITE_KEYS = ['layout_mode', 'anchor_left', 'anchor_top', 'anchor_right', 'anchor_bottom', 'offset_left', 'offset_top', 'offset_right', 'offset_bottom'] as const
const NODE2D_WRITE_KEYS = ['position', 'rotation_degrees', 'scale', 'skew'] as const
const CONTAINER_WRITE_KEYS = ['custom_minimum_size', 'size_flags_horizontal', 'size_flags_vertical', 'size_flags_stretch_ratio'] as const
/** Control properties Godot computes at run time and never writes to a `.tscn`. */
const CONTROL_RUNTIME_ONLY = new Set<string>(['position', 'size'])

/**
 * The serialized assignments that reproduce this node's final state in a
 * `.tscn`: its layout keys, plus every property the design actually set. A
 * modulate-only or text-only edit would otherwise get a geometry-only row
 * under a header promising the complete instruction.
 */
function writeValues(node: SceneNodeSnapshot, edited: Set<string>): string {
  const layout = node.constraints.containerManaged ? CONTAINER_WRITE_KEYS
    : node.kind === 'node2d' ? NODE2D_WRITE_KEYS
    : node.kind === 'control' ? CONTROL_WRITE_KEYS
    : []
  // A Control's `position` and `size` are runtime values derived from its
  // anchors and offsets; a `.tscn` does not store them, and writing them would
  // recompute the offsets against a parent rect that has not settled yet. The
  // `offset_*` keys above already carry the result. A Node2D's `position` is
  // genuinely serialized, so it stays.
  const runtimeOnly = node.kind === 'control' ? CONTROL_RUNTIME_ONLY : new Set<string>()
  const keys = [...new Set([...layout, ...edited])].filter((key) => !runtimeOnly.has(key))
  const present = keys.filter((key) => node.properties[key] !== undefined && node.properties[key] !== null)
  if (present.length === 0) return '_no serialized geometry_'
  return present.map((key) => `\`${key} = ${describeValue(node.properties[key])}\``).join('<br>')
}

/**
 * What to write for every node the design touched, in the properties a `.tscn`
 * actually stores. The viewport-space rect is reference only: `position` and
 * `size` are runtime values, and a Control's rect is relative to its parent,
 * so quoting screen coordinates next to "write the serialized offsets" would
 * hand the agent numbers it must not type.
 */
function targetGeometry(patch: GodotLayoutPatchV1, snapshot: SceneSnapshotV1, scene: SceneDeclarations): { markdown: string; unresolved: string[] } {
  const touched = new Set<string>()
  const plan: Plan = { created: new Map(), moved: new Map(), deleted: new Set() }
  // Properties the design set per node, keyed by the path the node *ends up*
  // at: an operation recorded against a path a later reparent changed would
  // otherwise have its edit dropped from the write column entirely.
  const edits = new Map<string, Set<string>>()
  // Tracks every rename a reparent causes, so an earlier operation's path can
  // be followed to the node's final one.
  const renames = new Map<string, string>()
  const finalPath = (nodePath: string): string => {
    for (const [from, to] of renames) {
      if (nodePath === from) return finalPath(to)
      if (nodePath.startsWith(`${from}/`)) return finalPath(`${to}${nodePath.slice(from.length)}`)
    }
    return nodePath
  }
  const noteEdit = (nodePath: string, keys: string[]) => {
    const key = finalPath(nodePath)
    const existing = edits.get(key) ?? new Set<string>()
    for (const key2 of keys) existing.add(key2)
    edits.set(key, existing)
  }

  for (const operation of patch.operations) {
    touched.add(finalPath(operation.nodePath))
    if (operation.kind === 'set_properties') noteEdit(operation.nodePath, Object.keys(operation.after))
    if (operation.kind === 'delete') plan.deleted.add(finalPath(operation.nodePath))
    if (operation.kind === 'duplicate') {
      const copyPath = `${operation.parentPath}/${operation.newName}`
      touched.add(copyPath)
      touched.add(operation.parentPath)
      plan.created.set(copyPath, finalPath(operation.nodePath))
      // The copy brings its whole subtree. Those blocks are produced by the
      // copy itself, not declared one at a time.
      for (const node of snapshot.nodes) {
        if (node.path.startsWith(`${copyPath}/`)) {
          touched.add(node.path)
          plan.created.set(node.path, undefined)
        }
      }
    }
    // Every sibling reflows when a node leaves or joins a parent, and a
    // reorder moves them all. Those nodes shift without an operation of their
    // own, so nothing else would tell the agent they moved.
    if (operation.kind === 'reparent') {
      touched.add(operation.toParentPath)
      touched.add(operation.fromParentPath)
      for (const node of snapshot.nodes) if (node.parentPath === operation.toParentPath) touched.add(node.path)
      const from = finalPath(operation.nodePath)
      const to = `${operation.toParentPath}/${from.split('/').pop()}`
      plan.moved.set(to, operation.fromParentPath)
      renames.set(from, to)
      // Descendants travel with the block and each needs its `parent=` prefix
      // rewritten. Without rows of their own nothing in the package says so,
      // and the applied scene ends with a child block before its parent.
      for (const node of snapshot.nodes) if (node.path.startsWith(`${to}/`)) touched.add(node.path)
    }
    if (operation.kind === 'reorder') {
      for (const node of snapshot.nodes) if (node.parentPath === operation.parentPath) touched.add(node.path)
    }
  }

  // Direct children of a touched Container are relaid out by it. Their own
  // descendants shift too, but listing the whole subtree buries the design in
  // rows the designer never chose; the direct children are the useful signal.
  const containers = new Set(touched)
  for (const node of snapshot.nodes) {
    if (node.constraints.containerManaged && node.parentPath && containers.has(node.parentPath)) touched.add(node.path)
  }

  const unresolved = deletionRefusals(plan.deleted, scene, plan.created)
  const rows = snapshot.nodes.filter((node) => touched.has(node.path))
  if (rows.length === 0) return { markdown: '_No nodes changed geometry._', unresolved }

  const describe = (node: SceneNodeSnapshot): string => {
    // A Node2D has no rect, so reporting `0 × 0` would read as a mistake.
    const onScreen = node.kind === 'node2d'
      ? `origin ${round(node.globalTransform.origin.x)}, ${round(node.globalTransform.origin.y)}`
      : `${round(node.bounds.x)}, ${round(node.bounds.y)} · ${round(node.bounds.width)} × ${round(node.bounds.height)}`
    const note = node.constraints.containerManaged ? ' (parent Container owns the rect)' : ''
    const where = placement(node, scene, plan)
    if (!where.resolved) unresolved.push(where.reason)
    const text = where.resolved ? where.text : `**cannot be written** — ${where.reason}`
    return `| \`${node.path}\` | ${node.type} | ${writeValues(node, edits.get(node.path) ?? new Set())} | ${text} | ${onScreen}${note} |`
  }
  const body = rows.map(describe)
  return {
    markdown: [
      '| Node | Type | Write these serialized properties | Where the block goes | Resulting viewport-space rect (reference only) |',
      '| --- | --- | --- | --- | --- |',
      ...body,
    ].join('\n'),
    unresolved,
  }
}

/**
 * Where a node's `[node]` block lives in the scene being edited, read from the
 * scene text rather than guessed. A path under an instance is not enough to
 * decide: an inherited scene declares almost nothing, a duplicate creates a
 * node that needs a `type=`, and a reparent moves a block that already exists.
 * Getting this wrong produced instructions Godot silently discards.
 */
export interface SceneDeclarations {
  /** Node paths this scene has a `[node]` block for. */
  declared: Set<string>
  /** Declared paths that instance another scene. */
  instanceRoots: Set<string>
  /** Instances already marked `[editable path="..."]`, whose overrides Godot preserves on save. */
  editable: Set<string>
  /** True when the scene inherits another, so its nodes are implicit rather than declared. */
  inherits: boolean
}

export function readSceneDeclarations(source: string): SceneDeclarations {
  const declared = new Set<string>()
  const instanceRoots = new Set<string>()
  const editable = new Set<string>()
  let root = ''
  let inherits = false
  for (const line of source.replaceAll('\r\n', '\n').split('\n')) {
    const editableMatch = line.match(/^\[editable path="([^"]+)"\]/)
    if (editableMatch) {
      editable.add(editableMatch[1])
      continue
    }
    if (!line.startsWith('[node ')) continue
    const name = line.match(/\sname="([^"]+)"/)?.[1]
    if (!name) continue
    const parent = line.match(/\sparent="([^"]*)"/)?.[1]
    const isInstance = /\sinstance=/.test(line)
    if (parent === undefined) {
      root = `/${name}`
      declared.add(root)
      // A root that instances another scene means this scene inherits it.
      if (isInstance) inherits = true
      continue
    }
    const nodePath = parent === '.' ? `${root}/${name}` : `${root}/${parent}/${name}`
    declared.add(nodePath)
    if (isInstance) instanceRoots.add(nodePath)
  }
  return { declared, instanceRoots, editable, inherits }
}

/**
 * Per-row instruction for where the assignments go, by the node's actual
 * provenance. Sibling order in a `.tscn` is block order for nodes this scene
 * declares, while `index=` only carries order for an override of a node that
 * lives in an instanced or inherited scene — so the two cases need different
 * words, and getting them backwards produces a block Godot ignores.
 */
export type Placement =
  | { resolved: true; text: string }
  /** No faithful `.tscn` edit exists, or the plugin cannot name one. */
  | { resolved: false; reason: string }

interface Plan {
  /** New nodes, mapped to the node each was copied from when it was a duplicate. */
  created: Map<string, string | undefined>
  /** Moved nodes, mapped to the path their block is declared under today. */
  moved: Map<string, string>
  /** Nodes the design removes. */
  deleted: Set<string>
}

/**
 * The path whose `[node]` block declares this node *today*. A moved node — and
 * everything beneath it — is still declared at its old path, so asking the
 * scene about the new one answers "not declared" and turns an ordinary
 * reparent into a refusal.
 */
function sourcePath(nodePath: string, plan: Plan): string {
  const direct = plan.moved.get(nodePath)
  if (direct) return direct
  for (const [to, from] of plan.moved) {
    if (nodePath.startsWith(`${to}/`)) return `${from}${nodePath.slice(to.length)}`
  }
  return nodePath
}

function placement(node: SceneNodeSnapshot, scene: SceneDeclarations, plan: Plan): Placement {
  const relative = (path: string) => path.split('/').slice(2).join('/') || '.'
  const parent = relative(node.parentPath ?? '')
  // A `.tscn` is a depth-first block list: a node's descendant blocks follow
  // it, so relocating a block means relocating that whole run. Leaving them
  // behind puts a child block before its parent, which Godot cannot attach.
  const at = `at sibling index ${node.childIndex} — block order under \`parent="${parent}"\` is what sets sibling order, and a block's descendant blocks move with it`
  const marker = (instance: string) => scene.editable.has(relative(instance))
    ? ''
    : `, and add \`[editable path="${relative(instance)}"]\` so Godot keeps it when the scene is saved`

  // Provenance comes from the scene text first. Asking "was this node moved?"
  // before "does this scene even declare it?" is what produced instructions
  // naming blocks that do not exist.
  const created = plan.created.has(node.path)
  const copiedFrom = plan.created.get(node.path)
  const source = created ? (copiedFrom ?? node.path) : sourcePath(node.path, plan)
  const instance = [...scene.instanceRoots].find((root) => source.startsWith(`${root}/`))
  const declared = scene.declared.has(source)
  // A node whose own block moved, or one carried along beneath it.
  const moved = source !== node.path ? source : undefined

  if (instance && !declared) {
    // Inside an instanced sub-scene a `.tscn` can override properties and add
    // children — it cannot move a node out, and it cannot reproduce a copy of
    // a node whose full property set lives in the other scene.
    if (created) {
      return { resolved: false, reason: `\`${node.path}\` would be a new node inside the \`${instance}\` instance. A copy of a node that lives in another scene cannot be written here without restating every property that scene gives it, including ones this preview does not track.` }
    }
    if (moved) {
      return { resolved: false, reason: `\`${node.path}\` moves a node that belongs to the \`${instance}\` instance. A scene can override an instanced node's properties but cannot re-parent it; edit \`${instance.split('/').pop()}\`'s own scene instead.` }
    }
    return { resolved: true, text: `override inside the \`${instance}\` instance — add \`[node name="${node.name}" parent="${parent}" index="${node.childIndex}"]\`${marker(instance)}` }
  }

  if (declared) {
    if (created) {
      // A duplicate of a declared node copies its block, which carries
      // properties this plugin does not track — theme overrides, type-specific
      // values — that a freshly declared block would silently lose.
      return copiedFrom
        ? { resolved: true, text: `copy the block declared as \`name="${copiedFrom.split('/').pop()}" parent="${relative(copiedFrom.split('/').slice(0, -1).join('/'))}"\` together with its descendant blocks, rename the copy to \`${node.name}\`, place it ${at}, then apply the assignments above` }
        : { resolved: true, text: `add \`[node name="${node.name}" type="${node.type}" parent="${parent}"]\` ${at}` }
    }
    if (moved) {
      return { resolved: true, text: `move its existing block — declared as \`name="${node.name}" parent="${relative(moved)}"\` — to \`parent="${parent}"\`, ${at}. Every block beneath it keeps following it, and each of their \`parent=\` paths gains the new prefix (see the rows below)` }
    }
    return { resolved: true, text: `edit its existing block, ${at}` }
  }

  if (created) {
    // A new node in an inherited scene is expressible; a copy of one is only
    // expressible when the source has a block to copy, which it does not here.
    return copiedFrom
      ? { resolved: false, reason: `\`${node.path}\` copies \`${copiedFrom}\`, which this scene does not declare a block for, so there is nothing to copy. Duplicate it in the scene that declares it instead.` }
      : { resolved: true, text: `add \`[node name="${node.name}" type="${node.type}" parent="${parent}"]\` ${at}` }
  }
  if (moved) {
    return { resolved: false, reason: `\`${node.path}\` moves a node this scene does not declare${scene.inherits ? ' — it comes from the scene this one inherits, whose structure cannot be re-parented here' : ''}. Re-parent it in the scene that declares it instead.` }
  }
  if (scene.inherits) {
    return { resolved: true, text: `inherited from the base scene — add \`[node name="${node.name}" parent="${parent}" index="${node.childIndex}"]\` (no \`type=\`)` }
  }
  return { resolved: false, reason: `This scene does not declare a block for \`${node.path}\`, and it is neither inside an instance nor inherited, so there is nowhere to write its properties.` }
}

/** Deletions a `.tscn` cannot express: the node is not this scene's to remove. */
function deletionRefusals(deleted: Set<string>, scene: SceneDeclarations, created: Map<string, string | undefined>): string[] {
  const relative = (path: string) => path.split('/').slice(2).join('/') || '.'
  const refusals: string[] = []
  for (const nodePath of deleted) {
    // A duplicate followed by edits and a delete is a valid chronological
    // patch whose final snapshot intentionally contains no copy. The source
    // scene cannot declare that temporary path: the duplicate operation does.
    // Treating it like a pre-existing undeclared node made an otherwise exact
    // preview fail only at export time (H-030-02).
    if (created.has(nodePath)) continue
    if (scene.declared.has(nodePath)) continue
    const instance = [...scene.instanceRoots].find((root) => nodePath.startsWith(`${root}/`))
    if (instance) {
      refusals.push(`\`${nodePath}\` deletes a node that belongs to the \`${instance}\` instance. A scene can override an instanced node but cannot remove it; edit ${relative(instance)}'s own scene instead.`)
    } else if (scene.inherits) {
      refusals.push(`\`${nodePath}\` deletes a node this scene inherits. An inherited scene can override its base's nodes but cannot remove them.`)
    } else {
      refusals.push(`\`${nodePath}\` deletes a node this scene does not declare, so there is no block to remove.`)
    }
  }
  return refusals
}

function noteSummary(patch: GodotLayoutPatchV1): string {
  const entries = Object.entries(patch.nodeNotes).filter(([, note]) => note.trim())
  if (entries.length === 0) return '_No per-node notes._'
  return entries.map(([nodePath, note]) => `- \`${nodePath}\`: ${note.trim()}`).join('\n')
}

function unsupportedSummary(snapshot: SceneSnapshotV1): string {
  const unsupported = snapshot.nodes.filter((node) => node.kind === 'unsupported')
  if (unsupported.length === 0) return '- None.'
  return unsupported.map((node) => `- \`${node.path}\` (${node.type}) was shown read-only and carries no design intent.`).join('\n')
}

export interface GeneratedInstructions {
  markdown: string
  /**
   * Rows the plugin could not turn into a faithful `.tscn` edit. An export
   * carrying any of these would hand an agent instructions that do not
   * reproduce the design, so the export is refused instead.
   */
  unresolved: string[]
}

export function generateAgentInstructions(patch: GodotLayoutPatchV1, snapshot: SceneSnapshotV1, sceneSource = ''): GeneratedInstructions {
  const scene = readSceneDeclarations(sceneSource)
  const target = targetGeometry(patch, snapshot, scene)
  const fingerprint = patch.baseFingerprint.map((item) => `- \`${item.path}\`: \`${item.sha256}\``).join('\n')
  const diagnosticSummary = snapshot.diagnostics.length
    ? snapshot.diagnostics.map((item) => `- **${item.severity} / ${item.code}:** ${item.message}`).join('\n')
    : '- No preview diagnostics.'

  return { unresolved: target.unresolved, markdown: `# Apply Godot layout design

Target scene: \`${patch.scenePath}\`
Design resolution: ${patch.viewport.width}×${patch.viewport.height}
Patch schema: \`GodotLayoutPatchV1\` v${patch.schemaVersion} (plugin ${patch.pluginVersion})

## Required workflow

1. Before editing anything, recompute SHA-256 for every file below. Stop and report a conflict if any value differs.
2. **The Target state table below is what to write.** \`layout.patch.json\` records what the designer did — including runtime-only values such as a Control's \`position\` — so it states the intent, not the assignments. \`scene.snapshot.json\` is **the scene as it looks after the whole patch is applied**; its \`fingerprint\` field is still the pre-edit source hash.
3. Apply every supported operation to the source Godot project. Preserve typed Vector2, Rect2 and Color semantics.
4. The **Where the block goes** column is derived from this scene's own text and tells you, per node, whether to edit an existing \`[node]\` block, add an override block, relocate a block, or declare a new one. Follow it literally — a node visible in the tree does not always have a block here, and adding the wrong kind of block is silently discarded by Godot.
5. \`position\` and \`size\` are runtime Control properties, not serialized ones. To move or resize a Control in a \`.tscn\`, write \`offset_left/top/right/bottom\` (alongside \`anchor_*\`); \`scene.snapshot.json\` carries the resulting offsets for every node. For children of Containers, change sibling order, size flags and custom minimum size instead of forcing position or size values the Container will overwrite.
6. For Node2D nodes, preserve local/global transform intent, including rotation, scale, skew, visibility and z-index.
7. Open/import the project with Godot 4, validate the edited scene, render the same ${patch.viewport.width}×${patch.viewport.height} viewport, and compare it with \`after.png\` (\`before.png\` is the source baseline).
8. Report changed files, validation results, visual differences, and every operation that could not be applied exactly. Do not silently skip operations.

## Base fingerprint

${fingerprint}

## Operations

${operationSummary(patch, snapshot)}

## Target state

Write the properties in the third column; they are the serialized values that
reproduce the design. The rect in the last column is where the node ends up on
screen at ${patch.viewport.width}×${patch.viewport.height} — use it to verify, never to type, since a
Control's rect is relative to its parent and \`position\`/\`size\` are runtime
properties that a \`.tscn\` does not store.

${target.markdown}

## Designer notes

${patch.sceneNotes.trim() || '_No scene notes._'}

### Per-node intent

${noteSummary(patch)}

## Preview limitations

The preview renders a sanitized copy of the project with all scripts removed, so script-driven layout, runtime-generated content and \`_draw()\` output are absent from both PNGs. Treat such nodes as positioned by their serialized properties only. Scripts are deliberately outside the fingerprint above: a \`.gd\` change will not invalidate this design even though it may change what the scene really looks like at runtime.

Nodes outside the supported editing surface:

${unsupportedSummary(snapshot)}

## Preview diagnostics

${diagnosticSummary}
` }
}

export function generateAgentPrompt(relativeDirectory: string): string {
  return `Implement the exported Godot layout design in this workspace. Read and follow \`${relativeDirectory}/agent-instructions.md\`, using \`${relativeDirectory}/layout.patch.json\`, \`${relativeDirectory}/scene.snapshot.json\`, \`${relativeDirectory}/before.png\`, and \`${relativeDirectory}/after.png\`. Verify the base fingerprints before editing and report any conflict or operation that cannot be applied exactly.`
}

/** Runtime node paths describe a frozen reference, not declarations in the game. */
export function generateCaptureInstructions(patch: GodotLayoutPatchV1, snapshot: SceneSnapshotV1, sourceScene: string, fingerprint: SourceFingerprint[], reviewOnly = false): string {
  return `# ${reviewOnly ? 'Reconcile the saved design with the current game' : 'Apply a captured Godot layout to the game'}

Original game scene: \`${sourceScene}\`
Design reference only: \`${patch.scenePath}\`
Design resolution: ${patch.viewport.width}×${patch.viewport.height}

## Required workflow

${reviewOnly ? 'This package is for review only. Do not edit game files. Compare the captured source fingerprints with the current game; preserve the saved intent and propose how to reconcile it. Steps below describe what the eventual implementation must account for, not authorization to apply it.' : ''}

1. Recompute the SHA-256 fingerprints in \`source-fingerprints.json\`. ${reviewOnly ? 'Compare each changed or missing file and report its effect on the saved operations.' : 'Stop and report a conflict if a file differs or is missing.'}
2. Read the original scene, its scripts, and the code that builds the UI. The captured scene is a frozen, script-free reference. Editing files under \`.ui-studio\` alone does not implement the design in the game.
3. Map the changed native nodes in \`layout.patch.json\` to their creation sites in the game, using their names, types, text and hierarchy. The capture adds a \`CapturedLayout\` wrapper; its paths are not source declarations. If a mapping is ambiguous, report it instead of guessing.
4. ${reviewOnly ? 'Propose how to apply' : 'Apply'} the final properties from \`scene.snapshot.json\` at those creation sites, or extract the affected UI into a reusable native Godot scene and instantiate it from the original code. Preserve gameplay, signal connections, dynamic values and custom drawing. Do not import the frozen game tree or its locked screenshot layers into the playable scene.
5. For native Controls created in GDScript, use their runtime position and size. For serialized Controls use the resulting anchors and offsets from the snapshot; Containers own their children's positions. ${reviewOnly ? 'Account for' : 'Apply'} reorders, duplicates and deletions at the source creation sites as well.
6. ${reviewOnly ? 'Describe the validation needed to run' : 'Run'} the original game scene, reproduce the captured state at the design resolution, and compare with \`after.png\`. \`before.png\` is the unedited captured baseline. Report changed source files, validation and every unmapped or approximate operation.

## Original source fingerprints

The complete ${fingerprint.length}-file list is in \`source-fingerprints.json\` under \`fingerprints\`; \`changedSinceCapture\` records differences observed during export. Images, fonts and data files remain included because they can affect the runtime layout.

## Designer operations

The patch is an ordered record of intent; the snapshot is the final target state.

\`\`\`json
${JSON.stringify(patch.operations, null, 2)}
\`\`\`

## Designer notes

${patch.sceneNotes.trim() || '_No scene notes._'}

${noteSummary(patch)}

## Capture limitations

Unlocked native nodes are editable. Drawing, its ancestors and shared Container layouts stay locked. Custom drawing, embedded viewports and particles are locked visual references in their original layers; they have no editable text or button semantics. The snapshot is one point in time, and cannot represent all game states. The original game scripts remain authoritative.

${unsupportedSummary(snapshot)}
`
}
