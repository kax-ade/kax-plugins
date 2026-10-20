/**
 * The methods every Unreal service that starts logged runs answers the same way: list them, read
 * one's state, page its log, reduce it to diagnostics, cancel it. `cadre.unreal-build` and
 * `cadre.unreal-test` each take these with their own `kinds`, so a build tool never reports a test
 * pass and the other way round.
 */
import { DiagnosticParser, selectDiagnostics } from "./diagnostics.mjs";
import { redactDeep } from "./redact.mjs";
import { cancelRun, forEachLogLine, isActive, listRuns, readLog, readRun, runsDir, tailLog } from "./runs.mjs";
import { fail, workspaceRoot } from "./workspace.mjs";

const parsedCache = new Map();

/**
 * A run's log reduced to diagnostics -- every line of it, streamed through the parser rather than
 * read whole -- and reparsed only when the log has grown since.
 */
export async function runDiagnostics(workspace, run) {
  const dir = await runsDir(workspace);
  const key = `${dir}|${run.id}`;
  const cached = parsedCache.get(key);
  if (cached && cached.bytes === run.logBytes) return cached.parsed;
  const parser = new DiagnosticParser({ root: await workspaceRoot(workspace), engineRoot: run.details?.engineRoot });
  await forEachLogLine(dir, run.id, (line) => parser.feed(line));
  const parsed = parser.finish();
  parsedCache.set(key, { bytes: run.logBytes, parsed });
  if (parsedCache.size > 64) parsedCache.delete(parsedCache.keys().next().value);
  return parsed;
}

/** The run a call means: `runId` when given, else the newest run of these kinds (for the project, when named). */
export async function pickRun(workspace, params, kinds) {
  const dir = await runsDir(workspace);
  if (params.runId !== undefined) {
    const run = await readRun(dir, params.runId);
    if (!kinds.includes(run.kind)) fail("WRONG_KIND", `${run.id} is a ${run.kind} run, not one of ${kinds.join("/")}.`);
    return run;
  }
  const runs = (await listRuns(dir)).filter((r) => kinds.includes(r.kind) && (!params.projectId || r.projectId === params.projectId));
  if (runs.length === 0) fail("NO_RUNS", `There is no ${kinds.join(" or ")} run in this workspace yet.`);
  return runs[0];
}

/** A compact view of a run for a status line: state, elapsed, progress, counts, its verdict. */
export async function runSummary(workspace, run, { tail = 0 } = {}) {
  const parsed = await runDiagnostics(workspace, run);
  const summary = {
    run,
    errors: parsed.summary.errors,
    warnings: parsed.summary.warnings,
    ...(parsed.summary.firstError ? { firstError: parsed.summary.firstError } : {}),
    ...(parsed.progress ? { progress: parsed.progress } : {}),
    ...(parsed.result ? { result: parsed.result } : {}),
  };
  if (tail > 0) summary.tail = (await tailLog(await runsDir(workspace), run.id, tail)).lines;
  if (isActive(run)) summary.next = "Still running. Poll again in a little while; there is no need to start it again.";
  return summary;
}

export function runHandlers(kinds) {
  const params = (request) => request.body?.params ?? {};
  // A tool's log carries whatever the tool printed -- an editor that crashed prints the machine's
  // and account's identifiers -- so every answer here is redacted on its way out.
  const handlers = {
    async "run.list"(request) {
      const p = params(request);
      const dir = await runsDir(request.workspace);
      const runs = (await listRuns(dir)).filter((r) => kinds.includes(r.kind) && (!p.projectId || r.projectId === p.projectId));
      const limit = Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, 30)) : 10;
      return { runs: runs.slice(0, limit) };
    },
    async "run.status"(request) {
      const p = params(request);
      const run = await pickRun(request.workspace, p, kinds);
      return runSummary(request.workspace, run, { tail: Number.isInteger(p.tail) ? Math.max(0, Math.min(p.tail, 200)) : 15 });
    },
    async "run.errors"(request) {
      const p = params(request);
      const run = await pickRun(request.workspace, p, kinds);
      const parsed = await runDiagnostics(request.workspace, run);
      const severity = ["error", "warning", "all"].includes(p.severity) ? p.severity : "error";
      const origin = ["project", "engine", "other"].includes(p.origin) ? p.origin : undefined;
      const limit = Number.isInteger(p.limit) ? p.limit : 50;
      const picked = selectDiagnostics(parsed, { severity, origin, limit });
      return {
        run,
        summary: parsed.summary,
        ...(parsed.result ? { result: parsed.result } : {}),
        diagnostics: picked.diagnostics,
        ...(picked.truncated ? { truncated: picked.truncated } : {}),
        ...(parsed.summary.notKept ? { notKept: parsed.summary.notKept } : {}),
        ...(isActive(run) ? { note: "The run is still going; more may follow." } : {}),
      };
    },
    async "run.log"(request) {
      const p = params(request);
      const run = await pickRun(request.workspace, p, kinds);
      const page = await readLog(await runsDir(request.workspace), run.id, Number.isInteger(p.cursor) ? p.cursor : 0, Number.isInteger(p.maxBytes) ? p.maxBytes : undefined);
      return page;
    },
    async "run.cancel"(request) {
      if (!request.can_write) fail("FORBIDDEN", "Cancelling a run needs write access to this workspace.");
      const p = params(request);
      if (p.runId === undefined) fail("INVALID_PARAMS", "runId is required to cancel.");
      const run = await pickRun(request.workspace, p, kinds);
      return { run: await cancelRun(await runsDir(request.workspace), run.id) };
    },
  };
  return Object.fromEntries(Object.entries(handlers).map(([op, handle]) => [op, async (request) => redactDeep(await handle(request))]));
}
