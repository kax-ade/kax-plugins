import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { parseReport, resultsFromLog, selectResults, testNamesFromLog } from "./results.mjs";

// Real output of UE 5.7.4's UnrealEditor-Cmd running a project with one passing and one deliberately
// failing automation test, cut down and with paths rewritten (fixtures/).
const fixture = (name) => readFileSync(new URL(`./fixtures/${name}`, import.meta.url), "utf8");

test("the report: per-test state, and a failure's message, file and line", () => {
  const results = parseReport(fixture("index.json"));
  assert.equal(results.source, "report");
  assert.deepEqual({ passed: results.summary.passed, failed: results.summary.failed, total: results.summary.total }, { passed: 1, failed: 1, total: 2 });
  const failed = results.tests.find((t) => !t.passed);
  assert.equal(failed.name, "CadreProbe.Math.DeliberateFailure");
  assert.equal(failed.state, "Fail");
  assert.deepEqual(failed.events, [{
    type: "Error",
    message: "Expected '2 + 3 should be 6 (deliberately wrong)' to be 6, but it was 5.",
    file: "D:\\Projects\\CadreProbe\\Source\\CadreProbe\\Private\\Tests\\ProbeTests.cpp",
    line: 25,
  }]);
  assert.equal(results.tests.find((t) => t.passed).events.length, 0);
});

test("the log alone gives the same verdict and the same failure", () => {
  const results = resultsFromLog(fixture("run-tests.log"));
  assert.equal(results.source, "log");
  assert.deepEqual({ passed: results.summary.passed, failed: results.summary.failed }, { passed: 1, failed: 1 });
  const failed = results.tests.find((t) => !t.passed);
  assert.equal(failed.events[0].line, 25);
  assert.match(failed.events[0].file, /ProbeTests\.cpp$/);
  assert.equal(failed.events[0].message, "Expected '2 + 3 should be 6 (deliberately wrong)' to be 6, but it was 5.");
});

test("a test that started and never completed is the interrupted one", () => {
  const log = [
    "[2026.10.19-18.33.39:953][601]LogAutomationController: Display: Test Started. Name={A} Path={Game.A}",
    "[2026.10.19-18.33.39:962][602]LogAutomationController: Display: Test Completed. Result={Success} Name={A} Path={Game.A}",
    "[2026.10.19-18.33.39:963][603]LogAutomationController: Display: Test Started. Name={Crashy} Path={Game.Crashy}",
    "[2026.10.19-18.33.40:000][604]LogWindows: Error: === Critical error: ===",
  ].join("\n");
  const results = resultsFromLog(log);
  assert.deepEqual(results.interrupted, ["Game.Crashy"]);
  assert.equal(results.summary.inProcess, 1);
});

test("test names from Automation List (quoted) and from RunTests (bare)", () => {
  const listed = testNamesFromLog(fixture("list-tests.log"));
  assert.ok(listed.includes("CadreProbe.Math.AddPasses"));
  assert.ok(listed.includes("Audio.Metasound.AutomatedNodeTest.Bind.AbsoluteValue.Abs.Audio v1.0"), "a name with a space survives");
  assert.ok(listed.every((n) => !n.startsWith("'")));
  assert.deepEqual(testNamesFromLog(fixture("run-tests.log")), ["CadreProbe.Math.AddPasses", "CadreProbe.Math.DeliberateFailure"]);
});

test("selectResults: failures first, filtered, capped", () => {
  const results = parseReport(fixture("index.json"));
  assert.deepEqual(selectResults(results).tests.map((t) => t.passed), [false, true]);
  assert.equal(selectResults(results, { only: "failed" }).tests.length, 1);
  assert.equal(selectResults(results, { filter: "addpasses" }).tests[0].name, "CadreProbe.Math.AddPasses");
  assert.equal(selectResults(results, { limit: 1 }).truncated, 1);
});
