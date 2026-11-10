export const RPC_CHANNEL = '/ui-studio'
export const PATCH_SCHEMA_VERSION = 1 as const
export const SNAPSHOT_SCHEMA_VERSION = 1 as const
/** Keep in sync with package.json; the single source used on the wire and in patches. */
export const PLUGIN_VERSION = '0.6.0-cadre.10'
export const SCREEN_DESIGN_SCHEMA_VERSION = 1 as const
export const PROJECT_LAYOUT_SCHEMA_VERSION = 1 as const

export interface ViewportSpec {
  width: number
  height: number
}

export interface SourceFingerprint {
  path: string
  sha256: string
}

export interface SceneDiagnostic {
  severity: 'info' | 'warning' | 'error'
  code: string
  message: string
  nodePath?: string
  /** Source resource that produced this diagnostic; omitted for project-wide diagnostics. */
  sourcePath?: string
}

export type PreviewContextMode = 'auto' | 'transparent' | 'solid'

/** A passive project asset that can be drawn behind a transparent design scene. */
export interface PreviewContextV1 {
  id: string
  mode: 'asset' | 'solid'
  label: string
  /** Project-relative path. Never an arbitrary host path. */
  sourcePath?: string
  reason: string
  confidence: 'high' | 'medium' | 'low'
  sha256?: string
  fit: 'cover'
  locked: true
}

export interface PreviewContextPreferenceV1 {
  mode: PreviewContextMode
  contextId?: string
  solidColor: string
  updatedAt: string
}

export interface PreviewContextCatalogV1 {
  candidates: PreviewContextV1[]
  preference: PreviewContextPreferenceV1
  selected?: PreviewContextV1
}

export interface RectValue {
  x: number
  y: number
  width: number
  height: number
}

export interface Vector2Value {
  type: 'Vector2'
  x: number
  y: number
}

export interface Transform2DValue {
  type: 'Transform2D'
  x: Vector2Value
  y: Vector2Value
  origin: Vector2Value
}

export type GodotJsonValue =
  | null
  | string
  | number
  | boolean
  | Vector2Value
  | Transform2DValue
  | { type: 'Rect2'; x: number; y: number; width: number; height: number }
  | { type: 'Color'; r: number; g: number; b: number; a: number }
  | readonly GodotJsonValue[]
  | { readonly [key: string]: GodotJsonValue }

export interface SceneNodeSnapshot {
  path: string
  parentPath: string | null
  name: string
  type: string
  kind: 'control' | 'node2d' | 'canvas' | 'structural' | 'unsupported'
  childIndex: number
  children: string[]
  visible: boolean
  bounds: RectValue
  localTransform: Transform2DValue
  globalTransform: Transform2DValue
  properties: Record<string, GodotJsonValue>
  constraints: {
    containerManaged: boolean
    inherited: boolean
    editable: boolean
    reason?: string
  }
}

export interface SceneSnapshotV1 {
  schemaVersion: typeof SNAPSHOT_SCHEMA_VERSION
  projectId: string
  scenePath: string
  viewport: ViewportSpec
  fingerprint: SourceFingerprint[]
  nodes: SceneNodeSnapshot[]
  diagnostics: SceneDiagnostic[]
  /** Read-only visual context; it is never part of the editable node tree. */
  previewContext?: PreviewContextV1
  capturedAt: string
}

export interface SetPropertiesOperation {
  id: string
  kind: 'set_properties'
  nodePath: string
  nodeType: string
  before: Record<string, GodotJsonValue>
  after: Record<string, GodotJsonValue>
}

export interface ReorderOperation {
  id: string
  kind: 'reorder'
  nodePath: string
  parentPath: string
  fromIndex: number
  toIndex: number
}

export interface ReparentOperation {
  id: string
  kind: 'reparent'
  nodePath: string
  fromParentPath: string
  toParentPath: string
  toIndex: number
  preserveGlobalTransform: true
}

export interface DuplicateOperation {
  id: string
  kind: 'duplicate'
  nodePath: string
  nodeType: string
  newName: string
  parentPath: string
  toIndex: number
}

export interface DeleteOperation {
  id: string
  kind: 'delete'
  nodePath: string
  nodeType: string
}

export type LayoutOperation =
  | SetPropertiesOperation
  | ReorderOperation
  | ReparentOperation
  | DuplicateOperation
  | DeleteOperation

