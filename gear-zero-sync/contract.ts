export const PLUGIN_ID = "gear-zero-sync";
export const EDITOR_ID = "gear-zero-sync.editor";
export const METHODS = ["status", "auth.start", "auth.poll", "auth.logout", "project.inspect", "project.configure", "project.unbind", "task.start", "task.poll", "task.cancel", "conflict.read", "conflict.resolve", "recover", "publish", "open.room", "open.play"] as const;
export type Build = { kind: "godot" | "static" | "npm" | "pnpm"; outputDir: string };
export type State = {
  projectId: string; build: Build; title: string; configured: boolean; server: string; phase: string;
  head?: string; binding?: { gameId: string; roomPath: string; versionId?: string; pageUrl?: string };
  error?: string; log: string[]; conflicts: string[]; serverJob?: string;
};
export type Reply = { state?: State; files?: { path: string; size: number }[]; active?: boolean; [key: string]: unknown };
