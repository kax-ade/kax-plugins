import type { GodotScreenDesignV1 } from './types.js'

export interface DesignHistoryV1 {
  past: GodotScreenDesignV1[]
  present: GodotScreenDesignV1
  future: GodotScreenDesignV1[]
}

const HISTORY_LIMIT = 100

export function pushDesignHistory(history: DesignHistoryV1, next: GodotScreenDesignV1): DesignHistoryV1 {
  return { past: [...history.past, history.present].slice(-HISTORY_LIMIT), present: next, future: [] }
}

export function undoDesignHistory(history: DesignHistoryV1): DesignHistoryV1 {
  const previous = history.past.at(-1)
  return previous ? { past: history.past.slice(0, -1), present: previous, future: [history.present, ...history.future] } : history
}

export function redoDesignHistory(history: DesignHistoryV1): DesignHistoryV1 {
  const next = history.future[0]
  return next ? { past: [...history.past, history.present].slice(-HISTORY_LIMIT), present: next, future: history.future.slice(1) } : history
}
