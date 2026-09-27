export const PLUGIN_ID = "cadre.gear-zero-help";
export const EDITOR_ID = "cadre.gear-zero-help.editor";
export const DELIVERY_EDITOR_ID = "cadre.gear-zero-help.delivery";
export const METHODS = ["status", "auth.start", "auth.poll", "auth.logout", "help.list", "help.detail", "help.profile", "help.claim", "help.release", "help.complete", "help.messages", "help.message", "help.attachment", "help.download", "help.forget", "help.project", "help.resume", "help.recover"] as const;
export const DELIVERY_METHODS = ["status", "auth.start", "auth.poll", "auth.logout", "project.inspect", "project.excludedStats", "project.directories", "project.configure", "scope.confirm", "task.start", "task.poll", "task.cancel", "conflict.read", "conflict.resolve", "recover", "open.room"] as const;
export type HelpRequest = { id: string; gameId: string; castleId: string; title: string; roomName: string; engine: string; description: string; status: string; helperId?: string; helperName?: string; summary: string; busy: boolean; createdAt: string; resultVersionId?: string; requesterId?: string; requester?: { displayName: string | null; avatarSeed?: string | null }; bountyCoins?: number; settlementStatus?: "free" | "held" | "paid" | "refunded" };
export type * from "../gear-zero-shared/types.js";
