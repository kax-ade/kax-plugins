/**
 * `cadre.unreal-test`: the editor's automation tests, run headlessly as logged runs.
 *
 *   UnrealEditor-Cmd <project> -ExecCmds="Automation RunTests <filter>" -TestExit="Automation Test Queue Empty"
 *     -ReportExportPath=<run>/report -unattended -nopause -nullrhi -nosplash -NoSound -stdout -FullStdOutLogOutput
 *
 * The run is the same shape as a build's (`unreal-shared/runs.mjs`), so a test pass is started,
 * polled and cancelled the same way. What this adds is reading the result: per test, pass or fail,
 * with the failure's message, file and line (`results.mjs`). That closes the loop the issue asks
 * for -- change, build, test, read the real failure.
 */
import { existsSync } from "node:fs";
import { join } from "node:path";
import { hostPlatform, requireTool, resolveEngine, spawnSpec } from "../unreal-shared/engine.mjs";
import { toolEnvironment } from "../unreal-shared/environment.mjs";
import { defaultTarget, listTargets } from "../unreal-shared/project.mjs";
import { runDiagnostics, runHandlers } from "../unreal-shared/run-handlers.mjs";
import { forEachLogLine, isActive, listRuns, runsDir, startRun } from "../unreal-shared/runs.mjs";
import { fail, resolveProject } from "../unreal-shared/workspace.mjs";
import { logResults, logTestNames, readReport, selectResults } from "./results.mjs";

export const KINDS = ["test", "test-list"];
const FILTER = /^[A-Za-z0-9_.+ -]{1,512}$/;
const params = (request) => request.body?.params ?? {};

/** Where the editor's build receipt for the project's Editor target would be. */
function editorReceipt(project, targets) {
  return join(project.dir, "Binaries", hostPlatform(), `${defaultTarget(targets, project, "Editor")}.target`);
}

async function prepare(request) {
  const p = params(request);
  const project = await resolveProject(request.workspace, p.projectId);
  const engine = await resolveEngine(project, request.body?.config ?? {});
  return { p, project, engine };
}

/** A finished or running test run read into results, from its report when it wrote one. */
async function resultsOf(workspace, run) {
  const dir = await runsDir(workspace);
  const report = await readReport(join(dir, run.id, "report")).catch((error) => ({ error: error.message }));
  if (report && !report.error) return report;
  const results = logResults();
  await forEachLogLine(dir, run.id, (line) => results.feed(line));
  const fromLog = results.finish();
  if (report?.error) fromLog.reportError = `The report could not be read: ${report.error}`;
  return fromLog;
}

