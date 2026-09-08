export const PLUGIN_ID = "gear-zero-sync";
export const EDITOR_ID = "gear-zero-sync.editor";
export const METHODS = ["status", "games.list", "presentation.localize", "auth.start", "auth.poll", "auth.logout", "project.inspect", "project.directories", "project.configure", "project.unbind", "task.start", "task.poll", "task.cancel", "conflict.read", "conflict.resolve", "recover", "publish", "open.room", "open.play"] as const;
export type Build = { kind: "godot" | "static" | "npm" | "pnpm"; outputDir: string };
export type CloudGame = { gameId: string; title: string; engine: string; updatedAt: string; busy: boolean; hasSource: boolean };
export type State = {
  titleHint?: string;
  presentation?: { title: string; language: string; description: string; localizedTitles: Record<string, string> } | null;
  projectId: string; build: Build; title: string; configured: boolean; server: string; phase: string;
  operation?: string | null; head?: string; binding?: { gameId: string; title?: string; roomPath: string; versionId?: string; pageUrl?: string };
  action?: string; error?: string; log: string[]; conflicts: string[]; serverJob?: string;
};
export type Reply = { localizedTitles?: Record<string, string>; items?: CloudGame[]; server?: string; accountId?: string; path?: string; directories?: string[]; truncated?: boolean; state?: State; files?: { path: string; size: number }[]; active?: boolean; taskId?: string; [key: string]: unknown };
