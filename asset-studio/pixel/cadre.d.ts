import type { ReactElement } from 'react'
export interface PixelEditorProps {
  editorRef?: { current: any }
  embedded?: boolean
  onAsk?: (request: { prompt: string; image: { data: string; mimeType: 'image/png'; fileName: string }; selection: { x: number; y: number; width: number; height: number } | null }) => Promise<void>
  onDownload?: (file: { name: string; mimeType: string; data: string }) => Promise<{ saved: boolean; confirmed?: boolean } | void>
  onChange?: (document: { name: string; data: Uint8Array }) => Promise<{ saved: boolean } | void> | { saved: boolean } | void
  initialDocument?: Uint8Array
  initialUnsaved?: boolean
  initialName?: string
  initialDemo?: boolean
  readOnly?: boolean
}
export declare function PixelEditor(props: PixelEditorProps): ReactElement
