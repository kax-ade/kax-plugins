import type { AssetCatalogV1, DesignLintReportV1, DesignPageSuggestionV1, DesignVerificationV1, ExportResult, GodotScreenDesignV1, LayoutVersionV1, PreviewContextCatalogV1, ProjectLayoutRecordV1, ProjectLayoutSummaryV1, ProjectSummary, RenderedScene, RpcResult, SceneSummary, ScreenDesignExportResult } from '../shared/types.js'

export interface GodotStatus {
  pluginVersion: string
  available: boolean
  canCapture?: boolean
  godot?: { path: string; version: string }
  error?: { code: string; message: string; issues?: string[] }
}

export interface ViewInputState {
  draft: string
  imageIds: string[]
}

export interface UiStudioInjectedProps {
  /** Stable renderer scope key: a Session for the legacy tab, a Workspace for the project page. */
  scopeKey?: string
  sessionId?: string
  call(endpoint: string, payload?: Record<string, unknown>, signal?: AbortSignal): Promise<RpcResult<unknown>>
  queueAgentMessage(text: string): void | Promise<void>
  useInput<T>(selector: (state: ViewInputState) => T): T
}

export function rpcValue<T>(result: RpcResult<unknown>): T {
  if (!result.ok) {
    // A framework-level failure (channel not registered, plugin not loaded)
    // can arrive without `details`, and that is exactly the case where a
    // second throw here would hide the real message.
    const details = result.error.details as { pluginCode?: unknown; issues?: unknown; [key: string]: unknown } | undefined
    const pluginCode = details?.pluginCode
    throw Object.assign(new Error(result.error.message), {
      code: typeof pluginCode === 'string' && pluginCode ? pluginCode : result.error.code,
      issues: Array.isArray(details?.issues) ? details.issues : [],
      details: details ?? {},
    })
  }
  return result.value as T
}

export type DiscoverResponse = { projects: ProjectSummary[] }
export type SceneListResponse = { scenes: SceneSummary[] }
export type ContextResponse = PreviewContextCatalogV1
export type DraftResponse = { draft: NonNullable<RenderedScene['draft']> }
export type ExportResponse = ExportResult
export type AssetThumbnailResponse = { assetId: string; imageDataUrl: string; width?: number; height?: number }
export type DesignSuggestionsResponse = { suggestions: DesignPageSuggestionV1[] }
export type ScreenDesignResponse = { design: GodotScreenDesignV1; lint?: DesignLintReportV1 }
export type OpenScreenDesignResponse = { design?: GodotScreenDesignV1; layout?: ProjectLayoutRecordV1 }
export type VersionedScreenDesignResponse = ScreenDesignResponse & { layout?: ProjectLayoutRecordV1 }
export type ScreenDesignPreviewResponse = { design: GodotScreenDesignV1; lint: DesignLintReportV1 }
export type ScreenDesignExportResponse = ScreenDesignExportResult
export type ScreenDesignVerifyResponse = DesignVerificationV1
export type AssetCatalogResponse = AssetCatalogV1
export type LayoutListResponse = { layouts: ProjectLayoutSummaryV1[] }
export type LayoutOpenResponse = { layout?: ProjectLayoutRecordV1 }
export type LayoutHeadResponse = { version?: LayoutVersionV1 }
export type SceneLayoutResponse = { layout: ProjectLayoutRecordV1; rendered: RenderedScene }
