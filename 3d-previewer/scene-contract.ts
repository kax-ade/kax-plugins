export const SCENE_METHODS = ["scene.list", "scene.preview", "scene.cancel", "scene.groups", "scene.group.save"] as const;
export interface SceneRef { projectId: string; path: string; name: string; isMain: boolean }
export interface SceneNode { path: string; name: string; type: string; meshes: number; visible: boolean; materials: string[]; instances?: number; meshKind?: string; position?: number[] }
export interface SceneGroup { name: string; nodes: string[]; fingerprint: string }
export interface ScenePreview { file: string; fingerprint: string; nodes: SceneNode[]; total: number; next: number | null; warnings: string[]; groups: SceneGroup[]; scripts: string[] }
export type SceneEnvelope<T> = { ok: true; value: T } | { ok: false; error: { message: string } };
