export const PLUGIN_ID = "cadre.gear-zero-assets";
export const EDITOR_ID = "cadre.gear-zero-assets.editor";
export const METHODS = ["status", "view.open", "view.reset", "auth.start", "auth.poll", "auth.logout", "assets.list", "assets.search", "assets.detail", "assets.read", "assets.import", "wallet.read", "wallet.ledger", "assets.purchase", "generation.propose", "generation.builds", "generation.allowance", "generation.capabilities", "generation.operations", "generation.grant", "generation.revoke", "generation.submit", "generation.job"] as const;
export type Asset = {
  assetId: string; assetType: "3d_model" | "2d_image" | "audio" | "pbr_material";
  prompt: string | null; negativePrompt?: string | null; tags: string[]; gameRole: string | null;
  provider: string; format: string; filename: string; mime: string; sizeBytes: number; sha256: string;
  createdAt: string; animated: boolean; clipCount: number | null; rigType: string | null;
  downloadCoinCost?: number | null; ownedAs?: "made" | "bought" | null;
  hasThumbnail: boolean; hasPreview: boolean; reuseEnabled?: boolean;
};
export type AssetPage = { assets: Asset[]; nextCursor: string | null; reuseEnabled: boolean; searchMode?: string; limit?: number };
export type Account = { connected: boolean; server: string; accountId?: string; name?: string; canBrowseGeneratedAssets?: boolean; canGenerateAssets?: boolean; capabilities?: { generatedAssets?: number; assetGenerations?: number; coinBilling?: number; [key: string]: unknown } };
export type ImportResult = { path: string; assetId: string; sha256: string; alreadyImported: boolean };
export type Bytes = { bytes: ArrayBuffer; mime: string };
export type Bridge = { call(method: string, params?: unknown): Promise<unknown> };
// Shared account/network services and the cloud may return localized messages.
const errors: Record<string, string> = {
  ASSET_ACCESS_REQUIRED: "This account does not have access to the requested asset operation.",
  PURCHASE_REQUIRED: "Buy this asset explicitly before importing it.",
  PURCHASE_UNCERTAIN: "A purchase was submitted or interrupted. Refresh ownership or check Gear Zero. Cadre will not submit it again; no local refund is assumed.",
  PRICE_CHANGED: "The asset or price changed. Review it again before buying.",
  NOT_ENOUGH_COINS: "Your Gear Zero balance does not cover this purchase.",
  PRICE_UNAVAILABLE: "Gear Zero did not provide a valid download price. Import is unavailable.",
  SERVER_INVALID: "Select Staging, Production, Local development, or enter the Gear Zero Preview URL for this PR.",
  LOGIN_REQUIRED: "Connect to Gear Zero again.",
  desktop_login_required: "Connect to Gear Zero again.",
  NETWORK: "Unable to connect to Gear Zero. Please try again later.",
  SERVER_RESPONSE: "Gear Zero returned an invalid response. Please retry.",
  GEAR_ZERO_ERROR: "Gear Zero request failed. Please retry.",
  TASK_ACTIVE: "Stop the active Sync task before changing accounts.",
  TOO_LARGE: "Asset exceeds the 32 MiB limit.",
  DOWNLOAD_TIMEOUT: "The asset operation timed out. Check your connection and retry.",
  generated_asset_reuse_disabled: "Asset reuse is paused. You can still browse and preview.",
  generated_asset_too_large: "Asset exceeds the 32 MiB limit.",
  generated_asset_corrupt: "Asset verification failed. Please retry.",
  generated_asset_preview_too_large: "The preview image is too large.",
  generated_asset_preview_missing: "No preview image is available.",
  generated_asset_preview_invalid: "Unable to read this preview image.",
  generated_asset_storage_unavailable: "Asset storage is unavailable. Please retry.",
};
export function unwrap<T>(value: unknown, generation = false): T {
  const binary = value as { encoding?: string; bytes?: ArrayBuffer };
  const envelope = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer ? JSON.parse(new TextDecoder().decode(binary.bytes)) : value) as { ok: boolean; value: T; error?: { message: string; code: string } };
  if (!envelope?.ok) {
    const { code, message } = envelope?.error ?? {};
    const text = generation ? (message && !/\p{Script=Han}/u.test(message) ? message : "The generation operation failed. Read retained requests before starting different work.")
      : code && Object.hasOwn(errors, code) ? errors[code]
      : message && !/\p{Script=Han}/u.test(message) ? message : "Asset library request failed. Please retry.";
    throw Object.assign(new Error(text, { cause: envelope?.error }), { code });
  }
  return envelope.value;
}
