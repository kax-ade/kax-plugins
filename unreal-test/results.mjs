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
const LINES = /\r?\n/;
/** Events kept per test: a test that logs an error every frame does not grow without end. */
const EVENTS_PER_TEST = 200;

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
      events: events.filter((e) => e.type === "Error" || e.type === "Warning").slice(0, EVENTS_PER_TEST),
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
const LISTING = /LogAutomationCommandLine: Display: Found \d+ (?:A|a)utomation (?:T|t)ests/;
const LISTED = /LogAutomationCommandLine: Display: \t'?(?<name>.+?)'?$/;

/**
 * Results from the log alone, as `{ summary, tests, interrupted? }`, fed one line at a time so a
 * long editor log is read whole without being held whole. A test that started and never completed
 * is listed as `Interrupted`: it is the one that was running when the editor went down, which is
 * usually the one to look at.
 */
export function logResults() {
  const tests = new Map();
  let current;
  return {
    feed(line) {
      let m;
      if ((m = STARTED.exec(line))) {
        tests.set(m.groups.path, { name: m.groups.path, displayName: m.groups.name, state: "Interrupted", passed: false, errors: 0, warnings: 0, events: [] });
        return;
      }
      if ((m = COMPLETED.exec(line))) {
        const test = tests.get(m.groups.path) ?? { name: m.groups.path, displayName: m.groups.name, errors: 0, warnings: 0, events: [] };
        test.state = m.groups.result;
        test.passed = m.groups.result === "Success";
        tests.set(m.groups.path, test);
        return;
      }
      if ((m = BEGIN.exec(line))) { current = tests.get(m.groups.path.trim()); return; }
      if (END.test(line)) { current = undefined; return; }
      if (current && (m = EVENT.exec(line))) {
        if (current.events.length < EVENTS_PER_TEST) current.events.push({ type: m.groups.type, message: m.groups.message, ...(m.groups.file ? { file: m.groups.file, line: Number(m.groups.line) } : {}) });
        if (m.groups.type === "Error") current.errors += 1; else current.warnings += 1;
      }
    },
    finish() {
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
    },
  };
}

/** {@link logResults} over a log already in memory. */
export function resultsFromLog(text) {
  const results = logResults();
  for (const line of text.split(LINES)) results.feed(line);
  return results.finish();
}

/** The test names an `Automation List` or `Automation RunTests` printed, in order, fed a line at a time. */
export function logTestNames() {
  const names = [];
  let listing = false;
  return {
    feed(line) {
      if (LISTING.test(line)) { listing = true; return; }
      if (!listing) return;
      const m = LISTED.exec(line);
      if (m) names.push(m.groups.name);
      else if (line.trim() !== "") listing = false;
    },
    finish: () => names,
  };
}

/** {@link logTestNames} over a log already in memory. */
export function testNamesFromLog(text) {
  const names = logTestNames();
  for (const line of text.split(LINES)) names.feed(line);
  return names.finish();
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
