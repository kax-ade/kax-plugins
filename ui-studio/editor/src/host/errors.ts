export class PluginError extends Error {
  readonly code: string
  readonly issues: string[]
  readonly details: Record<string, unknown>

  constructor(code: string, message: string, issues: string[] = [], details: Record<string, unknown> = {}) {
    super(message)
    this.name = 'PluginError'
    this.code = code
    this.issues = issues
    this.details = details
  }
}

export function asPluginError(error: unknown): PluginError {
  if (error instanceof PluginError) return error
  if (error instanceof Error) return new PluginError('INTERNAL_ERROR', error.message)
  return new PluginError('INTERNAL_ERROR', String(error))
}
