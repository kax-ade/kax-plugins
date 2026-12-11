export const PLUGIN_ID = "kax.gear-zero-sync";
export const EDITOR_ID = "kax.gear-zero-sync.editor";
export const METHODS = ["status", "games.list", "games.get", "cover.upload", "auth.start", "auth.poll", "auth.logout", "project.inspect", "project.excludedStats", "project.directories", "project.configure", "project.bind", "project.unbind", "scope.confirm", "task.start", "task.poll", "task.cancel", "merge.apply", "merge.undo", "conflict.read", "conflict.resolve", "recover", "open.room"] as const;
export type * from "../gear-zero-shared/types.js";
