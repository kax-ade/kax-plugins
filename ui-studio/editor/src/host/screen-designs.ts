import { randomUUID } from 'node:crypto'
import { readFile, rename, stat } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { PNG } from 'pngjs'

import type {
  DesignElementKind,
  DesignElementV1,
  DesignLintReportV1,
  DesignPageKind,
  DesignPageSuggestionV1,
  DesignVerificationV1,
  GodotScreenDesignSpecV1,
  GodotScreenDesignV1,
  GodotTargetNode,
  ScreenDesignExportResult,
  SourceFingerprint,
  VisualAssetV1,
} from '../shared/types.js'
import { PLUGIN_VERSION, SCREEN_DESIGN_SCHEMA_VERSION } from '../shared/types.js'
import { defaultAnchors, lintScreenDesign, validateScreenDesign } from '../shared/screen-design.js'
import { PluginError } from './errors.js'
import { allVisualAssets, resolveVisualAsset } from './asset-catalog.js'
import { atomicWriteFile, atomicWriteJson, portablePath, readJsonIfExists, replaceDirectoryAtomically, safeRelativePath, sha256 } from './fs.js'
import type { DiscoveredProject } from './projects.js'
import { comparePngSimilarity, verifySerializedScreenDesign } from './screen-verifier.js'

const DESIGN_ID = /^design-[a-z0-9-]{3,80}$/

function home(project: DiscoveredProject): string {
  const dshHome = process.env.DSH_HOME || path.join(os.homedir(), '.dsh')
  return path.join(dshHome, 'ui-studio', 'designs', project.id)
}

function designFile(project: DiscoveredProject, designId: string): string {
  if (!DESIGN_ID.test(designId)) throw new PluginError('DESIGN_ID_INVALID', 'The selected design ID is invalid.')
  return path.join(home(project), `${designId}.json`)
}

function slug(value: string): string {
  const clean = value.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '').slice(0, 48)
  return clean || 'screen'
}

function exportDirectory(project: DiscoveredProject, design: GodotScreenDesignV1, layoutId = design.id): string {
  return path.join(project.root, '.ui-studio', 'screens', `${slug(design.name)}-${sha256(layoutId).slice(0, 16)}`)
}

function pickImage(assets: VisualAssetV1[], patterns: RegExp[], category?: VisualAssetV1['category']): VisualAssetV1 | undefined {
  const candidates = assets.filter((asset) => asset.kind === 'image' && asset.availability !== 'preview-only' && (!category || asset.category === category))
  for (const pattern of patterns) {
    const match = candidates.find((asset) => pattern.test(asset.path))
    if (match) return match
  }
  return undefined
}

function element(input: Partial<DesignElementV1> & { id: string; name: string; kind: DesignElementKind; godotType: GodotTargetNode; x: number; y: number; width: number; height: number }): DesignElementV1 {
  return {
    parentId: null, childIds: [], rotation: 0, opacity: 1, zIndex: 1, visible: true, locked: false, contextOnly: false,
    anchors: defaultAnchors('top-left'), confidence: 'inferred', provenance: 'Deterministic project layout template.',
    ...input,
  }
}

function imageElement(asset: VisualAssetV1, input: Omit<Parameters<typeof element>[0], 'kind' | 'godotType' | 'assetId' | 'assetPath'> & { godotType?: 'TextureRect' | 'Sprite2D' }): DesignElementV1 {
  if (asset.kind !== 'image') throw new PluginError('DESIGN_ASSET_KIND_MISMATCH', `Cannot use ${asset.path} as an image element.`)
  return element({ ...input, kind: 'image', godotType: input.godotType ?? 'TextureRect', assetId: asset.id, assetPath: asset.path, stretchMode: 'keep-aspect' })
}

function safeInset(viewport: { width: number; height: number }): number {
  return Math.round(Math.max(16, Math.min(48, Math.min(viewport.width, viewport.height) * .02)))
}

function background(assets: VisualAssetV1[], viewport: { width: number; height: number }, patterns: RegExp[]): DesignElementV1[] {
  const asset = pickImage(assets, patterns, 'backgrounds') ?? pickImage(assets, patterns)
  if (!asset) return [element({ id: 'context-background', name: 'Locked background context', kind: 'rectangle', godotType: 'ColorRect', x: 0, y: 0, width: viewport.width, height: viewport.height, backgroundColor: '#132421', locked: true, contextOnly: true, zIndex: -100, anchors: defaultAnchors('full-rect'), provenance: 'No safe project background matched; deterministic solid context used.' })]
  return [imageElement(asset, { id: 'context-background', name: asset.label, x: 0, y: 0, width: viewport.width, height: viewport.height, locked: true, contextOnly: true, zIndex: -100, anchors: defaultAnchors('full-rect'), stretchMode: 'keep-aspect-covered', confidence: 'exact', provenance: `Locked project context from ${asset.path}.` })]
}

