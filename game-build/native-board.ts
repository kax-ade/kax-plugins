import type {ProofReport,ProofFrame} from "./proof-model.js";
/** Native observations are supplied only by the fixed host reader, never a library import. */
import { record, text } from "./model.js";
import type { Run, RunSummary } from "./execution-model.js";
export interface NativeReport {
  version: 1; source: "native-execution";
  record: Run & { runtime: string; owner: string; machineId: string; control: string; planAccepted: boolean };
  custody: { id: string; generation: number; revision: number; runtimeOwner: string; phase: string; outcome: string | null; waitReason: Record<string, unknown> | null;
    clock: { worked_ms: number; active_sample_ms: number; uncertain: boolean }; spendableMs: number; wrapRequested: boolean; omittedEvents: number };
  versions: { commit: string; configuredChecksPassed: boolean; checks: { checkId: string; commandSha256: string; latestEvidenceIndex: number | null; definitionMatches: boolean }[] }[];
  requiredPartsIntegrated: boolean; integrationCheckpoint: string | null; landingReceiptMatches: boolean;
}
export interface NativeObservation { observedAt: string; complete: true; runs: RunSummary[]; selectedRunId?: string; report?: NativeReport; proofs?: ProofReport; proofFrames?: ProofFrame[]; proofError?: string; error?: string }
const PHASES = ["preparing", "planning", "awaiting-plan", "working", "waiting", "stopping", "conflict", "paused", "wrapping-up", "checking", "ready-to-land", "recovery-required", "closed"];
export function nativeRunId(raw: unknown): string {
  const id = text(raw, 36, "Native run identity");
  if (!/^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$/.test(id)) throw new Error("Invalid native run identity.");
  return id;
}
function number(raw: unknown, label: string): number { if (!Number.isSafeInteger(raw) || (raw as number) < 0) throw new Error(`Invalid native ${label}.`); return raw as number; }
function boolean(raw: unknown): void { if (typeof raw !== "boolean") throw new Error("Invalid native fact flag."); }
function array(raw: unknown, max: number): unknown[] { if (!Array.isArray(raw) || raw.length > max) throw new Error("Native fact collection exceeds its bound."); return raw; }
function member(raw: unknown, values: string[]): void { if (!values.includes(String(raw))) throw new Error("Invalid native state."); }
function digest(raw: unknown, commit = false): void { if (typeof raw !== "string" || !(commit ? /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/ : /^[a-f0-9]{64}$/).test(raw)) throw new Error("Invalid native revision/digest."); }
const optionalDigest = (raw: unknown) => { if (raw !== undefined && raw !== null) digest(raw, true); };
function part(raw: unknown): void {
  const p = record(raw); text(p.id, 64, "Part identity"); text(p.title, 200, "Part title"); text(p.prompt, 16_000, "Part prompt");
  for (const path of array(p.owns, 32)) text(path, 8192, "Ownership path");
  for (const outcome of array(p.outcomes, 16)) text(outcome, 2000, "Part outcome");
}
export function parseNativeRuns(raw: unknown): RunSummary[] {
  const seen = new Set<string>();
  return array(raw, 64).map(raw => {
    const row = record(raw), id = nativeRunId(row.id); if (seen.has(id)) throw new Error("Duplicate native run identity."); seen.add(id);
    text(row.title, 200, "Build title"); text(row.message, 8000, "Build message", true); member(row.phase, PHASES);
    for (const key of ["revision", "workedMs", "totalMs"]) number(row[key], key);
    return row as unknown as RunSummary;
  });
}
/** Reject malformed/oversized whole replies before interpreting any authoritative flags. */
export function parseNativeReport(raw: unknown, selected: string): NativeReport {
  if (new TextEncoder().encode(JSON.stringify(raw)).byteLength > 5 * 1024 * 1024) throw new Error("Native report exceeds its transfer bound.");
  const value = record(raw), r = record(value.record), custody = record(value.custody);
  if (value.version !== 1 || value.source !== "native-execution" || nativeRunId(r.id) !== selected) throw new Error("The native report names another run or source.");
  for (const key of ["runtime", "owner", "machineId"]) text(r[key], 256, key);
  text(record(r.root).canonical, 8192, "Native project root"); number(r.revision, "revision"); number(r.workedMs, "worked time");
  member(r.phase, PHASES); member(r.control, ["none", "stop", "wrap"]); boolean(r.planAccepted);
  const request = record(r.request); text(request.title, 200, "Build title"); text(request.prompt, 64_000, "Owner request");
  for (const key of ["totalMs", "wrapMs", "parallelWorkers"]) number(request[key], key);
  member(request.vendor, ["claude", "codex"]); member(request.mode, ["goal", "duration"]); boolean(request.automaticLanding);
  if (request.model !== undefined && request.model !== null) text(request.model, 256, "Model");
  const checks = array(request.checks, 8); if (!checks.length) throw new Error("Native report has no frozen checks.");
  const checkIds = new Set<string>();
  for (const raw of checks) { const check = record(raw); if (checkIds.has(String(check.id))) throw new Error("Duplicate native check identity."); checkIds.add(String(check.id)); for (const key of ["id", "title", "program"]) text(check[key], key === "program" ? 8192 : 200, key); for (const arg of array(check.args, 64)) text(arg, 8192, "Argument", true); number(check.timeoutMs, "check timeout"); }
  digest(r.originHead, true); text(r.originBranch, 1024, "Original branch");
  for (const key of ["firstPassing", "latestPassing", "landed", "reviewedCommit"]) optionalDigest(r[key]);
  if (r.plan !== undefined && r.plan !== null) { const plan = record(r.plan); text(plan.summary, 4000, "Plan summary"); for (const outcome of array(plan.outcomes, 16)) text(outcome, 2000, "Required outcome"); for (const p of array(plan.parts, 16)) part(p); }
  for (const raw of array(r.tasks, 128)) { const task = record(raw); nativeRunId(task.id); member(task.role, ["lead", "review", "worker", "repair"]); member(task.phase, ["prepared", "dispatching", "running", "settling", "completed", "failed", "uncertain", "integrated"]);
    if (task.part !== undefined && task.part !== null) part(task.part); if (task.sessionId !== undefined && task.sessionId !== null) nativeRunId(task.sessionId);
    if (task.error !== undefined && task.error !== null) text(task.error, 8000, "Task error", true);
    if (task.thread !== undefined && task.thread !== null) { const thread = record(task.thread); text(thread.worktree, 8192, "Retained worktree"); digest(thread.base, true); }
  }
  const evidence = array(r.evidence, 128);
  for (const raw of evidence) { const e = record(raw); digest(e.commit, true); text(e.checkId, 64, "Check identity"); digest(e.commandSha256); digest(e.outputSha256); text(e.output, 8192, "Check output", true); boolean(e.timedOut); boolean(e.unchanged); number(e.elapsedMs, "check duration"); number(e.omittedBytes, "omitted output"); if (e.exitCode !== undefined && e.exitCode !== null && !Number.isSafeInteger(e.exitCode)) throw new Error("Invalid check exit code."); }
  for (const event of array(r.events, 128)) text(event, 8000, "Event", true); number(r.omittedEvents, "omitted events"); text(r.message, 8000, "Message", true);
  if (r.review !== undefined && r.review !== null) { const review = record(r.review); boolean(review.complete); text(review.summary, 4000, "Review summary"); for (const raw of array(review.repairs, 16)) { const repair = record(raw); text(repair.partId, 64, "Repair part"); text(repair.prompt, 16_000, "Repair prompt"); } }
  nativeRunId(custody.id); text(custody.runtimeOwner, 256, "Custody runtime");
  for (const key of ["generation", "revision", "spendableMs", "omittedEvents"]) number(custody[key], key);
  member(custody.phase, ["reserved", "active", "waiting", "paused", "wrapping-up", "recovery-required", "closed"]);
  if (custody.outcome !== null) member(custody.outcome, ["stopped", "failed", "incomplete", "abandoned", "checked-and-landed"]);
  if (custody.waitReason !== null) { const reason = record(custody.waitReason); member(reason.kind, ["approval", "owner-decision", "build-repair", "provider-reset", "external-prerequisite"]); }
  const clock = record(custody.clock); number(clock.worked_ms, "custody worked time"); number(clock.active_sample_ms, "active sample"); boolean(clock.uncertain); boolean(custody.wrapRequested);
  const expected = new Set([r.originHead, ...evidence.map(rawEvidence => record(rawEvidence).commit), ...[r.firstPassing, r.latestPassing, r.landed, value.integrationCheckpoint].filter(sha => sha !== null && sha !== undefined)]);
  const definitions = new Map<string, string>(), commits = new Set<string>();
  for (const raw of array(value.versions, 134)) {
    const version = record(raw); digest(version.commit, true); boolean(version.configuredChecksPassed);
    if (commits.has(String(version.commit))) throw new Error("Duplicate native version identity."); commits.add(String(version.commit));
    const facts = array(version.checks, 8), seen = new Set<string>();
    if (facts.length !== checks.length) throw new Error("Native version lacks its frozen command bundle.");
    for (const rawCheck of facts) {
      const check = record(rawCheck); text(check.checkId, 64, "Check identity"); digest(check.commandSha256); boolean(check.definitionMatches);
      const earlierDefinition = definitions.get(String(check.checkId));
      if (earlierDefinition && earlierDefinition !== check.commandSha256) throw new Error("Native versions disagree on a frozen command definition.");
      definitions.set(String(check.checkId), String(check.commandSha256));
      if (!checkIds.has(String(check.checkId)) || seen.has(String(check.checkId))) throw new Error("Native version check identity does not match the frozen bundle."); seen.add(String(check.checkId));
      let latest: number | null = null;
      evidence.forEach((rawEvidence, index) => { const e = record(rawEvidence); if (e.commit === version.commit && e.checkId === check.checkId) latest = index; });
      if (check.latestEvidenceIndex !== latest) throw new Error("Native evidence reference is missing or superseded.");
      if (check.latestEvidenceIndex !== null) {
        const index = number(check.latestEvidenceIndex, "evidence reference");
        if (index >= evidence.length) throw new Error("Native evidence reference is unavailable.");
        const e = record(evidence[index]);
        if (e.commit !== version.commit || e.checkId !== check.checkId || check.definitionMatches !== (e.commandSha256 === check.commandSha256)) throw new Error("Native evidence reference names another command or version.");
      } else if (check.definitionMatches) throw new Error("Native command definition has no evidence.");
    }
    // Reject contradictory true flags; the Rust projection remains the source of the verdict.
    if (version.configuredChecksPassed && facts.some(rawFact => {
      const fact = record(rawFact), e = fact.latestEvidenceIndex === null ? undefined : record(evidence[fact.latestEvidenceIndex as number]);
      return !fact.definitionMatches || !e || e.exitCode !== 0 || e.timedOut || !e.unchanged;
    })) throw new Error("Native passing verdict contradicts its frozen command evidence.");
  }
  if (commits.size !== expected.size || [...expected].some(sha => !commits.has(String(sha)))) throw new Error("Native report lacks its complete retained version set.");
  for (const key of ["requiredPartsIntegrated", "landingReceiptMatches"]) boolean(value[key]); optionalDigest(value.integrationCheckpoint);
  return value as unknown as NativeReport;
}
/** Confirm the Rust-serialized frozen definition hashes before a host accepts native facts. */
export async function verifyNativeReport(report: NativeReport): Promise<void> {
  for (const check of report.record.request.checks) {
    const frozen = { id: check.id, title: check.title, program: check.program, args: check.args, timeoutMs: check.timeoutMs };
    const hash = [...new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(JSON.stringify(frozen))))].map(byte => byte.toString(16).padStart(2, "0")).join("");
    if (report.versions.some(version => version.checks.find(fact => fact.checkId === check.id)?.commandSha256 !== hash)) throw new Error("Native command definition digest does not match the frozen request.");
  }
}
/** Deterministic observed facts; no inferred start date, live preview, score or new budget. */
export function morningReport(report: NativeReport, observedAt: string): string {
  const r = report.record, c = report.custody;
  const lines = [`Observed coordinated build: ${r.request.title}`, `Observed at ${observedAt}; run ${r.id}; execution revision ${r.revision}; custody ${c.id}/${c.generation}/${c.revision}.`,
    `Project: ${r.root.canonical}`, `Owner request: ${r.request.prompt}`, `Execution: ${r.phase}; control ${r.control}; custody ${c.phase}; outcome ${c.outcome ?? "not closed"}.`,
    `Plan accepted: ${r.planAccepted}; required parts integrated: ${report.requiredPartsIntegrated}.`,
    `Original ceiling ${r.request.totalMs} ms; persisted worked ${c.clock.worked_ms} ms; spendable sample ${c.spendableMs} ms; clock uncertain ${c.clock.uncertain}.`,
    "The spendable value is an observed persisted sample; it does not authorize new work."];
  for (const outcome of r.plan?.outcomes ?? []) lines.push(`Required outcome: ${outcome}`);
  for (const task of r.tasks) lines.push(`Task ${task.id}: ${task.role}; ${task.part?.title ?? "lead/review"}; ${task.phase}; native session ${task.sessionId ?? "not admitted"}; owns ${(task.part?.owns ?? []).join(", ") || "not a worker seam"}${task.error ? `; ${task.error}` : ""}.`);
  lines.push(`Original revision: ${r.originHead}; last recorded integration checkpoint: ${report.integrationCheckpoint ?? "unavailable"}.`,
    `Retained first passing: ${r.firstPassing ?? "none"}; latest passing: ${r.latestPassing ?? "none"}.`,
    `Recorded landing: ${r.landed ?? "none"}; matching guarded landing receipt: ${report.landingReceiptMatches}.`);
  for (const version of report.versions) { lines.push(`Commit ${version.commit}: configured frozen command bundle ${version.configuredChecksPassed ? "passed" : "not established"}.`);
    for (const check of version.checks) { const e = check.latestEvidenceIndex === null ? undefined : r.evidence[check.latestEvidenceIndex]; lines.push(`  Check ${check.checkId}; definition ${check.commandSha256}; definition matches ${check.definitionMatches}; ${e ? `exit ${e.exitCode ?? "signal"}, timeout ${e.timedOut}, tracked tree unchanged ${e.unchanged}, output SHA256 ${e.outputSha256}, omitted output ${e.omittedBytes} bytes` : "evidence missing"}.`); }
  }
  if (c.waitReason) lines.push(`Wait: ${JSON.stringify(c.waitReason)}`);
  if (r.intent) lines.push(`Unsettled intent: ${JSON.stringify(r.intent)}`);
  if (r.review) lines.push(`Review: ${r.review.summary}; repair requests ${r.review.repairs.length}.`);
  lines.push(`Latest message: ${r.message}`, `Omitted historical events: execution ${r.omittedEvents}; custody ${c.omittedEvents}.`,
    "Configured command checks do not establish gameplay, visual judge scores, capture origin, phone performance or the currently playing version.",
    "This exported observation is not execution authority. Reimported external reports remain origin unverified.");
  return lines.join("\n");
}