export const handlers = {
  async status(request) {
    const { project, engine } = await prepare(request);
    const targets = await listTargets(project);
    const hasCode = Array.isArray(project.descriptor.Modules) && project.descriptor.Modules.length > 0;
    const runs = (await listRuns(await runsDir(request.workspace))).filter((r) => r.projectId === project.id);
    return {
      projectId: project.id,
      engine: { version: engine.version, root: engine.root, editorCmd: engine.tools.editorCmd ?? null },
      editorBuilt: !hasCode || existsSync(editorReceipt(project, targets)),
      ...(runs.find(isActive) ? { activeRun: runs.find(isActive) } : {}),
      lastTestRun: runs.find((r) => r.kind === "test" && !isActive(r)),
    };
  },

  async "tests.run"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Running tests needs write access to this workspace: the editor runs the project's code.");
    const { p, project, engine } = await prepare(request);
    const editorCmd = requireTool(engine, "editorCmd");
    const listOnly = p.listOnly === true;
    const filter = p.filter ?? (listOnly ? undefined : project.name);
    if (filter !== undefined && (typeof filter !== "string" || !FILTER.test(filter))) {
      fail("INVALID_PARAMS", "filter is a test name prefix such as MyGame or Project.Functional; join several with +.");
    }
    const targets = await listTargets(project);
    const hasCode = Array.isArray(project.descriptor.Modules) && project.descriptor.Modules.length > 0;
    if (hasCode && !existsSync(editorReceipt(project, targets))) {
      fail("EDITOR_NOT_BUILT", `${project.name}'s editor target is not built for ${hostPlatform()}, so the editor cannot load its modules unattended. Build ${defaultTarget(targets, project, "Editor")} first (unreal_build__build), then run the tests.`);
    }
    const timeoutMinutes = Number.isInteger(p.timeoutMinutes) ? Math.max(1, Math.min(p.timeoutMinutes, 600)) : undefined;
    const exec = listOnly ? "Automation List;Quit" : `Automation RunTests ${filter}`;
    const run = await startRun(request.workspace, {
      kind: listOnly ? "test-list" : "test",
      label: listOnly ? `List ${project.name}'s automation tests` : `Test ${filter}`,
      projectId: project.id,
      command: (runPath) => spawnSpec(editorCmd, [
        project.file,
        `-ExecCmds=${exec}`,
        ...(listOnly ? [] : ["-TestExit=Automation Test Queue Empty", `-ReportExportPath=${join(runPath, "report")}`]),
        "-unattended", "-nopause", "-nullrhi", "-nosplash", "-NoSound", "-stdout", "-FullStdOutLogOutput",
        ...(timeoutMinutes ? [`-TimeLimit=${timeoutMinutes * 60}`] : []),
      ]),
      cwd: project.dir,
      env: toolEnvironment(),
      exclusive: `project:${project.id}`,
      details: { engineRoot: engine.root, engineVersion: engine.version, filter: filter ?? null, listOnly },
    });
    return { run, next: `Poll unreal_test__test_status with runId ${run.id} every 15-30 seconds; when it has finished, ${listOnly ? "unreal_test__list_tests" : "unreal_test__last_run"} reads it.` };
  },

  async "tests.results"(request) {
    const p = params(request);
    const dir = await runsDir(request.workspace);
    let run;
    if (p.runId !== undefined) {
      run = (await listRuns(dir)).find((r) => r.id === p.runId);
      if (!run || run.kind !== "test") fail("RUN_NOT_FOUND", `${p.runId} is not a test run in this workspace.`);
    } else {
      run = (await listRuns(dir)).find((r) => r.kind === "test" && (!p.projectId || r.projectId === p.projectId));
      if (!run) fail("NO_RUNS", "No test run in this workspace yet. Start one with unreal_test__run_tests.");
    }
    const all = await resultsOf(request.workspace, run);
    const results = selectResults(all, {
      only: ["all", "failed", "passed"].includes(p.only) ? p.only : "all",
      filter: typeof p.filter === "string" ? p.filter : undefined,
      limit: Number.isInteger(p.limit) ? p.limit : 100,
    });
    // The verdict comes from every test, not from the page `only`/`filter` selected.
    const verdict = testVerdict(run, all);
    const out = { run, ...(verdict ? { verdict } : {}), ...results };
    if (isActive(run)) out.note = "The run is still going: these are the tests finished so far.";
    else if (results.source === "log" && run.state !== "cancelled") {
      // No report means the editor did not reach the end. Its own errors say why.
      const parsed = await runDiagnostics(request.workspace, run);
      out.note = `The editor ended (${run.state}${run.exitCode !== undefined && run.exitCode !== null ? `, exit code ${run.exitCode}` : ""}) without writing a report; results are read from its log.`;
      out.editorErrors = parsed.diagnostics.filter((d) => d.severity === "error").slice(0, 15);
    }
    return out;
  },

  async "tests.list"(request) {
    const p = params(request);
    const dir = await runsDir(request.workspace);
    const runs = (await listRuns(dir)).filter((r) => (r.kind === "test-list" || r.kind === "test") && !isActive(r) && (!p.projectId || r.projectId === p.projectId));
    const listRun = runs.find((r) => r.kind === "test-list" && r.state === "succeeded");
    if (!listRun) fail("NO_TEST_LIST", "Tests have not been listed yet. Call unreal_test__run_tests with listOnly: true, wait for it, then call unreal_test__list_tests.");
    const collected = logTestNames();
    await forEachLogLine(dir, listRun.id, (line) => collected.feed(line));
    let names = collected.finish();
    const total = names.length;
    if (typeof p.filter === "string" && p.filter) names = names.filter((n) => n.toLowerCase().includes(p.filter.toLowerCase()));
    const limit = Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, 2000)) : 200;
    return { run: listRun, total, matching: names.length, tests: names.slice(0, limit), ...(names.length > limit ? { truncated: names.length - limit } : {}) };
  },

  ...runHandlers(KINDS),
};

// A test run's process can succeed while its tests fail (the editor exits 0 either way), so every
// view of a test run -- the list, the status a caller polls, the results -- carries the test verdict,
// not only the process's state.
const genericList = handlers["run.list"];
handlers["run.list"] = async (request) => {
  const listed = await genericList(request);
  for (const run of listed.runs) {
    if (run.kind !== "test") continue;
    const verdict = testVerdict(run, await resultsOf(request.workspace, run).catch(() => ({ summary: {}, source: "none" })));
    if (verdict) run.verdict = verdict;
  }
  return listed;
};
const genericStatus = handlers["run.status"];
handlers["run.status"] = async (request) => {
  const status = await genericStatus(request);
  if (status.run.kind !== "test") return status;
  const results = await resultsOf(request.workspace, status.run);
  status.tests = results.summary;
  // The generic counts are the *editor log's* error and warning lines -- a failing test prints
  // several. Named for what they are, so "errors: 2" beside "failed: 1" does not read as a
  // contradiction; the test counts are `tests`.
  status.logErrors = status.errors;
  status.logWarnings = status.warnings;
  delete status.errors;
  delete status.warnings;
  if (status.firstError) { status.firstLogError = status.firstError; delete status.firstError; }
  const verdict = testVerdict(status.run, results);
  if (verdict) status.verdict = verdict;
  return status;
};

/**
 * What a finished test run means, from the process **and** the tests -- the one answer every view
 * gives, because the editor's exit code alone says nothing (it exits 0 with failing tests).
 *
 *   passed        the editor finished, wrote its report, ran at least one test, and every test passed
 *   failed        a test failed, or was interrupted, or did not run
 *   incomplete    the editor did not finish normally (it crashed, was lost, or wrote no report), so
 *                 the tests that did pass do not make the suite pass
 *   cancelled     someone stopped it
 *   no tests ran  the editor finished and found nothing matching the filter
 *
 * `undefined` while the run is still going.
 */
export function testVerdict(run, results) {
  if (isActive(run)) return undefined;
  if (run.state === "cancelled") return "cancelled";
  const s = results.summary;
  if (s.failed > 0 || s.inProcess > 0 || s.notRun > 0) return "failed";
  if (run.state !== "succeeded" || results.source !== "report") return "incomplete";
  if (s.total === 0) return "no tests ran";
  return "passed";
}
