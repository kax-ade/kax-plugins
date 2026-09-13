export const PLUGIN_ID = "gear-zero-assets";
export const EDITOR_ID = "gear-zero-assets.editor";
export const METHODS = ["status", "view.open", "view.reset", "auth.start", "auth.poll", "auth.logout", "assets.list", "assets.search", "assets.detail", "assets.read", "assets.import"] as const;
export type Asset = {
  assetId: string; assetType: "3d_model" | "2d_image" | "audio" | "pbr_material";
  prompt: string | null; negativePrompt?: string | null; tags: string[]; gameRole: string | null;
  provider: string; format: string; filename: string; mime: string; sizeBytes: number; sha256: string;
  createdAt: string; animated: boolean; clipCount: number | null; rigType: string | null;
  hasThumbnail: boolean; hasPreview: boolean; reuseEnabled?: boolean;
};
export type AssetPage = { assets: Asset[]; nextCursor: string | null; reuseEnabled: boolean; searchMode?: string; limit?: number };
export type Account = { connected: boolean; server: string; accountId?: string; name?: string; canBrowseGeneratedAssets?: boolean; capabilities?: { generatedAssets?: number } };
export type ImportResult = { path: string; assetId: string; sha256: string; alreadyImported: boolean };
export type Bytes = { bytes: ArrayBuffer; mime: string };
export type Bridge = { call(method: string, params?: unknown): Promise<unknown> };
export function unwrap<T>(value: unknown): T {
  const binary = value as { encoding?: string; bytes?: ArrayBuffer };
  const envelope = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer ? JSON.parse(new TextDecoder().decode(binary.bytes)) : value) as { ok: boolean; value: T; error?: { message: string; code: string } };
  if (!envelope?.ok) throw Object.assign(new Error(envelope?.error?.message ?? "资产库请求失败。"), {code:envelope?.error?.code});
  return envelope.value;
}