export interface GodotLayoutPatchV1 {
  schemaVersion: typeof PATCH_SCHEMA_VERSION
  pluginVersion: string
  projectId: string
  scenePath: string
  viewport: ViewportSpec
  baseFingerprint: SourceFingerprint[]
  operations: LayoutOperation[]
  sceneNotes: string
  nodeNotes: Record<string, string>
  createdAt: string
  updatedAt: string
}

export interface ProjectSummary {
  id: string
  name: string
  relativePath: string
  godotVersion?: string
  /** Design resolution declared in project.godot, when present and sane. */
  viewport?: ViewportSpec
}

export interface LayoutVersionV1 {
  revision: number
  etag: string
}

export type ProjectLayoutPayloadV1 =
  | { kind: 'scene-patch'; scenePath: string; patch: GodotLayoutPatchV1 }
  | { kind: 'screen-design'; design: GodotScreenDesignV1 }

/** Project-owned, Git-shareable design state. Rendered previews stay ephemeral. */
export interface ProjectLayoutDocumentV1 {
  schemaVersion: typeof PROJECT_LAYOUT_SCHEMA_VERSION
  id: string
  projectId: string
  name: string
  createdAt: string
  updatedAt: string
  revision: number
  payload: ProjectLayoutPayloadV1
}

export interface ProjectLayoutSummaryV1 extends LayoutVersionV1 {
  id: string
  name: string
  kind: ProjectLayoutPayloadV1['kind']
  scenePath?: string
  updatedAt: string
  legacy?: boolean
}

export interface ProjectLayoutRecordV1 {
  document: ProjectLayoutDocumentV1
  version: LayoutVersionV1
  legacy?: boolean
}

export interface SceneSummary {
  path: string
  name: string
  isMain: boolean
  runtimeBuilt?: boolean
  suggestedScenes?: string[]
}

export interface RenderedScene {
  snapshot: SceneSnapshotV1
  imageDataUrl: string
  draft?: GodotLayoutPatchV1
  targetAlphaCoverage?: number
  contextApplied?: boolean
  previewContext?: PreviewContextV1
  contextCatalog?: PreviewContextCatalogV1
}

export interface ExportResult {
  directory: string
  reviewOnly?: boolean
  files: {
    patch: string
    snapshot: string
    instructions: string
    before: string
    after: string
    sourceFingerprints?: string
  }
  agentPrompt: string
}

export type VisualAssetKind = 'image' | 'scene' | 'font' | 'theme' | 'material' | 'shader'
export type VisualAssetAvailability = 'editable' | 'locked-context' | 'preview-only'
export type VisualAssetCategory =
  | 'gameplay-hud'
  | 'modal'
  | 'skill-icons'
  | 'chest-states'
  | 'characters'
  | 'backgrounds'
  | 'typography'
  | 'world'
  | 'effects'
  | 'components'
  | 'other'

export interface AssetReferenceV1 {
  sourcePath: string
  chain: string[]
  score: number
}

/** A project visual resource. Requests address `id`; `path` is display/provenance only. */
export interface VisualAssetV1 {
  id: string
  path: string
  canonicalPath: string
  label: string
  kind: VisualAssetKind
  category: VisualAssetCategory
  availability: VisualAssetAvailability
  sha256: string
  byteSize: number
  width?: number
  height?: number
  hasAlpha?: boolean
  importer?: string
  tags: string[]
  family?: string
  state?: 'normal' | 'hover' | 'pressed' | 'disabled' | 'open' | 'closed'
  usageCount: number
  references: AssetReferenceV1[]
  previewReason?: string
}

export interface AssetCollectionV1 {
  id: VisualAssetCategory | 'all' | 'recent'
  label: string
  description: string
  count: number
}

export interface AssetCatalogV1 {
  projectId: string
  assets: VisualAssetV1[]
  collections: AssetCollectionV1[]
  total: number
  offset: number
  limit: number
  query: string
  category: AssetCollectionV1['id']
  scannedAt: string
}

export type DesignPageKind = 'gameplay-hud' | 'chest-popup' | 'main-menu' | 'existing-scene' | 'blank'

export interface DesignPageSuggestionV1 {
  id: string
  kind: DesignPageKind
  title: string
  description: string
  confidence: 'high' | 'medium' | 'low'
  reason: string
  referenceChain: string[]
  targetScene?: string
  heroAssetIds: string[]
}

