import React, { useEffect, useState, useSyncExternalStore } from 'react'

import { UiStudioView } from './UiStudioView.js'
import type { UiStudioInjectedProps, ViewInputState } from './contracts.js'

let opened = false
const listeners = new Set<() => void>()
function setOpened(value: boolean): void {
  if (opened === value) return
  opened = value
  listeners.forEach(listener => listener())
}
function useOpened(): boolean {
  return useSyncExternalStore(listener => { listeners.add(listener); return () => listeners.delete(listener) }, () => opened, () => false)
}

export function GodotProjectButton({ wide }: { wide: boolean }): React.ReactElement {
  return <button type="button" className="gac-project-trigger" aria-label="Open UI Studio" title="UI Studio" onClick={() => setOpened(true)}><span aria-hidden="true">◆</span>{wide && <strong>UI Studio</strong>}</button>
}

interface WorkspaceView {
  workspaceId: string
  title: string
  path: string
}

interface ProjectOverlayProps {
  useWorkspaces<T>(selector: (state: { items: WorkspaceView[]; recentWorkspaceId?: string }) => T): T
  propsFor(workspaceId: string): UiStudioInjectedProps
}

const emptyInput: ViewInputState = { draft: '', imageIds: [] }

export function GodotProjectOverlay({ useWorkspaces, propsFor }: ProjectOverlayProps): React.ReactElement | null {
  const visible = useOpened()
  const workspaces = useWorkspaces(state => state.items)
  const recent = useWorkspaces(state => state.recentWorkspaceId)
  const [workspaceId, setWorkspaceId] = useState('')
  useEffect(() => {
    if (!workspaces.some(workspace => workspace.workspaceId === workspaceId)) setWorkspaceId(recent ?? workspaces[0]?.workspaceId ?? '')
  }, [recent, workspaceId, workspaces])
  if (!visible) return null
  const selected = workspaces.find(workspace => workspace.workspaceId === workspaceId)
  return <aside className="gac-project-overlay" aria-label="UI Studio project panel">
    <header className="gac-project-header">
      <div><span className="gac-eyebrow">PROJECT WORKSPACE</span><h1>UI Studio</h1></div>
      <label><span>Workspace</span><select value={workspaceId} onChange={event => setWorkspaceId(event.target.value)}>{workspaces.map(workspace => <option key={workspace.workspaceId} value={workspace.workspaceId}>{workspace.title}</option>)}</select></label>
      <button type="button" aria-label="Close UI Studio" onClick={() => setOpened(false)}>×</button>
    </header>
    <div className="gac-project-body">
      {selected
        ? <UiStudioView key={selected.workspaceId} {...propsFor(selected.workspaceId)} useInput={selector => selector(emptyInput)} />
        : <div className="gac-project-empty"><h2>No workspace is registered</h2><p>Add a DSH workspace containing a Godot 4 project first.</p></div>}
    </div>
  </aside>
}
