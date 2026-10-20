import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { describe as line, parseDiagnostics, selectDiagnostics } from "./diagnostics.mjs";

// Real UnrealBuildTool output from UE 5.7.4 with MSVC 14.44, one log per failure class, captured
// by building a scratch project broken five ways. Paths were rewritten to D:\Projects.
const fixture = (name) => readFileSync(new URL(`./fixtures/${name}`, import.meta.url), "utf8");
const ROOT = "D:\\Projects";

test("a compile error is one record per error, with its column, code, snippet and note", () => {
  const parsed = parseDiagnostics(fixture("ubt-compile.log"), { root: ROOT });
  assert.equal(parsed.summary.errors, 2);
  const [undeclared, member] = parsed.diagnostics;
  assert.deepEqual(
    { file: undeclared.relativeFile, line: undeclared.line, column: undeclared.column, code: undeclared.code, kind: undeclared.kind, origin: undeclared.origin },
    { file: "CadreProbe/Source/CadreProbe/Private/ProbeActor.cpp", line: 10, column: 17, code: "C2065", kind: "compile", origin: "project" },
  );
  assert.equal(undeclared.message, "'UndeclaredThing': undeclared identifier");
  assert.deepEqual(undeclared.snippet, ["\treturn A + B + UndeclaredThing;", "\t               ^"]);
  assert.equal(member.code, "C2039");
  // The note belongs to the error above it, and its own excerpt to the note, not to the error.
  assert.equal(member.notes.length, 1);
  assert.match(member.notes[0].message, /see declaration of 'AProbeActor'/);
  assert.equal(member.notes[0].line, 8);
  assert.equal(member.snippet.length, 2);
  assert.equal(member.notes[0].snippet.length, 2);
  assert.deepEqual(parsed.result, { tool: "UnrealBuildTool", outcome: "Failed", reason: "OtherCompilationError" });
});

test("a UHT error is told apart from a compiler error by its capitalised severity on a header", () => {
  const parsed = parseDiagnostics(fixture("ubt-uht.log"), { root: ROOT });
  assert.equal(parsed.diagnostics.length, 1);
  const [uht] = parsed.diagnostics;
  assert.equal(uht.kind, "uht");
  assert.equal(uht.line, 19);
  assert.equal(uht.column, undefined);
  assert.match(uht.message, /Unable to find 'class', 'delegate', 'enum', or 'struct' with name 'std::vector'/);
});

test("an unresolved external is a link record with a hint, and LNK1120 is its own record", () => {
  const parsed = parseDiagnostics(fixture("ubt-link.log"), { root: ROOT });
  const codes = parsed.diagnostics.map((d) => d.code);
  assert.deepEqual(codes, ["LNK2019", "LNK1120"]);
  assert.equal(parsed.diagnostics[0].kind, "link");
  assert.equal(parsed.diagnostics[0].object, "ProbeActor.cpp.obj");
  assert.match(parsed.diagnostics[0].message, /AProbeActor::NeverDefined/);
  assert.ok(parsed.diagnostics[0].hint);
});

test("a rules error that never says 'error' is still an error, naming the module", () => {
  const parsed = parseDiagnostics(fixture("ubt-module.log"), { root: ROOT });
  assert.equal(parsed.summary.errors, 1);
  assert.equal(parsed.diagnostics[0].kind, "rules");
  assert.equal(parsed.diagnostics[0].module, "NotARealModule");
  assert.equal(parsed.result.reason, "RulesError");
});

test("a Build.cs syntax error is a csharp record, and the stack trace under it is not", () => {
  const parsed = parseDiagnostics(fixture("ubt-csharp.log"), { root: ROOT });
  const csharp = parsed.diagnostics.find((d) => d.kind === "csharp");
  assert.deepEqual({ code: csharp.code, line: csharp.line, column: csharp.column }, { code: "CS1002", line: 11, column: 44 });
  assert.match(csharp.relativeFile, /CadreProbe\.Build\.cs$/);
  assert.ok(parsed.diagnostics.every((d) => !/^\s*at /.test(d.message)));
});