export type DesignElementKind = 'image' | 'scene-instance' | 'text' | 'rectangle' | 'panel' | 'button' | 'group'
export type GodotTargetNode = 'TextureRect' | 'Sprite2D' | 'Label' | 'ColorRect' | 'PanelContainer' | 'Button' | 'Node2D' | 'Control'

export interface DesignAnchorsV1 {
  left: number
  top: number
  right: number
  bottom: number
  preset: 'top-left' | 'top-center' | 'top-right' | 'center' | 'bottom-left' | 'bottom-center' | 'bottom-right' | 'full-rect' | 'custom'
}

export interface DesignElementV1 {
  id: string
  name: string
  kind: DesignElementKind
  godotType: GodotTargetNode
  parentId: string | null
  childIds: string[]
  assetId?: string
  assetPath?: string
  x: number
  y: number
  width: number
  height: number
  rotation: number
  opacity: number
  zIndex: number
  visible: boolean
  locked: boolean
  contextOnly: boolean
  anchors: DesignAnchorsV1
  stretchMode?: 'keep-aspect' | 'keep-aspect-covered' | 'scale' | 'tile'
  text?: string
  fontAssetId?: string
  fontSize?: number
  color?: string
  backgroundColor?: string
  stateAssets?: Partial<Record<'normal' | 'hover' | 'pressed' | 'disabled', string>>
  confidence: 'exact' | 'inferred' | 'manual'
  provenance: string
}

export interface GodotScreenDesignV1 {
  schemaVersion: typeof SCREEN_DESIGN_SCHEMA_VERSION
  pluginVersion: string
  id: string
  projectId: string
  name: string
  pageKind: DesignPageKind
  viewport: ViewportSpec
  safeArea: { left: number; top: number; right: number; bottom: number }
  targetScene?: string
  createScenePath?: string
  baseFingerprint: SourceFingerprint[]
  elements: DesignElementV1[]
  notes: string
  createdAt: string
  updatedAt: string
}

export interface DesignLintIssueV1 {
  id: string
  severity: 'info' | 'warning' | 'error'
  code: 'OUT_OF_BOUNDS' | 'OUTSIDE_SAFE_AREA' | 'OVERLAP' | 'MISSING_ASSET' | 'ASSET_PATH_MISMATCH' | 'UNSUPPORTED_ELEMENT' | 'LOW_CONTRAST' | 'INVALID_STRETCH' | 'CONTAINER_CONFLICT' | 'MISSING_NODE' | 'NODE_TYPE_MISMATCH' | 'HIERARCHY_MISMATCH' | 'LAYOUT_MISMATCH' | 'SCREENSHOT_MISMATCH'
  message: string
  elementIds: string[]
}

export interface DesignLintReportV1 {
  designId: string
  checkedAt: string
  issues: DesignLintIssueV1[]
  errorCount: number
  warningCount: number
  canExport: boolean
}

export interface GodotScreenDesignSpecV1 {
  schemaVersion: 1
  design: GodotScreenDesignV1
  assets: Array<Pick<VisualAssetV1, 'id' | 'path' | 'kind' | 'sha256' | 'width' | 'height' | 'family' | 'state'>>
  lint: DesignLintReportV1
  generatedAt: string
}

export interface ScreenDesignExportResult {
  directory: string
  files: {
    design: string
    assets: string
    tokens: string
    lint: string
    instructions: string
    initial: string
    target: string
  }
  agentPrompt: string
  lint: DesignLintReportV1
}

export interface DesignVerificationV1 {
  status: 'pass' | 'partial' | 'fail'
  checkedAt: string
  targetScene: string
  structureCoverage: number
  assetCoverage: number
  layoutCoverage: number
  screenshotSimilarity?: number
  issues: DesignLintIssueV1[]
  notes: string[]
}

export interface RpcSuccess<T> {
  ok: true
  value: T
}

export interface RpcFailure {
  ok: false
  error: {
    code: string
    message: string
    details: { issues: string[]; [key: string]: unknown }
  }
}

export type RpcResult<T> = RpcSuccess<T> | RpcFailure


/** A capture is polled so copying/importing a game does not occupy one host request. */
export type RuntimeCaptureStatus =
  | { state: 'running' | 'cancelling'; phase: string }
  | { state: 'completed'; result: { layout: ProjectLayoutRecordV1; rendered: RenderedScene } }
  | { state: 'cancelled' }
  | { state: 'failed'; message: string }
