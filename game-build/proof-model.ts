import { record, text } from "./model.js";
import { nativeRunId } from "./native-board.js";

export interface CaptureFrame { id: string; sha256: string; bytes: number; width: number; height: number; capturedAt: number; actionIndex: number }
export interface CaptureReceipt {
  id: string; state: string;
  scope: { projectRoot: string; ownerId: string; machineId: string; sessionId: string | null };
  source: { artifactId: string; originRoot: string; exactBuild: { requestedRoot: string; checkoutHead: string; inputTree: string; outputRevision: string } | null; revision: string; gitCommit: string | null; observedHead: string | null; directory: string; entry: string };
  frames: CaptureFrame[]; latestFrame: string | null;
}
export interface CaptureFact {
  receiptId: string; frameId: string; artifactId: string; gitCommit: string;
  sourceSha256: string; pngSha256: string; width: number; height: number; bytes: number; capturedAt: string;
}
export interface Judgment {
  id: string; state: "quoted" | "running" | "complete" | "failed" | "cancelled" | "uncertain";
  provider: "claude"; providerVersion: string; requestedModel: string; actualModel: string | null;
  target: CaptureFact; build: CaptureFact; rubric: string; prompt: string; promptSha256: string;
  rawReply: string; rawReplySha256: string;
  appraisal: { scores: { key: string; score: number | null; reason: string }[]; summary: string; uncertainty: string } | null;
  error: string | null;
}
export interface ProofReport {
  version: 1; source: "native-capture"; runId: string; revision: number;
  captures: CaptureReceipt[];
  workers: { taskId: string; receiptId: string; frameId: string; sourceSha256: string }[];
  judgments: Judgment[];
}
export interface ProofFrame { receiptId: string; frameId: string; sha256: string; png: string }
const digest = (raw: unknown): string => { if (typeof raw !== "string" || !/^[a-f0-9]{64}$/.test(raw)) throw new Error("Invalid native proof digest."); return raw; };
const collection = (raw: unknown, max: number): unknown[] => { if (!Array.isArray(raw) || raw.length > max) throw new Error("Native proof collection exceeds its bound."); return raw; };
function number(raw: unknown, max = Number.MAX_SAFE_INTEGER): number { if (!Number.isSafeInteger(raw) || (raw as number) < 0 || (raw as number) > max) throw new Error("Invalid native proof measurement."); return raw as number; }
function fact(raw: unknown): void {
  const value = record(raw); for (const key of ["receiptId", "frameId", "artifactId"]) nativeRunId(value[key]);
  if (typeof value.gitCommit !== "string" || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value.gitCommit)) throw new Error("Judge capture has no exact Git revision.");
  digest(value.sourceSha256); digest(value.pngSha256); number(value.bytes, 2 * 1024 * 1024); number(value.width, 8192); number(value.height, 8192); text(value.capturedAt, 256, "Capture time");
}
export function parseJudgment(raw: unknown): Judgment {
  const value = record(raw); nativeRunId(value.id);
  if (!["quoted", "running", "complete", "failed", "cancelled", "uncertain"].includes(String(value.state)) || value.provider !== "claude") throw new Error("Unsupported native judge state/provider.");
  for (const [key, max] of [["providerVersion", 256], ["requestedModel", 200], ["rubric", 4000], ["prompt", 65536]] as const) text(value[key], max, key);
  if (value.actualModel !== null) text(value.actualModel, 200, "Actual model");
  text(value.rawReply, 32000, "Raw judge reply", true); digest(value.promptSha256); digest(value.rawReplySha256);
  fact(value.target); fact(value.build);
  if (value.error !== null) text(value.error, 4000, "Judge error");
  if (value.state === "complete") {
    const validateAppraisal = (raw: unknown) => {
      const appraisal = record(raw); text(appraisal.summary, 4000, "Appraisal"); text(appraisal.uncertainty, 4000, "Uncertainty");
      const keys = new Set(["visual-match", "readability", "feedback", "interaction-evidence"]), scores = collection(appraisal.scores, 4);
      if (scores.length !== 4) throw new Error("Incomplete native judge rubric.");
      for (const rawScore of scores) { const score = record(rawScore); if (!keys.delete(String(score.key))) throw new Error("Duplicate/unknown native rubric criterion."); if (score.score !== null) number(score.score, 5); text(score.reason, 2000, "Score reason"); }
      return appraisal;
    };
    const appraisal = validateAppraisal(value.appraisal);
    const rawAppraisal = validateAppraisal(JSON.parse(value.rawReply as string));
    const comparison = (app: Record<string, unknown>) => JSON.stringify({ summary: app.summary, uncertainty: app.uncertainty, scores: collection(app.scores, 4).map(raw => { const s = record(raw); return [s.key, s.score, s.reason]; }) });
    if (value.error !== null || comparison(rawAppraisal) !== comparison(appraisal)) throw new Error("Native appraisal disagrees with its retained reply.");
  } else if (value.appraisal !== null) throw new Error("Incomplete native judge has scores.");
  return value as unknown as Judgment;
}
export function parseProofReport(raw: unknown, run: string): ProofReport {
  const value = record(raw); if (value.version !== 1 || value.source !== "native-capture" || nativeRunId(value.runId) !== run) throw new Error("Native proofs name another build."); number(value.revision);
  const seen = new Set<string>();
  for (const rawReceipt of collection(value.captures, 64)) {
    const receipt = record(rawReceipt), id = nativeRunId(receipt.id), scope = record(receipt.scope), source = record(receipt.source);
    if (seen.has(id)) throw new Error("Duplicate native receipt."); seen.add(id);
    if (!["queued", "running", "completed", "failed", "cancelled", "interrupted"].includes(String(receipt.state))) throw new Error("Invalid native capture state.");
    for (const key of ["projectRoot", "ownerId", "machineId"]) text(scope[key], key === "projectRoot" ? 8192 : 256, key);
    if (scope.sessionId !== null) text(scope.sessionId, 256, "Native session");
    nativeRunId(source.artifactId); digest(source.revision); text(source.originRoot, 8192, "Original source root");
    if (source.originRoot !== scope.projectRoot) throw new Error("Native source origin differs from its project scope.");
    if (source.gitCommit !== null) { const exact = record(source.exactBuild); if (exact.requestedRoot !== scope.projectRoot || exact.checkoutHead !== source.gitCommit || exact.outputRevision !== source.revision || typeof exact.inputTree !== "string" || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(exact.inputTree)) throw new Error("Native exact build proof differs from its source."); }
    else if (source.exactBuild !== null) throw new Error("Native build provenance has no exact commit."); text(source.directory, 8192, "Source directory"); text(source.entry, 512, "Source entry");
    for (const key of ["gitCommit", "observedHead"]) if (source[key] !== null && (typeof source[key] !== "string" || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(source[key] as string))) throw new Error("Invalid source revision.");
    const frames = new Set<string>();
    for (const rawFrame of collection(receipt.frames, 8)) { const frame = record(rawFrame), id = nativeRunId(frame.id); if (frames.has(id)) throw new Error("Duplicate native frame."); frames.add(id); digest(frame.sha256); number(frame.bytes, 2 * 1024 * 1024); number(frame.width, 8192); number(frame.height, 8192); number(frame.capturedAt); number(frame.actionIndex, 2048); }
    if (receipt.latestFrame !== null && !frames.has(nativeRunId(receipt.latestFrame))) throw new Error("Latest native frame is absent.");
  }
  for (const rawWorker of collection(value.workers, 48)) { const worker = record(rawWorker); nativeRunId(worker.taskId); const receipt = (value.captures as CaptureReceipt[]).find(r => r.id === worker.receiptId); if (!receipt || receipt.state !== "running" || !receipt.frames.some(f => f.id === worker.frameId) || receipt.source.revision !== worker.sourceSha256) throw new Error("Native worker screen is not in the joined receipt set."); }
  for (const judgment of collection(value.judgments, 16)) parseJudgment(judgment);
  return value as unknown as ProofReport;
}
export function judgmentTotal(judgment: Judgment): number | null {
  return judgment.state === "complete" && judgment.appraisal?.scores.every(score => score.score !== null)
    ? judgment.appraisal.scores.reduce((total, score) => total + (score.score ?? 0), 0) : null;
}
/** Called by the fixed host, before returning any PNG to the plugin's document. */
export async function verifyProofFrame(raw: unknown, receiptId: string, frameId: string): Promise<ProofFrame> {
  const value = record(raw); if (value.receiptId !== receiptId || value.frameId !== frameId) throw new Error("Native frame identity changed.");
  digest(value.sha256); if (typeof value.png !== "string" || value.png.length > 2_796_204 || value.png.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(value.png)) throw new Error("Native PNG exceeds its transfer bound.");
  const bytes = Uint8Array.from(atob(value.png), char => char.charCodeAt(0));
  if (bytes.length < 24 || bytes.length > 2 * 1024 * 1024) throw new Error("Invalid native PNG header.");
  const remainder = bytes.length % 3 || 3;
  if (btoa(String.fromCharCode(...bytes.subarray(bytes.length - remainder))) !== value.png.slice(-4)) throw new Error("Noncanonical native PNG encoding.");
  const view = new DataView(bytes.buffer), width = view.getUint32(16), height = view.getUint32(20);
  if (!width || !height || width > 8192 || height > 8192 || width * height > 16_777_216) throw new Error("Native PNG dimensions exceed their bound.");
  if (![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82].every((n, i) => bytes[i] === n)) throw new Error("Native frame is not PNG.");
  const actual = [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))].map(b => b.toString(16).padStart(2, "0")).join("");
  if (actual !== value.sha256) throw new Error("Native frame digest does not match its bytes.");
  return value as unknown as ProofFrame;
}

/** Verify text provenance before publishing native judgments or presenting paid-turn consent. */
export async function verifyJudgment(judgment: Judgment): Promise<void> {
  const sha = async (text: string) => [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)))].map(n => n.toString(16).padStart(2,"0")).join("");
  if (await sha(judgment.prompt) !== judgment.promptSha256 || await sha(judgment.rawReply) !== judgment.rawReplySha256) throw new Error("Native judgment text disagrees with its provenance digest.");
}
export async function verifyProofReport(report: ProofReport): Promise<void> {
  await Promise.all(report.judgments.map(verifyJudgment));
}
