export interface Capture { revision: string; directory: string; entry: string; files: number; bytes: number }
export interface Run { id: string; state: "running" | "stopped"; capture: Capture; stale: boolean }
export type Envelope<T> = {ok: true; value: T} | {ok: false; error: {code: string; message: string}};
export interface Viewport { x: number; y: number; width: number; height: number; visible: boolean }
export type BuildState = "starting" | "running" | "capturing" | "ready" | "publishing" | "published" | "failed" | "cancelled" | "uncertain";
export interface BuildStatus {
  id: string; state: BuildState; output: {text: string; truncated: boolean};
  error: string | null; exitCode: number | null; capture: Capture | null;
}
export type RecordedInput =
  | {kind: "key"; atMs: number; key: string; pressed: boolean}
  | {kind: "pointer"; atMs: number; phase: "down" | "up" | "move"; x: number; y: number; button: number};
export interface InputRecording { schemaVersion: 1; durationMs: number; complete: boolean; events: RecordedInput[] }
