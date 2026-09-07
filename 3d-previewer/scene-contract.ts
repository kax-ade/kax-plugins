export const SCENE_METHODS = ["scene.list", "scene.preview", "scene.cancel", "scene.groups", "scene.group.save"] as const;
export interface SceneRef { projectId: string; path: string; name: string; isMain: boolean }
export interface SceneNode { path: string; name: string; type: string; meshes: number; visible: boolean; materials: string[]; instances?: number; meshKind?: string; position?: number[] }
export const ASSET_CATEGORIES = { vegetation: "树木与植被", props: "道具与机关", architecture: "建筑", terrain: "地形与水面", unorganized: "未整理" } as const;
export type AssetCategory = keyof typeof ASSET_CATEGORIES;
export interface SceneGroup { name: string; nodes: string[]; fingerprint: string; category?: AssetCategory }
export interface ScenePreview { file: string; fingerprint: string; nodes: SceneNode[]; total: number; next: number | null; warnings: string[]; groups: SceneGroup[]; scripts: string[] }
export type SceneEnvelope<T> = { ok: true; value: T } | { ok: false; error: { message: string } };
