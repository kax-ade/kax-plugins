export const GODOT_PLAY_PLUGIN_ID = "cadre.godot-play";
export const GODOT_PLAY_EDITOR_CONTRIBUTION = "cadre.godot-play.editor";
export const GODOT_PLAY_SERVICE_CONTRIBUTION = "cadre.godot-play.service";
export const GODOT_PLAY_METHODS = ["status", "project.list", "scene.list", "values.read", "run.start", "run.stop", "run.poll"] as const;
export type GodotPlayMethod = typeof GODOT_PLAY_METHODS[number];
export const GODOT_PLAY_WRITE_METHODS: ReadonlySet<GodotPlayMethod> = new Set(["run.start", "run.stop", "run.poll"]);
export const GODOT_PLAY_HOST_CAPABILITIES = "host.capabilities";
export const GODOT_PLAY_HOST_VIEWPORT = "host.viewport";
export const GODOT_PLAY_POLL_MS = 2_000;
export const GODOT_PLAY_LEASE_MS = 10_000;

export interface GodotPlayStatus { available: boolean; version?: string; executable?: string; error?: string }
/** IDs are workspace-relative directories; the workspace root is ".". Discovery writes no files. */
export interface GodotPlayProject { id: string; name: string; relativePath: string; mainScene?: string }
export interface GodotPlayScene { path: string; name: string; isMain: boolean }
export type GodotPlayValue = { path: string; key: string; name: string | null; value: number | boolean | string; min?: number; max?: number; step?: number; unit: string | null; note: string | null; when: "live" | "restart"; choices?: string[] };
export type GodotPlayValueGroup = { id: string; name: string | null; values: GodotPlayValue[] };
export interface GodotPlayValues { file: "data/values.json" | "public/data/values.json" | null; version: string | null; groups: GodotPlayValueGroup[]; problem: "not-json" | "not-object" | "too-large" | null }
export type GodotPlayRunState = "starting" | "running" | "stopped" | "exited" | "failed";
export interface GodotPlayRun {
  id: string;
  state: GodotPlayRunState;
  projectId: string;
  scenePath?: string;
  error?: string;
  exitCode?: number;
}
export interface GodotPlayLog { cursor: number; stream: "stdout" | "stderr"; text: string }
export interface GodotPlayPoll { run: GodotPlayRun; logs: GodotPlayLog[]; cursor: number; truncated?: boolean }
export interface GodotPlayCapabilities { native: boolean; canWrite: boolean; reason?: string; workspacePath?: string }
/** CSS-pixel coordinates relative to the iframe viewport. Only a hint: the host clips and translates it. */
export interface GodotPlayViewport { x: number; y: number; width: number; height: number; visible: boolean }
export interface GodotPlayViewportRequest { runId?: string; viewport: GodotPlayViewport }
export type GodotPlayEnvelope<T = unknown> =
  | { ok: true; value: T }
  | { ok: false; error: { code: string; message: string; recoverable?: boolean } };

/** The host supplies workspace, role and bridge instanceId; frame params cannot choose them. */
export interface GodotPlayRequests {
  status: Record<string, never>;
  "project.list": Record<string, never>;
  "scene.list": { projectId: string };
  "values.read": { projectId: string };
  "run.start": { projectId: string; scenePath?: string };
  "run.stop": { runId: string };
  "run.poll": { runId: string; cursor: number };
}
export interface GodotPlayResponses {
  status: GodotPlayStatus;
  "project.list": { projects: GodotPlayProject[] };
  "scene.list": { scenes: GodotPlayScene[] };
  "values.read": GodotPlayValues;
  "run.start": { run: GodotPlayRun };
  "run.stop": { run: GodotPlayRun };
  "run.poll": GodotPlayPoll;
}
