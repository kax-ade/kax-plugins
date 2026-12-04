export type Phase = "preparing" | "ready" | "dispatching" | "working" | "checkpointing" | "recovery-required" | "resolved" | "deleted";
export interface Turn { id: string; prompt: string; before: string; after?: string; changed: string[]; sessionId?: string; outcome: string }
export interface Thread {
  id: string; title: string; revision: number; phase: Phase; branch: string; worktree: string;
  worktreeIdentity?: { canonical: string };
  vendor: string; model?: string; turns: Turn[]; notes: { sequence: number; kind: string; text: string }[];
  landing?: { id: string; destination: string; destinationBranch: string; source: string; applied: boolean };
  error?: string;
}
export interface Project { threads: Thread[] }
export interface CoordinatorBridge { connect(): Promise<unknown>; call(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<unknown> }

export interface NestedSnapshot {
  id: string; phase: "preparing" | "reviewed" | "accepted" | "landing-intent" | "backups-moved" | "index-converted" | "files-installed" | "refs-published" | "applied" | "restored";
  before: string; branch: string; commit?: string; worktree: string;
  repositories: { path: string; head: string; branch?: string; gitlink?: string }[];
  intent?: { source: string; originalIndex: string; originalIndexSha256: string };
}
export interface NestedInspection {
  snapshot?: NestedSnapshot; classification: string; detail: string; backups: [string, string, string][];
}
