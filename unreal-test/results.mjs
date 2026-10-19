/**
 * Automation results, from what the editor writes.
 *
 * `-ReportExportPath` makes the editor write `index.json` (UTF-8 with a BOM): every test with its
 * `state` and an `entries` list whose events carry the message, the source file and the line. That
 * is the authority -- **not the exit code**: with `-TestExit` the editor exits 0 whether or not a
 * test failed (`RequestExitWithStatus(1, 0, …)` in a UE 5.7 log), so a runner that trusted the exit
 * code would call a red suite green.
 *
 * When there is no report -- the editor crashed, or was cancelled, part-way through -- the log is
 * read instead: `Test Completed. Result={Fail} Name={…} Path={…}` for each test that finished, and
 * the `Error:` lines between `BeginEvents:` and `EndEvents:` for its failures.
 */
import { readText } from "../unreal-shared/workspace.mjs";
import { join } from "node:path";

const stripBom = (text) => (text.charCodeAt(0) === 0xfeff ? text.slice(1) : text);

/** `index.json` as `{ summary, tests }`, or `undefined` when there is none. */
export async function readReport(reportDir) {
  let raw;
  try { raw = await readText(join(reportDir, "index.json"), 64 * 1024 * 1024); } catch (error) { if (error.code === "FILE_TOO_LARGE") throw error; return undefined; }
  return parseReport(raw);
}

/** A report's text as `{ summary, tests }`. */
export function parseReport(text) {
  const report = JSON.parse(stripBom(text));
  const tests = (Array.isArray(report.tests) ? report.tests : []).map((test) => {
    const events = (Array.isArray(test.entries) ? test.entries : []).map((entry) => ({
      type: entry.event?.type ?? "Info",
      message: entry.event?.message ?? "",
      ...(entry.event?.context ? { context: entry.event.context } : {}),
      ...(entry.filename ? { file: entry.filename } : {}),
      ...(Number.isInteger(entry.lineNumber) && entry.lineNumber > 0 ? { line: entry.lineNumber } : {}),
    }));
    return {
      name: test.fullTestPath ?? test.testDisplayName,
      displayName: test.testDisplayName,
      state: test.state,
      passed: test.state === "Success",
      duration: typeof test.duration === "number" ? Math.round(test.duration * 1000) / 1000 : undefined,
      errors: test.errors ?? events.filter((e) => e.type === "Error").length,
      warnings: test.warnings ?? events.filter((e) => e.type === "Warning").length,
      events: events.filter((e) => e.type === "Error" || e.type === "Warning"),
    };
  });
  return {
    source: "report",
    summary: {
      passed: report.succeeded ?? tests.filter((t) => t.state === "Success").length,
      passedWithWarnings: report.succeededWithWarnings ?? 0,
      failed: report.failed ?? tests.filter((t) => t.state === "Fail").length,
      notRun: report.notRun ?? 0,
      inProcess: report.inProcess ?? 0,
      total: tests.length,
      durationSeconds: typeof report.totalDuration === "number" ? Math.round(report.totalDuration * 1000) / 1000 : undefined,
      reportCreatedOn: report.reportCreatedOn,
    },
    tests,
  };
}

const COMPLETED = /Test Completed\. Result=\{(?<result>[^}]*)\} Name=\{(?<name>[^}]*)\} Path=\{(?<path>[^}]*)\}/;
const BEGIN = /LogAutomationController: BeginEvents: (?<path>.+)$/;
const END = /LogAutomationController: EndEvents: /;
const EVENT = /LogAutomationController: (?<type>Error|Warning): (?<message>.*?)(?: \[(?<file>[^\]]+?)\((?<line>\d+)\)\])?$/;
const STARTED = /Test Started\. Name=\{(?<name>[^}]*)\} Path=\{(?<path>[^}]*)\}/;

/**
 * Results from the log alone, as `{ summary, tests, interrupted? }`. A test that started and never
 * completed is listed as `Interrupted`: it is the one that was running when the editor went down,
 * which is usually the one to look at.
 */
export function resultsFromLog(text) {
  const tests = new Map();
  let current;
  for (const line of text.split(/\r?\n/)) {
    let m;
    if ((m = STARTED.exec(line))) {
      tests.set(m.groups.path, { name: m.groups.path, displayName: m.groups.name, state: "Interrupted", passed: false, errors: 0, warnings: 0, events: [] });
      continue;
    }
    if ((m = COMPLETED.exec(line))) {
      const test = tests.get(m.groups.path) ?? { name: m.groups.path, displayName: m.groups.name, errors: 0, warnings: 0, events: [] };
      test.state = m.groups.result;
      test.passed = m.groups.result === "Success";
      tests.set(m.groups.path, test);
      continue;
    }
    if ((m = BEGIN.exec(line))) { current = tests.get(m.groups.path.trim()); continue; }
    if (END.test(line)) { current = undefined; continue; }
    if (current && (m = EVENT.exec(line))) {
      current.events.push({ type: m.groups.type, message: m.groups.message, ...(m.groups.file ? { file: m.groups.file, line: Number(m.groups.line) } : {}) });
      if (m.groups.type === "Error") current.errors += 1; else current.warnings += 1;
    }
  }
  const list = [...tests.values()];
  return {
    source: "log",
    summary: {
      passed: list.filter((t) => t.state === "Success").length,
      passedWithWarnings: 0,
      failed: list.filter((t) => t.state === "Fail").length,
      notRun: list.filter((t) => t.state === "NotRun").length,
      inProcess: list.filter((t) => t.state === "Interrupted").length,
      total: list.length,
    },
    tests: list,
    ...(list.some((t) => t.state === "Interrupted") ? { interrupted: list.filter((t) => t.state === "Interrupted").map((t) => t.name) } : {}),
  };
}

/** The test names an `Automation List` or `Automation RunTests` printed, in order. */
export function testNamesFromLog(text) {
  const names = [];
  let listing = false;
  for (const line of text.split(/\r?\n/)) {
    if (/LogAutomationCommandLine: Display: Found \d+ (?:A|a)utomation (?:T|t)ests/.test(line)) { listing = true; continue; }
    if (!listing) continue;
    const m = /LogAutomationCommandLine: Display: \t'?(?<name>.+?)'?$/.exec(line);
    if (m) names.push(m.groups.name);
    else if (!/^\s*$/.test(line)) listing = false;
  }
  return names;
}

/** `results` with only what a caller asked for: failures first, `filter`ed by name, at most `limit`. */
export function selectResults(results, { only = "all", filter, limit = 100 } = {}) {
  let tests = results.tests;
  if (only === "failed") tests = tests.filter((t) => !t.passed);
  if (only === "passed") tests = tests.filter((t) => t.passed);
  if (filter) tests = tests.filter((t) => t.name.toLowerCase().includes(filter.toLowerCase()));
  tests = [...tests].sort((a, b) => Number(a.passed) - Number(b.passed));
  const cap = Math.max(1, Math.min(limit, 1000));
  return { ...results, tests: tests.slice(0, cap), ...(tests.length > cap ? { truncated: tests.length - cap } : {}) };
}
