export interface Capture { revision: string; directory: string; entry: string; files: number; bytes: number }
export interface Run { id: string; state: "running" | "stopped"; capture: Capture; stale: boolean }
export type Envelope<T> = {ok: true; value: T} | {ok: false; error: {code: string; message: string}};
export interface Viewport { x: number; y: number; width: number; height: number; visible: boolean }
