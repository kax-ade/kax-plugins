export const PLUGIN_ID = "cadre.game-export";
export const EDITOR_ID = "cadre.game-export.editor";
export type Entry = { path: string; bytes: number | null; reason: string };
export type Optimization = { path: string; beforeBytes: number; afterBytes: number; reason: string };
export type Review = { id: string; directory: string; included: Entry[]; excluded: Entry[]; rawBytes: number; zipBytes: number; sha256: string; slim?: boolean; capturedBytes?: number; optimizations?: Optimization[]; warnings?: string[] };
export type Bridge = { call(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<unknown> };