test("a missing toolchain is a toolchain error with a hint, not an empty list", () => {
  // Real: UBT run from a plugin service before the environment fix -- it failed in 0.6s, printed
  // no line containing "error", and build_errors answered with nothing at all.
  const parsed = parseDiagnostics(fixture("ubt-toolchain.log"), { root: ROOT });
  assert.ok(parsed.summary.errors >= 1);
  const first = parsed.diagnostics.find((d) => d.severity === "error");
  assert.equal(first.kind, "toolchain");
  assert.match(first.message, /No valid Visual C\+\+ toolchain was found/);
  assert.ok(first.hint);
  assert.match(parsed.summary.firstError, /toolchain/);
});

test("a failed verdict with nothing a rule recognises still yields an error, made of the lines before it", () => {
  const parsed = parseDiagnostics([
    "Log file: C:\\Users\\dev\\AppData\\Local\\UnrealBuildTool\\Log.txt",
    "Something new and unanticipated went wrong in this build.",
    "",
    "Result: Failed (SomeNewReason)",
    "Total execution time: 0.5 seconds",
  ].join("\n"));
  assert.equal(parsed.summary.errors, 1);
  assert.equal(parsed.diagnostics[0].kind, "result");
  assert.equal(parsed.diagnostics[0].code, "SomeNewReason");
  assert.equal(parsed.diagnostics[0].message, "Something new and unanticipated went wrong in this build.");
  // ...and a success with no diagnostics stays empty.
  assert.equal(parseDiagnostics("Result: Succeeded\n").diagnostics.length, 0);
});

test("the fallback error is built from the last verdict, not the first", () => {
  // BuildCookRun: UBT's own compile step succeeds, then AutomationTool fails at the end with
  // nothing recognisable before it. The record must describe the failure, at its line.
  const parsed = parseDiagnostics([
    "Result: Succeeded",
    "Total execution time: 12.00 seconds",
    "Running UnrealEditor Cook for project",
    "The cook gave up for a reason no rule knows.",
    "AutomationTool exiting with ExitCode=25 (Error_UnknownCookFailure)",
  ].join("\n"));
  assert.equal(parsed.result.tool, "AutomationTool");
  const [error] = parsed.diagnostics;
  assert.equal(error.kind, "result");
  assert.equal(error.logLine, 5);
  assert.match(error.message, /no rule knows/);
  assert.doesNotMatch(error.message, /Total execution time/);
});

test("an include chain attaches only to the compile error right after it", () => {
  const parsed = parseDiagnostics([
    "In file included from /work/Game/Source/Game/Private/A.cpp:2:",
    "",
    "ld.lld: error: undefined symbol: Foo",
    "In file included from /work/Game/Source/Game/Private/B.cpp:3:",
    "LogCook: Error: Failed to load package /Game/X.X",
  ].join("\n"));
  assert.ok(parsed.diagnostics.every((d) => d.includedFrom === undefined), "neither a link nor a cook record inherits an orphaned chain");
  // Second pass #11: an ordinary line between a chain and a later compile error drops the chain.
  const later = parseDiagnostics([
    "In file included from /work/Game/Source/Game/Private/A.cpp:2:",
    "Some unrelated line of output",
    "/work/Game/Source/Game/Public/Z.h:3:1: error: unknown type name 'Q'",
  ].join("\n"));
  assert.equal(later.diagnostics[0].includedFrom, undefined);
});

test("a clean build has no diagnostics, a Succeeded verdict and its last progress counter", () => {
  const parsed = parseDiagnostics(fixture("ubt-success.log"), { root: ROOT });
  assert.equal(parsed.diagnostics.length, 0);
  assert.equal(parsed.result.outcome, "Succeeded");
  assert.deepEqual({ done: parsed.progress.done, total: parsed.progress.total }, { done: 10, total: 10 });
});

test("a header error reported by every file that includes it is one record with a count", () => {
  const error = "D:\\Projects\\Game\\Source\\Game\\Public\\Shared.h(4,1): error C2143: syntax error: missing ';' before '}'";
  const parsed = parseDiagnostics([error, "[1/3] Compile [x64] A.cpp", error, "[2/3] Compile [x64] B.cpp", error].join("\n"), { root: ROOT });
  assert.equal(parsed.diagnostics.length, 1);
  assert.equal(parsed.diagnostics[0].count, 3);
});

