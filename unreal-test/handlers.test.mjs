import assert from "node:assert/strict";
import { copyFile, mkdir, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { startRun } from "../unreal-shared/runs.mjs";
import { makeFixture, request, runMeta } from "../unreal-shared/test-support.mjs";
import { handlers } from "./handlers.mjs";

let built; let unbuilt;
before(async () => { built = await makeFixture({ editorBuilt: true }); unbuilt = await makeFixture(); });
after(async () => { await built.cleanup(); await unbuilt.cleanup(); });
const call = (fx, op, params, options) => handlers[op](request(fx, op, params, options));
const plain = (meta) => meta.args.map((a) => a.replace(/="(.*)"$/, "=$1").replace(/^"(.*)"$/, "$1"));

async function settle(fx, runId) {
  for (let i = 0; i < 100; i += 1) {
    const { run } = await call(fx, "run.status", { runId });
    if (!["starting", "running", "cancelling"].includes(run.state)) return run;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("run did not finish");
}

/** A finished test run whose log and report are the real UE 5.7 fixtures, as if the editor had run. */
async function recordedRun(fx, { report = true } = {}) {
  const fixtures = new URL("./fixtures/", import.meta.url);
  const log = new URL("run-tests.log", fixtures);
  const run = await startRun(fx.workspace, {
    kind: "test", label: "Recorded", projectId: fx.projectId, cwd: fx.workspace,
    command: async (runPath) => {
      if (report) {
        await mkdir(join(runPath, "report"), { recursive: true });
        await copyFile(new URL("index.json", fixtures), join(runPath, "report", "index.json"));
      }
      return { command: process.execPath, args: ["-e", "process.stdout.write(require('fs').readFileSync(process.argv[1]))", log.pathname.replace(/^\/([A-Za-z]:)/, "$1")] };
    },
  });
  await settle(fx, run.id);
  return run;
}

test("run_tests refuses when the editor target is not built, and says what to build", async () => {
  await assert.rejects(call(unbuilt, "tests.run", {}), (e) => e.code === "EDITOR_NOT_BUILT" && /GameEditor/.test(e.message) && /unreal_build__build/.test(e.message));
  assert.equal((await call(unbuilt, "status")).editorBuilt, false);
  assert.equal((await call(built, "status")).editorBuilt, true);
});

test("run_tests: the editor, RunTests with the filter, TestExit, and a report inside the run", async () => {
  const { run } = await call(built, "tests.run", { filter: "Game.Math+Game.AI" });
  assert.equal(run.kind, "test");
  const meta = await runMeta(built, run.id);
  assert.match(meta.command, /UnrealEditor-Cmd(\.exe)?$/);
  const args = plain(meta);
  assert.ok(args[0].endsWith("Game.uproject"));
  assert.ok(args.includes("-ExecCmds=Automation RunTests Game.Math+Game.AI"));
  assert.ok(args.includes("-TestExit=Automation Test Queue Empty"));
  assert.ok(args.includes("-nullrhi") && args.includes("-unattended"));
  const report = args.find((a) => a.startsWith("-ReportExportPath="));
  assert.ok(report.includes(run.id), "the report is written into the run's own directory");
  if (process.platform === "win32") {
    // Unreal reads `-Key=` up to a space unless the value is quoted after the `=`.
    assert.ok(meta.args.includes('-ExecCmds="Automation RunTests Game.Math+Game.AI"'));
  }
  await settle(built, run.id);
});

test("the filter defaults to the project's name and refuses anything but a test path", async () => {
  const { run } = await call(built, "tests.run", {});
  assert.ok(plain(await runMeta(built, run.id)).includes("-ExecCmds=Automation RunTests Game"));
  await settle(built, run.id);
  for (const filter of ["Game;Quit", "Game\"x", "a&b", ""]) {
    await assert.rejects(call(built, "tests.run", { filter }), (e) => e.code === "INVALID_PARAMS", filter);
  }
  await assert.rejects(call(built, "tests.run", {}, { canWrite: false }), (e) => e.code === "FORBIDDEN");
});

test("listOnly lists, and list_tests waits for a list that succeeded", async () => {
  const { run } = await call(built, "tests.run", { listOnly: true });
  assert.equal(run.kind, "test-list");
  assert.ok(plain(await runMeta(built, run.id)).includes("-ExecCmds=Automation List;Quit"));
  await settle(built, run.id);
  await assert.rejects(call(built, "tests.list", {}), (e) => e.code === "NO_TEST_LIST", "the fake editor failed, so there is no list");
});

test("test_results reads the report: failures first, with file and line", async () => {
  const run = await recordedRun(built);
  const results = await call(built, "tests.results", { runId: run.id });
  assert.equal(results.source, "report");
  assert.deepEqual({ passed: results.summary.passed, failed: results.summary.failed }, { passed: 1, failed: 1 });
  assert.equal(results.tests[0].name, "CadreProbe.Math.DeliberateFailure");
  assert.equal(results.tests[0].events[0].line, 25);
  const status = await call(built, "run.status", { runId: run.id });
  assert.equal(status.run.state, "succeeded", "the process succeeded...");
  assert.equal(status.verdict, "failed", "...and the tests did not");
  assert.equal(status.tests.failed, 1);
  assert.equal(status.errors, undefined, "log counts are not presented as test counts");
  assert.ok(status.logErrors >= 1);
});

test("the verdict needs a finished editor and every test passing (review #5)", async () => {
  const { testVerdict } = await import("./handlers.mjs");
  const ran = (state) => ({ state });
  const summary = (s) => ({ source: "report", summary: { total: 0, passed: 0, failed: 0, notRun: 0, inProcess: 0, ...s } });
  assert.equal(testVerdict(ran("succeeded"), summary({ total: 2, passed: 2 })), "passed");
  assert.equal(testVerdict(ran("succeeded"), summary({ total: 2, passed: 1, failed: 1 })), "failed", "the editor exits 0 with a failing test");
  assert.equal(testVerdict(ran("succeeded"), summary({ total: 2, passed: 1, notRun: 1 })), "failed", "a test that did not run is not a pass");
  // The editor crashed between two tests: one passed, nothing is interrupted, there is no report.
  assert.equal(testVerdict(ran("failed"), { source: "log", summary: { total: 1, passed: 1, failed: 0, notRun: 0, inProcess: 0 } }), "incomplete");
  assert.equal(testVerdict(ran("lost"), summary({ total: 1, passed: 1 })), "incomplete");
  assert.equal(testVerdict(ran("succeeded"), summary({})), "no tests ran");
  assert.equal(testVerdict(ran("cancelled"), summary({ total: 1, passed: 1 })), "cancelled");
  assert.equal(testVerdict(ran("running"), summary({ total: 1, passed: 1 })), undefined);
});

test("every view of a test run carries the verdict, not just the status (review #5)", async () => {
  const run = await recordedRun(built);
  const results = await call(built, "tests.results", { runId: run.id, only: "passed" });
  assert.equal(results.verdict, "failed", "computed from every test, not from the page 'only' selected");
  const listed = await call(built, "run.list", {});
  assert.equal(listed.runs.find((r) => r.id === run.id).verdict, "failed");
});

test("without a report, results come from the log and the note says why", async () => {
  const run = await recordedRun(built, { report: false });
  const results = await call(built, "tests.results", { runId: run.id, only: "failed" });
  assert.equal(results.source, "log");
  assert.equal(results.tests.length, 1);
  assert.match(results.note, /without writing a report/);
});

test("list_tests reads names from a successful list run", async () => {
  const fixtures = new URL("./fixtures/", import.meta.url);
  const log = new URL("list-tests.log", fixtures).pathname.replace(/^\/([A-Za-z]:)/, "$1");
  const run = await startRun(built.workspace, { kind: "test-list", label: "Recorded list", projectId: built.projectId, cwd: built.workspace,
    command: process.execPath, args: ["-e", "process.stdout.write(require('fs').readFileSync(process.argv[1]))", log] });
  await settle(built, run.id);
  const listed = await call(built, "tests.list", { filter: "cadreprobe" });
  assert.deepEqual(listed.tests, ["CadreProbe.Math.AddPasses", "CadreProbe.Math.DeliberateFailure"]);
  assert.ok(listed.total >= 7);
  void writeFile;
});