function gameplayHud(assets: VisualAssetV1[], viewport: { width: number; height: number }): DesignElementV1[] {
  const elements = background(assets, viewport, [/bg_arena\.png$/i, /arena.*\.(?:png|jpe?g|webp)$/i])
  const inset = safeInset(viewport)
  const scale = Math.min(viewport.width / 1920, viewport.height / 1080)
  const vitals = pickImage(assets, [/hud_wood_vitals\.png$/i, /hud\d?\/.*(?:panel|bar_well)/i], 'gameplay-hud')
  // The run-info plaque is portrait art. The wide ornate plate speaks the
  // same visual language without being distorted into a horizontal ribbon.
  const run = pickImage(assets, [/hud_ornate_plate\.png$/i, /hud_run_info_prod\.png$/i, /run_info/i], 'gameplay-hud')
  const coin = pickImage(assets, [/hud_coin_(?:chip_prod|plaque)\.png$/i, /coin_plaque/i], 'gameplay-hud')
  const slot = pickImage(assets, [/hud_skill_slot_(?:prod|wood)\.png$/i, /hud3\/skill_frame\.png$/i, /skill_(?:slot|well|orb)/i])
  const icons = assets.filter((asset) => asset.category === 'skill-icons' && asset.kind === 'image' && /skill_icons\//i.test(asset.path)).slice(0, 5)

  const vitalsW = Math.round(600 * scale)
  const vitalsH = Math.round(132 * scale)
  const vitalsX = inset
  const vitalsY = viewport.height - inset - vitalsH
  const vitalsGroup = element({ id: 'group-vitals', name: 'Vitals', kind: 'group', godotType: 'Control', x: vitalsX, y: vitalsY, width: vitalsW, height: vitalsH, zIndex: 20, anchors: defaultAnchors('bottom-left'), provenance: 'HUD/vitals semantics place the status cluster in the lower-left safe area.' })
  const vitalsChildren: DesignElementV1[] = []
  if (vitals) vitalsChildren.push(imageElement(vitals, { id: 'vitals-frame', name: 'Vitals frame', parentId: vitalsGroup.id, x: vitalsX, y: vitalsY, width: vitalsW, height: vitalsH, zIndex: 20, anchors: defaultAnchors('bottom-left'), stretchMode: 'scale', confidence: 'exact', provenance: `Project HUD artwork ${vitals.path}.` }))
  vitalsChildren.push(
    element({ id: 'vitals-hp', name: 'HP value', kind: 'text', godotType: 'Label', parentId: vitalsGroup.id, x: vitalsX + Math.round(120 * scale), y: vitalsY + Math.round(24 * scale), width: Math.round(180 * scale), height: Math.round(28 * scale), text: '100 / 100', fontSize: Math.max(12, Math.round(18 * scale)), color: '#f7ead0', zIndex: 22, anchors: defaultAnchors('bottom-left'), provenance: 'Readable sample content for the HP row.' }),
    element({ id: 'vitals-shield', name: 'Shield value', kind: 'text', godotType: 'Label', parentId: vitalsGroup.id, x: vitalsX + Math.round(120 * scale), y: vitalsY + Math.round(62 * scale), width: Math.round(180 * scale), height: Math.round(28 * scale), text: '80 / 80', fontSize: Math.max(12, Math.round(18 * scale)), color: '#d8efff', zIndex: 22, anchors: defaultAnchors('bottom-left'), provenance: 'Readable sample content for the shield row.' }),
    element({ id: 'vitals-level', name: 'Level', kind: 'text', godotType: 'Label', parentId: vitalsGroup.id, x: vitalsX + Math.round(26 * scale), y: vitalsY + Math.round(92 * scale), width: Math.round(110 * scale), height: Math.round(24 * scale), text: 'Lv. 12', fontSize: Math.max(11, Math.round(16 * scale)), color: '#f4ce74', zIndex: 22, anchors: defaultAnchors('bottom-left'), provenance: 'Level belongs with the primary status cluster.' }),
  )
  vitalsGroup.childIds = vitalsChildren.map((child) => child.id)
  elements.push(vitalsGroup, ...vitalsChildren)

  const runW = Math.round(440 * scale)
  const runH = Math.round(104 * scale)
  const runX = Math.round((viewport.width - runW) / 2)
  const runY = inset
  const runGroup = element({ id: 'group-run-info', name: 'Run information', kind: 'group', godotType: 'Control', x: runX, y: runY, width: runW, height: runH, zIndex: 20, anchors: defaultAnchors('top-center'), provenance: 'Run metadata is centered at the top to preserve playfield visibility.' })
  const runChildren: DesignElementV1[] = []
  if (run) runChildren.push(imageElement(run, { id: 'run-frame', name: 'Run information frame', parentId: runGroup.id, x: runX, y: runY, width: runW, height: runH, zIndex: 20, anchors: defaultAnchors('top-center'), stretchMode: 'scale', confidence: 'exact', provenance: `Project HUD artwork ${run.path}.` }))
  runChildren.push(element({ id: 'run-copy', name: 'Run values', kind: 'text', godotType: 'Label', parentId: runGroup.id, x: runX + Math.round(72 * scale), y: runY + Math.round(35 * scale), width: runW - Math.round(144 * scale), height: Math.round(34 * scale), text: '第 1 关   02:46   普通', fontSize: Math.max(12, Math.round(20 * scale)), color: '#f7e7bd', zIndex: 22, anchors: defaultAnchors('top-center'), provenance: 'Representative localized run data.' }))
  runGroup.childIds = runChildren.map((child) => child.id)
  elements.push(runGroup, ...runChildren)

  if (coin) {
    const coinW = Math.round(210 * scale); const coinH = Math.round(72 * scale)
    const coinGroup = element({ id: 'group-currency', name: 'Currency', kind: 'group', godotType: 'Control', x: inset, y: inset, width: coinW, height: coinH, zIndex: 20, anchors: defaultAnchors('top-left'), provenance: 'Currency belongs in the upper-left safe area.' })
    const plaque = imageElement(coin, { id: 'coin-plaque', name: 'Currency plaque', parentId: coinGroup.id, x: inset, y: inset, width: coinW, height: coinH, zIndex: 20, anchors: defaultAnchors('top-left'), stretchMode: 'scale', confidence: 'exact', provenance: `Project currency HUD artwork ${coin.path}.` })
    const value = element({ id: 'coin-value', name: 'Currency value', kind: 'text', godotType: 'Label', parentId: coinGroup.id, x: inset + Math.round(70 * scale), y: inset + Math.round(18 * scale), width: Math.round(110 * scale), height: Math.round(34 * scale), text: '1,280', fontSize: Math.max(12, Math.round(20 * scale)), color: '#f9e4a1', zIndex: 22, anchors: defaultAnchors('top-left'), provenance: 'Representative currency value for layout evaluation.' })
    coinGroup.childIds = [plaque.id, value.id]
    elements.push(coinGroup, plaque, value)
  }

  const slotSize = Math.round(108 * scale)
  const gap = Math.round(12 * scale)
  const skillsWidth = slotSize * 5 + gap * 4
  const startX = viewport.width - inset - skillsWidth
  const skillY = viewport.height - inset - slotSize
  for (let index = 0; index < 5; index += 1) {
    const groupId = `group-skill-${index + 1}`
    const x = startX + index * (slotSize + gap)
    const group = element({ id: groupId, name: `Skill ${index + 1}`, kind: 'group', godotType: 'Control', x, y: skillY, width: slotSize, height: slotSize, zIndex: 24, anchors: defaultAnchors('bottom-right'), provenance: 'Five-slot cadence inferred from the project HUD and skill library.' })
    const children: DesignElementV1[] = []
    if (slot) children.push(imageElement(slot, { id: `skill-slot-${index + 1}`, name: `Skill slot ${index + 1}`, parentId: groupId, x, y: skillY, width: slotSize, height: slotSize, zIndex: 24, anchors: defaultAnchors('bottom-right'), stretchMode: 'scale', confidence: 'exact', provenance: `Project skill slot artwork ${slot.path}.` }))
    const icon = icons[index]
    if (icon) children.push(imageElement(icon, { id: `skill-icon-${index + 1}`, name: icon.label.replace(/\.png$/i, ''), parentId: groupId, x: x + Math.round(slotSize * .18), y: skillY + Math.round(slotSize * .18), width: Math.round(slotSize * .64), height: Math.round(slotSize * .64), zIndex: 25, anchors: defaultAnchors('bottom-right'), stretchMode: 'keep-aspect', confidence: 'exact', provenance: `Real project skill icon ${icon.path}.` }))
    group.childIds = children.map((child) => child.id)
    elements.push(group, ...children)
  }
  return elements
}

function chestPopup(assets: VisualAssetV1[], viewport: { width: number; height: number }): DesignElementV1[] {
  const elements = background(assets, viewport, [/bg_arena\.png$/i, /arena/i])
  const scale = Math.min(viewport.width / 1920, viewport.height / 1080)
  elements.push(element({ id: 'modal-scrim', name: 'Modal scrim', kind: 'rectangle', godotType: 'ColorRect', x: 0, y: 0, width: viewport.width, height: viewport.height, backgroundColor: '#06100fb8', opacity: .72, zIndex: 10, locked: true, anchors: defaultAnchors('full-rect'), provenance: 'Locked modal focus layer generated by the chest template.' }))
  const frame = pickImage(assets, [/modal\/panel_frame\.png$/i, /panel_chest\.png$/i, /ui_parchment_card\.png$/i], 'modal')
  const title = pickImage(assets, [/modal\/title_plate\.png$/i, /paper_tag\.png$/i])
  const item = pickImage(assets, [/icons\/items\//i], 'components') ?? pickImage(assets, [/icons\/items\//i])
  const normal = pickImage(assets, [/button_long_normal\.png$/i], 'modal')
  const hover = pickImage(assets, [/button_long_hover\.png$/i], 'modal')
  const pressed = pickImage(assets, [/button_long_pressed\.png$/i], 'modal')
  const disabled = pickImage(assets, [/button_long_disabled\.png$/i], 'modal')
  const width = Math.round(780 * scale)
  const height = Math.round(650 * scale)
  const x = Math.round((viewport.width - width) / 2)
  const y = Math.round((viewport.height - height) / 2)
  const group = element({ id: 'group-chest-popup', name: 'Chest reward popup', kind: 'group', godotType: 'Control', x, y, width, height, zIndex: 20, anchors: defaultAnchors('center'), provenance: 'Centered reward modal template inferred from ChestPopup and modal assets.' })
  const children: DesignElementV1[] = []
  if (frame) children.push(imageElement(frame, { id: 'chest-frame', name: 'Reward panel', parentId: group.id, x, y, width, height, zIndex: 20, anchors: defaultAnchors('center'), stretchMode: 'scale', confidence: 'exact', provenance: `Project modal frame ${frame.path}.` }))
  if (title) children.push(imageElement(title, { id: 'chest-title-plate', name: 'Reward title plate', parentId: group.id, x: x + Math.round(180 * scale), y: y + Math.round(24 * scale), width: Math.round(420 * scale), height: Math.round(94 * scale), zIndex: 22, anchors: defaultAnchors('top-center'), stretchMode: 'scale', confidence: 'exact', provenance: `Project title artwork ${title.path}.` }))
  children.push(element({ id: 'chest-title', name: 'Reward title', kind: 'text', godotType: 'Label', parentId: group.id, x: x + Math.round(220 * scale), y: y + Math.round(48 * scale), width: Math.round(340 * scale), height: Math.round(50 * scale), text: '发现珍宝', fontSize: Math.max(18, Math.round(34 * scale)), color: '#3b2517', backgroundColor: '#ecd39f', zIndex: 24, anchors: defaultAnchors('top-center'), provenance: 'Localized representative title using project typography.' }))
  if (item) children.push(imageElement(item, { id: 'chest-item-icon', name: 'Reward item', parentId: group.id, x: x + Math.round(280 * scale), y: y + Math.round(170 * scale), width: Math.round(220 * scale), height: Math.round(220 * scale), zIndex: 24, anchors: defaultAnchors('center'), confidence: 'exact', provenance: `Real item icon ${item.path}.` }))
  children.push(element({ id: 'chest-description', name: 'Reward description', kind: 'text', godotType: 'Label', parentId: group.id, x: x + Math.round(120 * scale), y: y + Math.round(420 * scale), width: Math.round(540 * scale), height: Math.round(60 * scale), text: '获得一件珍稀宝物，选择后立即生效。', fontSize: Math.max(13, Math.round(20 * scale)), color: '#4b3423', backgroundColor: '#ecd39f', zIndex: 24, anchors: defaultAnchors('center'), provenance: 'Readable sample copy for layout evaluation.' }))
  children.push(element({ id: 'chest-confirm', name: 'Confirm reward', kind: 'button', godotType: 'Button', parentId: group.id, x: x + Math.round(230 * scale), y: y + Math.round(520 * scale), width: Math.round(320 * scale), height: Math.round(82 * scale), text: '收下', fontSize: Math.max(14, Math.round(24 * scale)), color: '#f8e9bd', zIndex: 25, anchors: defaultAnchors('bottom-center'), stateAssets: { normal: normal?.id, hover: hover?.id, pressed: pressed?.id, disabled: disabled?.id }, confidence: 'exact', provenance: 'Project button state family preserved as one Godot Button.' }))
  group.childIds = children.map((child) => child.id)
  elements.push(group, ...children)
  return elements
}

function mainMenu(assets: VisualAssetV1[], viewport: { width: number; height: number }): DesignElementV1[] {
  const elements = background(assets, viewport, [/main_menu.*(?:bg)?\.png$/i, /bg_menu/i])
  const scale = Math.min(viewport.width / 1920, viewport.height / 1080)
  const logo = pickImage(assets, [/title_logo\.png$/i])
  const button = pickImage(assets, [/button_long_normal\.png$/i, /button_bg/i], 'modal')
  const hover = pickImage(assets, [/button_long_hover\.png$/i], 'modal')
  const pressed = pickImage(assets, [/button_long_pressed\.png$/i], 'modal')
  const disabled = pickImage(assets, [/button_long_disabled\.png$/i], 'modal')
  if (logo) elements.push(imageElement(logo, { id: 'menu-logo', name: 'Game title', x: Math.round((viewport.width - 720 * scale) / 2), y: Math.round(80 * scale), width: Math.round(720 * scale), height: Math.round(260 * scale), zIndex: 20, anchors: defaultAnchors('top-center'), confidence: 'exact', provenance: `Project title logo ${logo.path}.` }))
  const labels = ['开始游戏', '角色图鉴', '设置']
  labels.forEach((label, index) => elements.push(element({ id: `menu-button-${index + 1}`, name: label, kind: 'button', godotType: 'Button', x: Math.round((viewport.width - 360 * scale) / 2), y: Math.round((470 + index * 104) * scale), width: Math.round(360 * scale), height: Math.round(78 * scale), text: label, fontSize: Math.max(16, Math.round(26 * scale)), color: '#f6e8c8', zIndex: 20, anchors: defaultAnchors('center'), assetId: button?.id, assetPath: button?.path, stateAssets: { normal: button?.id, hover: hover?.id, pressed: pressed?.id, disabled: disabled?.id }, confidence: button && hover && pressed && disabled ? 'exact' : 'inferred', provenance: button ? `Project button artwork ${button.path} and its interaction states.` : 'Deterministic menu control.' })))
  return elements
}

export async function suggestDesignPages(project: DiscoveredProject): Promise<DesignPageSuggestionV1[]> {
  const assets = await allVisualAssets(project)
  const findIds = (patterns: RegExp[]) => assets.filter((asset) => patterns.some((pattern) => pattern.test(asset.path))).slice(0, 8).map((asset) => asset.id)
  const hudScene = assets.find((asset) => /(?:^|\/)HUD\.tscn$/i.test(asset.path))
  const chestScene = assets.find((asset) => /(?:^|\/)ItemCard\.tscn$/i.test(asset.path))
  const background = pickImage(assets, [/bg_arena\.png$/i, /(?:main[_-]?menu|menu).*\.(?:png|jpe?g|webp)$/i], 'backgrounds')
  const logo = pickImage(assets, [/title[_-]?logo/i, /logo/i])
  const buttonStates = new Set(assets.filter((asset) => asset.family && /button/i.test(asset.family)).map((asset) => `${asset.family}:${asset.state}`))
  const completeButtonFamily = assets.some((asset) => asset.family && ['normal', 'hover', 'pressed', 'disabled'].every((state) => buttonStates.has(`${asset.family}:${state}`)))
  const knownPaths = new Set(['project.godot', ...assets.map((asset) => asset.path), ...assets.flatMap((asset) => asset.references.map((reference) => reference.sourcePath))])
  const chain = (...values: Array<string | undefined>) => values.filter((value): value is string => Boolean(value && knownPaths.has(value)))
  const suggestions: DesignPageSuggestionV1[] = []
  if (hudScene && background && hudScene.references.length) suggestions.push({
      id: 'page-gameplay-hud', kind: 'gameplay-hud', title: 'Gameplay HUD', confidence: 'high', targetScene: hudScene?.path,
      description: 'Arena context with editable run information, vitals and five skill slots.',
      reason: 'A project script references the serialized HUD, and the project contains matching HUD and background assets.',
      referenceChain: chain(project.mainScene ?? 'project.godot', 'Scripts/Main.gd', 'Scenes/Arena.tscn', ...hudScene.references.map((reference) => reference.sourcePath), hudScene.path, background.path),
      heroAssetIds: findIds([/bg_arena\.png$/i, /hud_wood_vitals/i, /hud_skill_slot/i, /skill_icons\//i]),
    })
  if (chestScene && completeButtonFamily && assets.some((asset) => asset.category === 'modal')) suggestions.push({
      id: 'page-chest-popup', kind: 'chest-popup', title: 'Chest Reward Popup', confidence: 'high', targetScene: chestScene?.path,
      description: 'A focused reward modal using the real panel, item art, typography and button states.',
      reason: 'The project contains a serialized item card and a complete modal button-state family.',
      referenceChain: chain(...chestScene.references.map((reference) => reference.sourcePath), chestScene.path, assets.find((asset) => asset.category === 'modal')?.path),
      heroAssetIds: findIds([/panel_frame/i, /title_plate/i, /button_long_/i, /icons\/items\//i]),
    })
  if (project.mainScene && background && logo && completeButtonFamily) suggestions.push({
      id: 'page-main-menu', kind: 'main-menu', title: 'Main Menu', confidence: 'medium', targetScene: project.mainScene,
      description: 'Menu background, title identity and a clean primary action stack.',
      reason: 'The project declares a main scene and contains a background, title logo and complete button family.',
      referenceChain: chain(project.mainScene, background.path, logo.path),
      heroAssetIds: findIds([/main_menu.*\.png$/i, /title_logo/i, /button_long_/i]),
    })
  if (!suggestions.length) suggestions.push({
    id: 'page-blank', kind: 'blank', title: 'Blank screen', confidence: 'low',
    description: 'Start from an empty canvas and add project assets manually.',
    reason: 'No complete supported page pattern was proven by the project’s static files.',
    referenceChain: chain(project.mainScene ?? 'project.godot'), heroAssetIds: [],
  })
  return suggestions
}

async function projectFingerprint(project: DiscoveredProject, targetScene?: string): Promise<SourceFingerprint[]> {
  const projectFile = await readFile(path.join(project.root, 'project.godot'))
  const fingerprint = [{ path: 'project.godot', sha256: sha256(projectFile) }]
  if (targetScene) {
    const relative = safeRelativePath(targetScene, '.tscn')
    const scene = await readFile(path.join(project.root, ...relative.split('/'))).catch(() => undefined)
    if (scene) fingerprint.push({ path: relative, sha256: sha256(scene) })
  }
  return fingerprint
}

export async function createScreenDesignDraft(project: DiscoveredProject, suggestionId: unknown, options: { id?: string; name?: string } = {}): Promise<GodotScreenDesignV1> {
  if (typeof suggestionId !== 'string') throw new PluginError('SUGGESTION_REQUIRED', 'Choose a recommended design page first.')
  const suggestion = (await suggestDesignPages(project)).find((candidate) => candidate.id === suggestionId)
  if (!suggestion) throw new PluginError('SUGGESTION_NOT_FOUND', 'The selected recommendation is no longer available.')
  const assets = await allVisualAssets(project)
  const viewport = project.viewport ?? { width: 1152, height: 648 }
  const inset = safeInset(viewport)
  const elements = suggestion.kind === 'blank' ? []
    : suggestion.kind === 'gameplay-hud' ? gameplayHud(assets, viewport)
    : suggestion.kind === 'chest-popup' ? chestPopup(assets, viewport)
      : mainMenu(assets, viewport)
  const now = new Date().toISOString()
  const design: GodotScreenDesignV1 = {
    schemaVersion: SCREEN_DESIGN_SCHEMA_VERSION, pluginVersion: PLUGIN_VERSION,
    id: options.id ?? `design-${suggestion.kind}`, projectId: project.id, name: options.name?.trim() || suggestion.title, pageKind: suggestion.kind,
    viewport, safeArea: { left: inset, top: inset, right: viewport.width - inset, bottom: viewport.height - inset },
    targetScene: suggestion.kind === 'gameplay-hud' ? suggestion.targetScene : undefined,
    createScenePath: suggestion.kind === 'chest-popup' ? 'Scenes/UI/ChestRewardDesign.tscn' : suggestion.kind === 'main-menu' ? 'Scenes/UI/MainMenuDesign.tscn' : suggestion.kind === 'blank' ? 'Scenes/UI/NewScreenDesign.tscn' : undefined,
    baseFingerprint: await projectFingerprint(project, suggestion.kind === 'gameplay-hud' ? suggestion.targetScene : undefined), elements, notes: '', createdAt: now, updatedAt: now,
  }
  return design
}

export async function createScreenDesign(project: DiscoveredProject, suggestionId: unknown): Promise<GodotScreenDesignV1> {
  return saveScreenDesign(project, await createScreenDesignDraft(project, suggestionId))
}

export async function createBlankScreenDesign(project: DiscoveredProject, input: { name?: unknown; viewport?: unknown; targetScene?: unknown }): Promise<GodotScreenDesignV1> {
  const name = typeof input.name === 'string' ? input.name.trim() : ''
  if (!name || name.length > 100) throw new PluginError('DESIGN_NAME_INVALID', 'Enter a layout name up to 100 characters.')
  const candidate = input.viewport as { width?: unknown; height?: unknown } | undefined
  const width = Number(candidate?.width ?? project.viewport?.width ?? 1152)
  const height = Number(candidate?.height ?? project.viewport?.height ?? 648)
  if (!Number.isInteger(width) || !Number.isInteger(height) || width < 64 || height < 64 || width > 4096 || height > 4096) {
    throw new PluginError('INVALID_VIEWPORT', 'Viewport width and height must be integers from 64 to 4096.')
  }
  const target = typeof input.targetScene === 'string' && input.targetScene.trim() ? safeRelativePath(input.targetScene.trim(), '.tscn') : undefined
  const viewport = { width, height }
  const inset = safeInset(viewport)
  const now = new Date().toISOString()
  return {
    schemaVersion: SCREEN_DESIGN_SCHEMA_VERSION,
    pluginVersion: PLUGIN_VERSION,
    id: `design-${randomUUID()}`,
    projectId: project.id,
    name,
    pageKind: 'blank',
    viewport,
    safeArea: { left: inset, top: inset, right: width - inset, bottom: height - inset },
    createScenePath: target,
    baseFingerprint: await projectFingerprint(project),
    elements: [],
    notes: '',
    createdAt: now,
    updatedAt: now,
  }
}

export async function prepareScreenDesign(project: DiscoveredProject, value: unknown): Promise<GodotScreenDesignV1> {
  try { validateScreenDesign(value) } catch (error) { throw new PluginError('DESIGN_INVALID', 'The screen design is invalid.', [String(error)]) }
  if (value.projectId !== project.id) throw new PluginError('DESIGN_TARGET_MISMATCH', 'The design belongs to a different project.')
  if (value.targetScene) safeRelativePath(value.targetScene, '.tscn')
  if (value.createScenePath) safeRelativePath(value.createScenePath, '.tscn')
  return bindScreenDesignAssets(project, value)
}

async function bindScreenDesignAssets(project: DiscoveredProject, design: GodotScreenDesignV1): Promise<GodotScreenDesignV1> {
  const referencedIds = new Set<string>()
  for (const element of design.elements) {
    if (element.assetId) referencedIds.add(element.assetId)
    if (element.fontAssetId) referencedIds.add(element.fontAssetId)
    Object.values(element.stateAssets ?? {}).forEach((id) => { if (id) referencedIds.add(id) })
    if (!element.assetId && element.assetPath) throw new PluginError('DESIGN_ASSET_PATH_UNBOUND', `${element.name} contains an asset path without a project asset ID.`)
  }
  // A design was created from this already-verified catalog snapshot. Draft
  // save/open must not turn a cache expiry into a full 894-asset rescan. Each
  // referenced path is still stat'ed and realpath-bounded by resolveVisualAsset;
  // asset refresh/export use the fresh catalog path and export re-hashes files.
  const resolved = await Promise.all([...referencedIds].map((id) => resolveVisualAsset(project, id, { allowExpiredCatalog: true })))
  const assetsById = new Map(resolved.map((asset) => [asset.id, asset]))
  const elements = design.elements.map((element) => {
    const asset = element.assetId ? assetsById.get(element.assetId) : undefined
    if (element.assetId && !asset) throw new PluginError('ASSET_NOT_FOUND', `${element.name} references an unavailable project asset.`)
    if (asset) {
      if (element.assetPath !== undefined && element.assetPath !== asset.canonicalPath) throw new PluginError('DESIGN_ASSET_PATH_MISMATCH', `${element.name} does not match the canonical path bound to its asset ID.`)
      if (asset.availability === 'preview-only') throw new PluginError('DESIGN_ASSET_PREVIEW_ONLY', `${asset.path} is preview-only and cannot be used in an editable design.`)
      const compatible = (element.kind === 'image' && asset.kind === 'image')
        || (element.kind === 'scene-instance' && asset.kind === 'scene')
        || (element.kind === 'button' && asset.kind === 'image')
      if (['image', 'scene-instance', 'button'].includes(element.kind) && !compatible) throw new PluginError('DESIGN_ASSET_KIND_MISMATCH', `${asset.path} cannot be used as ${element.godotType}.`)
    }
    if ((element.kind === 'image' || element.kind === 'scene-instance') && !asset) throw new PluginError('DESIGN_ASSET_REQUIRED', `${element.name} needs a project asset.`)
    if (element.fontAssetId) {
      const font = assetsById.get(element.fontAssetId)
      if (!font || font.kind !== 'font' || font.availability === 'preview-only') throw new PluginError('DESIGN_FONT_INVALID', `${element.name} does not reference an editable project font.`)
    }
    for (const [state, id] of Object.entries(element.stateAssets ?? {})) {
      if (!id) continue
      const stateAsset = assetsById.get(id)
      if (!stateAsset || stateAsset.kind !== 'image' || stateAsset.availability === 'preview-only') throw new PluginError('DESIGN_BUTTON_STATE_INVALID', `${element.name} ${state} state does not reference an editable project image.`)
    }
    return asset ? { ...element, assetPath: asset.canonicalPath } : element
  })
  return { ...design, elements }
}

export async function saveScreenDesign(project: DiscoveredProject, value: unknown): Promise<GodotScreenDesignV1> {
  const authoritative = await prepareScreenDesign(project, value)
  const updated = { ...authoritative, pluginVersion: PLUGIN_VERSION, updatedAt: new Date().toISOString() }
  await atomicWriteJson(designFile(project, authoritative.id), updated)
  return updated
}

export async function openScreenDesign(project: DiscoveredProject, designId: unknown): Promise<GodotScreenDesignV1 | undefined> {
  if (typeof designId !== 'string') throw new PluginError('DESIGN_ID_INVALID', 'Select a design first.')
  const file = designFile(project, designId)
  let value: unknown
  try { value = await readJsonIfExists(file) } catch (error) {
    const quarantined = `${file}.unreadable-${Date.now()}`
    await rename(file, quarantined).catch(() => undefined)
    throw new PluginError('DESIGN_UNREADABLE', 'The saved screen design was not valid JSON and was moved aside.', [String(error)])
  }
  if (value === undefined) return undefined
  try { validateScreenDesign(value) } catch (error) { throw new PluginError('DESIGN_INVALID', 'The saved screen design is incompatible with this plugin version.', [String(error)]) }
  if (value.projectId !== project.id) throw new PluginError('DESIGN_TARGET_MISMATCH', 'The saved design belongs to a different project.')
  return bindScreenDesignAssets(project, value)
}

export async function lintSavedDesign(project: DiscoveredProject, value: unknown): Promise<DesignLintReportV1> {
  try { validateScreenDesign(value) } catch (error) { throw new PluginError('DESIGN_INVALID', 'The screen design is invalid.', [String(error)]) }
  if (value.projectId !== project.id) throw new PluginError('DESIGN_TARGET_MISMATCH', 'The design belongs to a different project.')
  const authoritative = await bindScreenDesignAssets(project, value)
  // Keystroke-debounced lint is part of the editor control plane. It checks
  // the design against the same authoritative snapshot used to bind it and
  // must never trigger a full-project refresh behind autosave/navigation.
  return lintScreenDesign(authoritative, await allVisualAssets(project, { allowExpiredCatalog: true }))
}

function png(value: unknown, name: string, dimensions: { width: number; height: number }): Buffer {
  if (typeof value !== 'string') throw new PluginError('DESIGN_IMAGE_REQUIRED', `${name} image is required.`)
  const match = value.match(/^data:image\/png;base64,([A-Za-z0-9+/=]+)$/)
  if (!match) throw new PluginError('DESIGN_IMAGE_INVALID', `${name} must be a PNG data URL.`)
  const data = Buffer.from(match[1], 'base64')
  if (data.length < 8 || data.subarray(0, 8).toString('hex') !== '89504e470d0a1a0a') throw new PluginError('DESIGN_IMAGE_INVALID', `${name} is not a valid PNG.`)
  if (data.length > 32 * 1024 * 1024) throw new PluginError('DESIGN_IMAGE_INVALID', `${name} is too large.`)
  let decoded: PNG
  try { decoded = PNG.sync.read(data) } catch { throw new PluginError('DESIGN_IMAGE_INVALID', `${name} is not a decodable PNG.`) }
  if (decoded.width !== dimensions.width || decoded.height !== dimensions.height) throw new PluginError('DESIGN_IMAGE_INVALID', `${name} must match the ${dimensions.width}×${dimensions.height} design viewport.`)
  return data
}

function instructions(spec: GodotScreenDesignSpecV1): string {
  const design = spec.design
  const target = design.createScenePath ?? design.targetScene ?? '<choose a serialized .tscn>'
  const editable = design.elements.filter((element) => !element.contextOnly)
  return `# Implement Godot screen design: ${design.name}\n\n## Contract\n\n- Target: \`${target}\`\n- Viewport: ${design.viewport.width}×${design.viewport.height}\n- Design file: \`screen-design.json\`\n- Asset manifest: \`asset-manifest.json\`\n- Static lint: ${spec.lint.errorCount} errors, ${spec.lint.warningCount} warnings\n\nVerify every source fingerprint before editing. Use only the project-relative assets and Godot node types in the design contract; do not substitute visual assets or invent a different layout. Locked context elements are visual references only and must not be added to the target scene.\n\n## Implementation rules\n\n1. Implement the layout as serialized Control/CanvasItem nodes in a text \`.tscn\`. If the current UI is runtime-built, extract the visual hierarchy into a reusable scene and instantiate it from the existing script.\n2. Preserve the specified anchors, bounds, z-index, TextureRect stretch modes, Theme/font choices and complete Button state families. Child coordinates in the JSON are global canvas coordinates; serialize them relative to their declared parent.\n3. Do not write background/context elements into the target UI scene. Do not modify referenced image/font assets.\n4. Run Godot validation, render at ${design.viewport.width}×${design.viewport.height}, and compare with \`target.png\`.\n5. Report any element that cannot be implemented rather than silently approximating it.\n\n## Machine-verifiable node contract\n\nCreate a full-viewport wrapper root, then create exactly one serialized node for every required element below, including logical \`Control\` groups. Give each node the exact Godot-safe name shown in backticks and also serialize \`metadata/dsh_design_id = "<id>"\`. Attach each asset to that specific node; unused \`ext_resource\` declarations do not count. Preserve the declared direct parent, anchors, z-index and global bounds within 2px. The verifier fails closed on missing, duplicate, wrongly typed, wrongly parented or misplaced nodes and requires a rendered screenshot comparison before reporting PASS.\n\n## Required elements (${editable.length})\n\n${editable.map((element) => `- \`${element.id}\` — **${element.name}** → \`${element.godotType}\`; parent \`${element.parentId ?? '<screen-root>'}\`; global (${Math.round(element.x)}, ${Math.round(element.y)}) ${Math.round(element.width)}×${Math.round(element.height)}; anchors \`${element.anchors.preset}\`; z ${element.zIndex}${element.assetPath ? `; asset \`${element.assetPath}\`` : ''}${element.text ? `; text “${element.text}”` : ''}`).join('\n')}\n`
}

export async function exportScreenDesign(project: DiscoveredProject, input: { design: unknown; layoutId?: string; initialImageDataUrl: unknown; targetImageDataUrl: unknown }): Promise<ScreenDesignExportResult> {
  try { validateScreenDesign(input.design) } catch (error) { throw new PluginError('DESIGN_INVALID', 'The screen design is invalid.', [String(error)]) }
  if (input.design.projectId !== project.id) throw new PluginError('DESIGN_TARGET_MISMATCH', 'The design belongs to a different project.')
  const design = await bindScreenDesignAssets(project, input.design)
  if (!design.targetScene && !design.createScenePath) throw new PluginError('DESIGN_TARGET_REQUIRED', 'Choose an existing target scene or enter a new project-relative .tscn path before exporting.')
  if (design.targetScene) safeRelativePath(design.targetScene, '.tscn')
  if (design.createScenePath) safeRelativePath(design.createScenePath, '.tscn')
  const currentFingerprint = await projectFingerprint(project, design.targetScene)
  if (JSON.stringify(currentFingerprint) !== JSON.stringify(design.baseFingerprint)) throw new PluginError('SOURCE_CHANGED', 'project.godot changed after this design was created. Reload the design before exporting.')
  const assets = await allVisualAssets(project)
  const lint = lintScreenDesign(design, assets)
  if (!lint.canExport) throw new PluginError('DESIGN_LINT_FAILED', 'Resolve the blocking design issues before exporting.', lint.issues.filter((issue) => issue.severity === 'error').map((issue) => issue.message))
  const usedIds = new Set(design.elements.flatMap((element) => [element.assetId, element.fontAssetId, ...Object.values(element.stateAssets ?? {})]).filter((id): id is string => Boolean(id)))
  const usedAssets = assets.filter((asset) => usedIds.has(asset.id))
  for (const asset of usedAssets) {
    const file = path.join(project.root, ...asset.path.split('/'))
    const current = await readFile(file)
    if (sha256(current) !== asset.sha256) throw new PluginError('SOURCE_CHANGED', `${asset.path} changed after the asset catalog was loaded. Refresh before exporting.`)
  }
  const spec: GodotScreenDesignSpecV1 = { schemaVersion: 1, design, assets: usedAssets.map(({ id, path: assetPath, kind, sha256: hash, width, height, family, state }) => ({ id, path: assetPath, kind, sha256: hash, width, height, family, state })), lint, generatedAt: new Date().toISOString() }
  const directory = exportDirectory(project, design, input.layoutId)
  const files = {
    design: path.join(directory, 'screen-design.json'), assets: path.join(directory, 'asset-manifest.json'), tokens: path.join(directory, 'design-tokens.json'),
    lint: path.join(directory, 'lint-report.json'), instructions: path.join(directory, 'agent-instructions.md'), initial: path.join(directory, 'initial.png'), target: path.join(directory, 'target.png'),
  }
  const tokenPayload = {
    viewport: design.viewport, safeArea: design.safeArea,
    colors: [...new Set(design.elements.flatMap((element) => [element.color, element.backgroundColor]).filter(Boolean))],
    fontSizes: [...new Set(design.elements.map((element) => element.fontSize).filter(Boolean))].sort((a, b) => Number(a) - Number(b)),
    anchors: [...new Set(design.elements.map((element) => element.anchors.preset))],
  }
  const initialPng = png(input.initialImageDataUrl, 'Initial layout', design.viewport)
  const targetPng = png(input.targetImageDataUrl, 'Target layout', design.viewport)
  await replaceDirectoryAtomically(directory, async (temporary) => {
    await Promise.all([
      atomicWriteJson(path.join(temporary, 'screen-design.json'), design),
      atomicWriteJson(path.join(temporary, 'asset-manifest.json'), spec.assets),
      atomicWriteJson(path.join(temporary, 'design-tokens.json'), tokenPayload),
      atomicWriteJson(path.join(temporary, 'lint-report.json'), lint),
      atomicWriteFile(path.join(temporary, 'agent-instructions.md'), instructions(spec)),
      atomicWriteFile(path.join(temporary, 'initial.png'), initialPng),
      atomicWriteFile(path.join(temporary, 'target.png'), targetPng),
    ])
  })
  const relative = portablePath(path.relative(project.root, directory))
  return {
    directory, files, lint,
    agentPrompt: `Implement the Godot screen design exported at \`${relative}\`. Read \`agent-instructions.md\`, \`screen-design.json\`, \`asset-manifest.json\`, \`design-tokens.json\`, and \`lint-report.json\`; use \`initial.png\` and \`target.png\` as visual references. Verify fingerprints first, use the exact project assets and Godot node semantics, then render and report the comparison.`,
  }
}

export async function verifyScreenDesign(project: DiscoveredProject, designValue: unknown, targetSceneValue?: unknown, options: { layoutId?: string; render?: (targetScene: string, design: GodotScreenDesignV1) => Promise<string> } = {}): Promise<DesignVerificationV1> {
  try { validateScreenDesign(designValue) } catch (error) { throw new PluginError('DESIGN_INVALID', 'The screen design is invalid.', [String(error)]) }
  if (designValue.projectId !== project.id) throw new PluginError('DESIGN_TARGET_MISMATCH', 'The design belongs to a different project.')
  const design = await bindScreenDesignAssets(project, designValue)
  const targetScene = safeRelativePath(targetSceneValue ?? design.createScenePath ?? design.targetScene, '.tscn')
  const file = path.join(project.root, ...targetScene.split('/'))
  const fileStat = await stat(file).catch(() => undefined)
  if (!fileStat?.isFile()) return { status: 'fail', checkedAt: new Date().toISOString(), targetScene, structureCoverage: 0, assetCoverage: 0, layoutCoverage: 0, issues: [{ id: 'verify-1', severity: 'error', code: 'MISSING_NODE', message: `Target scene ${targetScene} does not exist.`, elementIds: [] }], notes: [] }
  const source = await readFile(file, 'utf8')
  const assets = await allVisualAssets(project)
  const result = verifySerializedScreenDesign(source, design, assets)
  const issues = [...result.issues]
  const notes = [...result.notes]
  let screenshotSimilarity: number | undefined
  if (!issues.length) {
    const exportedDirectory = exportDirectory(project, design, options.layoutId)
    const exportedDesign = await readJsonIfExists<GodotScreenDesignV1>(path.join(exportedDirectory, 'screen-design.json')).catch(() => undefined)
    const targetPng = await readFile(path.join(exportedDirectory, 'target.png')).catch(() => undefined)
    const sameContract = exportedDesign && JSON.stringify(exportedDesign.viewport) === JSON.stringify(design.viewport) && JSON.stringify(exportedDesign.elements) === JSON.stringify(design.elements)
    if (!sameContract || !targetPng) notes.push('Screenshot comparison was not run because the current design has not been exported, or the exported target belongs to an older contract.')
    else if (!options.render) notes.push('Screenshot comparison is unavailable in this verification environment; structural success is reported as PARTIAL, never PASS.')
    else {
      try {
        const rendered = await options.render(targetScene, design)
        const match = rendered.match(/^data:image\/png;base64,([A-Za-z0-9+/=]+)$/)
        if (!match) throw new Error('Renderer did not return a PNG data URL.')
        screenshotSimilarity = comparePngSimilarity(targetPng, Buffer.from(match[1], 'base64'), design.viewport)
        if (screenshotSimilarity < .97) issues.push({ id: `verify-${issues.length + 1}`, severity: 'error', code: 'SCREENSHOT_MISMATCH', message: `Rendered screenshot similarity is ${(screenshotSimilarity * 100).toFixed(2)}%; at least 97% is required.`, elementIds: [] })
        else notes.push(`Rendered screenshot SSIM ${(screenshotSimilarity * 100).toFixed(2)}% meets the 97% acceptance threshold.`)
      } catch (error) {
        notes.push(`Screenshot comparison could not be completed: ${String(error)}`)
      }
    }
  } else notes.push('Screenshot comparison was skipped because the serialized structure already failed verification.')
  const status = issues.length ? 'fail' : screenshotSimilarity === undefined ? 'partial' : 'pass'
  return {
    status, checkedAt: new Date().toISOString(), targetScene, structureCoverage: result.structureCoverage, assetCoverage: result.assetCoverage, layoutCoverage: result.layoutCoverage, screenshotSimilarity, issues,
    notes: [...notes, 'Verification parses serialized nodes, attached resource graphs, hierarchy, anchors and geometry without executing project scripts. Runtime behavior and interaction code remain outside this script-free check.'],
  }
}
