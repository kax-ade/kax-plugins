import React from 'react'

interface ErrorBoundaryState {
  error?: Error
}

/**
 * A render-time throw anywhere in the view would otherwise unmount the whole
 * conversation tab and leave a blank panel with no way back. Property values
 * reach this UI from the engine, from saved drafts and from anything that has
 * ever written one, so the possibility is real rather than theoretical.
 */
export class ErrorBoundary extends React.Component<{ children: React.ReactNode }, ErrorBoundaryState> {
  state: ErrorBoundaryState = {}

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error }
  }

  render(): React.ReactNode {
    const error = this.state.error
    if (!error) return this.props.children
    return <div className="gac-root" data-testid="ui-studio-error">
      <div className="gac-empty">
        <div>
          <div className="gac-empty-mark">!</div>
          <h2>The design view stopped unexpectedly</h2>
          <p>{error.message || String(error)}</p>
          <button type="button" className="gac-button" onClick={() => this.setState({ error: undefined })}>Reload the view</button>
        </div>
      </div>
    </div>
  }
}