test("a path under Program Files (x86) is still a path", () => {
  const parsed = parseDiagnostics("C:\\Program Files (x86)\\Windows Kits\\10\\Include\\10.0.22621.0\\um\\winnt.h(1234,5): warning C4668: 'X' is not defined");
  assert.equal(parsed.diagnostics.length, 1);
  assert.equal(parsed.diagnostics[0].file, "C:\\Program Files (x86)\\Windows Kits\\10\\Include\\10.0.22621.0\\um\\winnt.h");
  assert.equal(parsed.diagnostics[0].origin, "other");
});

test("clang diagnostics, their include chain and a -W flag", () => {
  const log = [
    "In file included from /work/Game/Source/Game/Private/A.cpp:2:",
    "/work/Game/Source/Game/Public/A.h:7:10: error: no member named 'Foo' in 'UBar'",
    "/work/Game/Source/Game/Private/A.cpp:12:3: warning: unused variable 'x' [-Wunused-variable]",
  ].join("\n");
  const parsed = parseDiagnostics(log, { root: "/work" });
  assert.equal(parsed.diagnostics.length, 2);
  assert.deepEqual(parsed.diagnostics[0].includedFrom, [{ file: "/work/Game/Source/Game/Private/A.cpp", line: 2 }]);
  assert.equal(parsed.diagnostics[0].relativeFile, "Game/Source/Game/Public/A.h");
  assert.equal(parsed.diagnostics[1].code, "-Wunused-variable");
});

test("cook and AutomationTool lines: log category, asset path, exit code", () => {
  const log = [
    "[2026.10.20-02.00.01:123][  0]LogCook: Error: Failed to load package /Game/Maps/Broken.Broken",
    "LogInit: Display: Engine is initialized.",
    "UnrealEditor-Cmd: [2026.10.20-02.00.02:000][  0]LogTexture: Warning: Texture /Game/Art/T_Huge.T_Huge is 8192x8192",
    "ERROR: Cook failed.",
    "AutomationTool exiting with ExitCode=25 (Error_UnknownCookFailure)",
  ].join("\n");
  const parsed = parseDiagnostics(log);
  assert.deepEqual(parsed.diagnostics.map((d) => [d.kind, d.severity]), [["cook", "error"], ["log", "warning"], ["uat", "error"]]);
  assert.equal(parsed.diagnostics[0].asset, "/Game/Maps/Broken.Broken");
  assert.equal(parsed.diagnostics[1].category, "LogTexture");
  assert.deepEqual(parsed.result, { tool: "AutomationTool", outcome: "Failed", reason: "Error_UnknownCookFailure", exitCode: 25 });
});

test("an action named like an error is not one", () => {
  const parsed = parseDiagnostics("[3/9] Compile [x64] ErrorHandling.cpp\nCompiling ErrorReporter.cpp\nWarningsAsErrors is on");
  assert.equal(parsed.diagnostics.length, 0);
});

test("live coding and a locked DLL carry the hint a person acts on", () => {
  const parsed = parseDiagnostics([
    "Unable to build while Live Coding is active. Exit the editor and game, or press Ctrl+Alt+F11 if iterating on code in the editor or game",
    "LINK : fatal error LNK1104: cannot open file 'D:\\Projects\\Game\\Binaries\\Win64\\UnrealEditor-Game.dll'",
  ].join("\n"));
  assert.equal(parsed.diagnostics.length, 2);
  assert.ok(parsed.diagnostics.every((d) => d.hint));
});

test("selectDiagnostics puts errors first, filters, and says how many it left out", () => {
  const log = [
    "D:\\Projects\\A.cpp(1,1): warning C4996: 'x': deprecated",
    "D:\\Projects\\A.cpp(2,1): error C2065: 'y': undeclared identifier",
    "D:\\Projects\\A.cpp(3,1): error C2065: 'z': undeclared identifier",
  ].join("\n");
  const parsed = parseDiagnostics(log, { root: ROOT });
  const picked = selectDiagnostics(parsed, { limit: 2 });
  assert.deepEqual(picked.diagnostics.map((d) => d.line), [2, 3]);
  assert.equal(picked.truncated, 1);
  assert.equal(selectDiagnostics(parsed, { severity: "warning" }).diagnostics.length, 1);
  assert.equal(line(parsed.diagnostics[1]), "A.cpp:2:1 error C2065: 'y': undeclared identifier");
});
