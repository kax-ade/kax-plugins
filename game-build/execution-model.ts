export interface ExecutionBridge { connect(): Promise<unknown>; call(method: string, params?: unknown, options?: { timeoutMs: number }): Promise<unknown> }
export interface Check { id: string; title: string; program: string; args: string[]; timeoutMs: number }
export interface Part { id: string; title: string; prompt: string; owns: string[]; outcomes: string[] }
export interface RunSummary { id: string; title: string; revision: number; phase: string; message: string; workedMs: number; totalMs: number }
export interface Run extends Omit<RunSummary, "title" | "totalMs"> {
  judgments?: import("./proof-model.js").Judgment[];
  request: { title: string; prompt: string; vendor: string; model?: string; totalMs: number; wrapMs: number; parallelWorkers: number; mode: string; automaticLanding: boolean; checks: Check[] };
  root: { canonical: string }; originHead: string; originBranch: string;
  plan?: { summary: string; outcomes: string[]; parts: Part[] };
  tasks: { id: string; role: string; phase: string; part?: Part; sessionId?: string; error?: string; thread?: { worktree: string; base: string } }[];
  evidence: { commit: string; checkId: string; exitCode?: number; timedOut: boolean; unchanged: boolean; output: string; outputSha256: string; commandSha256: string; omittedBytes: number; elapsedMs: number }[];
  firstPassing?: string; latestPassing?: string; landed?: string; reviewedCommit?: string; review?: { complete: boolean; summary: string; repairs: { partId: string; prompt: string }[] };
  observedDelivery?: string;
  landingRepairs?: { operationId: string; source: string; destination: string; destinationBranch: string; stage: "preparing" | "prepared" | "accepting" | "accepted"; result?: string; thread?: { worktree: string; phase: string } }[];
  integration?: { worktree: string }; intent?: { kind: string; before: string; source: string; branch: string }; events: string[]; omittedEvents: number;
}
export function parseChecks(input: string): Check[] {
  const checks: unknown = JSON.parse(input);
  if (!Array.isArray(checks) || checks.length < 1 || checks.length > 8) throw new Error("Choose 1–8 executable checks with explicit arguments.");
  const ids = new Set<string>();
  return checks.map((raw: unknown) => {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Each check needs an executable, argument list and timeout.");
    const value = raw as Record<string, unknown>;
    if (Object.keys(value).some(key => !["id", "title", "program", "args", "timeoutMs"].includes(key))
      || typeof value.id !== "string" || !/^[a-zA-Z0-9_-]{1,64}$/.test(value.id) || ids.has(value.id)
      || typeof value.title !== "string" || !value.title.trim() || value.title.length > 200
      || typeof value.program !== "string" || !value.program.trim() || /[\0\r\n]/.test(value.program)
      || !Array.isArray(value.args) || value.args.length > 64 || value.args.some(arg => typeof arg !== "string" || arg.includes("\0") || arg.length > 8192)
      || typeof value.timeoutMs !== "number" || !Number.isInteger(value.timeoutMs) || value.timeoutMs < 1000 || value.timeoutMs > 600000) throw new Error("Each distinct check needs an executable, explicit argument list and a 1–600 second timeout.");
    ids.add(value.id); return value as unknown as Check;
  });
}
export function checkStatus(evidence: Run["evidence"][number]): string {
  return evidence.timedOut ? "Timed out" : !evidence.unchanged ? "Changed tracked files" : evidence.exitCode === 0 ? "Passed" : `Failed (${evidence.exitCode ?? "signal"})`;
}
