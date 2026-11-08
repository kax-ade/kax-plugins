import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, realpath, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { crashSignature, crashTime, originOf, parseCallStack, parseCrashContext, parsePythonTraceback } from "./crashes.mjs";
import { buildMinidump, readMinidumpModules, readPeTimestamp } from "./minidump.mjs";
import { symbolizeCrash } from "./symbolize.mjs";
import { handlers } from "./handlers.mjs";

// Real UE 5.7.4 crash reports (a null write and a failed check in a scratch project's own code) and a
// real Python fatal error from another project, cut down; identifiers replaced by PII-* markers.
const fixture = (name) => readFile(new URL(`./fixtures/${name}`, import.meta.url), "utf8");

test("the context: what is read, and the identifiers that never are", async () => {
  const context = parseCrashContext(await fixture("access-violation.runtime-xml"));
  assert.equal(context.CrashType, "Crash");
  assert.match(context.ErrorMessage, /EXCEPTION_ACCESS_VIOLATION writing address 0x0+$/);
  assert.equal(context.ExecutableName, "UnrealEditor-Cmd");
  assert.ok(!JSON.stringify(context).includes("PII-"), "MachineId, LoginId and EpicAccountId are not read");
  assert.match(crashTime(context.TimeOfCrash), /^2026-10-19T/);
  assert.equal(crashTime("nonsense"), undefined);
});

test("frames: the Windows module+offset form and the symbolized Linux/macOS form", async () => {
  const frames = parseCallStack(parseCrashContext(await fixture("access-violation.runtime-xml")).PCallStack);
  assert.deepEqual(frames[0], { module: "UnrealEditor-CadreProbe", base: frames[0].base, offset: "0x4188" });
  assert.equal(frames.at(-1).module, "ntdll");
  const linux = parseCallStack("0x00007f3a1c2b4d10 libUnrealEditor-Game.so!AGameActor::Tick(float) [/work/Game/Source/Game/Private/GameActor.cpp:42]\n0x00007f3a libc.so.6!__libc_start_main()");
  assert.deepEqual(linux[0], { module: "libUnrealEditor-Game", function: "AGameActor::Tick(float)", file: "/work/Game/Source/Game/Private/GameActor.cpp", line: 42, symbolized: true });
  assert.equal(linux[1].function, "__libc_start_main()");
});

test("module origin: project, engine, system", () => {
  const roots = { root: "D:\\Projects\\Game", engineRoot: "C:\\Program Files\\Epic Games\\UE_5.7" };
  assert.equal(originOf("D:\\Projects\\Game\\Binaries\\Win64\\UnrealEditor-Game.dll", roots), "project");
  assert.equal(originOf("d:/projects/game/Plugins/Tools/Binaries/Win64/UnrealEditor-Tools.dll", roots), "project");
  assert.equal(originOf("C:\\Program Files\\Epic Games\\UE_5.7\\Engine\\Binaries\\Win64\\UnrealEditor-Core.dll", roots), "engine");
  assert.equal(originOf("C:\\Windows\\System32\\ntdll.dll", roots), "system");
  assert.equal(originOf("D:\\Projects\\Game2\\Binaries\\x.dll", roots), "other", "a sibling folder with the same prefix is not the project");
});

test("a minidump's module list round-trips, and a non-dump is undefined", () => {
  const modules = readMinidumpModules(buildMinidump([
    { path: "D:\\Projects\\Game\\Binaries\\Win64\\UnrealEditor-Game.dll", base: 0x25b2d500000, timestamp: 0x6ad68bce },
    { path: "C:\\Windows\\System32\\ntdll.dll", base: 0x7ffa36480000, timestamp: 0x1234 },
  ]));
  assert.deepEqual(modules.map((m) => [m.name, m.timestamp]), [["UnrealEditor-Game", 0x6ad68bce], ["ntdll", 0x1234]]);
  assert.equal(readMinidumpModules(Buffer.from("not a dump at all, really not")), undefined);
  const truncated = buildMinidump([{ path: "x.dll", base: 1, timestamp: 2 }]).subarray(0, 40);
  assert.deepEqual(readMinidumpModules(truncated) ?? [], [], "a cut file yields nothing, not a throw");
});

/** A file that is a PE header and nothing else, linked at `timestamp`. */
async function fakePe(path, timestamp) {
  const bytes = Buffer.alloc(512);
  bytes.write("MZ", 0, "latin1");
  bytes.writeUInt32LE(0x80, 0x3c);
  bytes.write("PE\0\0", 0x80, "latin1");
  bytes.writeUInt32LE(timestamp, 0x88);
  await writeFile(path, bytes);
}

let dir;
// Resolved: the code answers with real paths, and a temp directory can sit behind a link (macOS's
// `/var`), which would make every path the tests expect differ from the one they get.
before(async () => { dir = await realpath(await mkdtemp(join(tmpdir(), "cadre-crash-"))); });
after(async () => { await rm(dir, { recursive: true, force: true }); });

test("only a binary that is the one that crashed is symbolized", async () => {
  const same = join(dir, "Same.dll");
  const rebuilt = join(dir, "Rebuilt.dll");
  await fakePe(same, 0x6ad68bce);
  await fakePe(rebuilt, 0x7000000);
  assert.equal(await readPeTimestamp(same), 0x6ad68bce);
  const crash = { frames: [
    { module: "Same", offset: "0x4188", path: same, timestamp: 0x6ad68bce, origin: "project" },
    { module: "Rebuilt", offset: "0x10", path: rebuilt, timestamp: 0x6ad68bce, origin: "project" },
    { module: "Gone", offset: "0x10", path: join(dir, "Gone.dll"), timestamp: 1, origin: "project" },
    { module: "Core", offset: "0x20", path: same, timestamp: 0x6ad68bce, origin: "engine" },
  ] };
  const asked = [];
  const run = async (_symbolizer, requests) => {
    asked.push(...requests);
    return requests.map(() => ({ inlined: [{ function: "Inner()", file: "D:\\Projects\\Game\\A.cpp", line: 12 }, { function: "Outer()" }] }));
  };
  await symbolizeCrash(crash, { symbolizer: "llvm-symbolizer", run, roots: [dir] });
  assert.deepEqual(asked, [{ obj: same, offset: "0x4188" }], "one request: the matching project binary");
  assert.deepEqual([crash.frames[0].function, crash.frames[0].line, crash.frames[0].inlinedInto], ["Inner()", 12, ["Outer()"]]);
  assert.match(crash.frames[1].symbols, /rebuilt since the crash/);
  assert.equal(crash.frames[2].symbols, "binary not found");
  assert.equal(crash.frames[3].function, undefined, "engine frames are left alone unless asked for");
  const unaided = { frames: [{ module: "Same", offset: "0x1", path: same, timestamp: 0x6ad68bce, origin: "project" }] };
  await symbolizeCrash(unaided, { symbolizer: undefined, run, roots: [dir] });
  assert.match(unaided.frames[0].symbols, /no llvm-symbolizer/);
  // A module path the minidump names outside the workspace and engine is never opened.
  const outside = { frames: [{ module: "Same", offset: "0x1", path: same, timestamp: 0x6ad68bce, origin: "project" }] };
  let stamped = 0;
  await symbolizeCrash(outside, { symbolizer: "llvm-symbolizer", run, roots: [join(dir, "elsewhere")], peTimestamp: async () => { stamped += 1; return 0x6ad68bce; } });
  assert.equal(stamped, 0);
  assert.match(outside.frames[0].symbols, /outside the workspace and the engine/);
  // A binary whose identity cannot be checked is not trusted with lines.
  const unknown = { frames: [{ module: "Same", offset: "0x1", path: same, origin: "project" }] };
  await symbolizeCrash(unknown, { symbolizer: "llvm-symbolizer", run, roots: [dir] });
  assert.match(unknown.frames[0].symbols, /cannot be confirmed/);
});

test("a chained Python traceback: the first one is the cause", async () => {
  const lines = (await fixture("python.log")).split(/\r?\n/).map((l) => l.replace(/^.*LogPython: Error: /, "")).filter((l) => !/Fatal|Critical|appError/.test(l));
  const python = parsePythonTraceback(lines);
  assert.equal(python.exception.type, "SpecError");
  assert.equal(python.frames.at(-1).function, "main");
  assert.match(python.frames.at(-1).file, /make_materials\.py$/);
  assert.ok(python.chained >= 1, "the sys.exit traceback after it is counted, not taken");
});

test("signatures: by project frames, then by Python raise site, then by the engine's hash", () => {
  const native = (fn) => ({ type: "Crash", frames: [{ origin: "engine", module: "Core", offset: "0x1" }, { origin: "project", module: "Game", function: `${fn}(int)` }] });
  assert.equal(crashSignature(native("A::F")).id, crashSignature(native("A::F")).id);
  assert.notEqual(crashSignature(native("A::F")).id, crashSignature(native("A::G")).id);
  const py = (file, exc) => ({ type: "Assert", frames: [{ origin: "engine", module: "PythonScriptPlugin", offset: "0x1" }], callStackHash: "SAME", python: { frames: [{ file, line: 1, function: "main" }], exception: { type: exc } } });
  assert.notEqual(crashSignature(py("a.py", "KeyError")).id, crashSignature(py("b.py", "KeyError")).id, "two scripts, one engine stack: two bugs");
  assert.match(crashSignature({ type: "Assert", frames: [], callStackHash: "H" }).key, /hash:H/);
});

test("the tools over a project's Saved/Crashes, end to end, without a leaked identifier", async () => {
  const workspace = join(dir, "ws");
  const project = join(workspace, "Game");
  await mkdir(join(project, "Binaries", "Win64"), { recursive: true });
  await writeFile(join(project, "Game.uproject"), JSON.stringify({ FileVersion: 3, EngineAssociation: "", Modules: [{ Name: "Game" }] }));
  const dll = join(project, "Binaries", "Win64", "UnrealEditor-CadreProbe.dll");
  await fakePe(dll, 0x6ad68bce);
  for (const [name, kind] of [["UECC-Windows-AAAA_0000", "access-violation"], ["UECC-Windows-BBBB_0000", "assert"], ["UECC-Windows-CCCC_0000", "python"]]) {
    const crashDir = join(project, "Saved", "Crashes", name);
    await mkdir(crashDir, { recursive: true });
    await writeFile(join(crashDir, "CrashContext.runtime-xml"), await fixture(`${kind}.runtime-xml`));
    // A log may carry an identifier the report's fields never do; it must not come back either.
    await writeFile(join(crashDir, "Game.log"), `${await fixture(`${kind}.log`)}[2026.10.19-12.00.00:000][  0]LogInit: Error: LoginId: PII-LOGIN-IN-LOG EpicAccountId: PII-ACCOUNT-IN-LOG\n`);
    await writeFile(join(crashDir, "UEMinidump.dmp"), buildMinidump([{ path: dll, base: 0x25b2d500000, timestamp: 0x6ad68bce }]));
  }
  const call = (op, params = {}) => handlers[op]({ op, workspace, can_write: false, body: { params, config: { symbolizerPath: join(dir, "no-such-symbolizer.exe") } } });
  const listed = await call("crash.list");
  assert.equal(listed.crashes.length, 3);
  const av = listed.crashes.find((c) => c.id === "UECC-Windows-AAAA_0000");
  assert.equal(av.projectFrames, 2, "the minidump ties UnrealEditor-CadreProbe to the project's binary");
  const python = listed.crashes.find((c) => c.id === "UECC-Windows-CCCC_0000");
  assert.match(python.firstFrame, /make_materials\.py:\d+ in main -- SpecError/);
  const explained = await call("crash.explain", { crashId: "UECC-Windows-AAAA_0000" });
  assert.equal(explained.projectFrames[0].offset, "0x4188");
  assert.match(explained.note, /llvm-symbolizer was not found/);
  assert.ok(explained.log.tail.length > 0);
  const clusters = await call("crash.cluster");
  assert.equal(clusters.clusters.length, 3);
  for (const answer of [listed, explained, clusters, await call("crash.log", { crashId: "UECC-Windows-BBBB_0000" })]) {
    assert.ok(!JSON.stringify(answer).includes("PII-"), "no machine, login or account id in any answer");
  }
  await assert.rejects(call("crash.explain", { crashId: "../../etc" }), (e) => e.code === "INVALID_PARAMS");
  await assert.rejects(call("crash.explain", { crashId: "UECC-nope" }), (e) => e.code === "CRASH_NOT_FOUND");
});

test("a Saved/Crashes that is a link out of the workspace is not followed", async () => {
  const workspace = join(dir, "ws-linked");
  const project = join(workspace, "Game");
  const outside = join(dir, "outside-crashes");
  await mkdir(join(outside, "UECC-Windows-DDDD_0000"), { recursive: true });
  await writeFile(join(outside, "UECC-Windows-DDDD_0000", "CrashContext.runtime-xml"), await fixture("assert.runtime-xml"));
  await mkdir(join(project, "Saved"), { recursive: true });
  await writeFile(join(project, "Game.uproject"), JSON.stringify({ FileVersion: 3, EngineAssociation: "" }));
  try { await symlink(outside, join(project, "Saved", "Crashes"), "junction"); } catch { return; }
  const listed = await handlers["crash.list"]({ op: "crash.list", workspace, can_write: false, body: { params: {}, config: {} } });
  assert.equal(listed.crashes.length, 0);
});

test("review fixes: any exception class, one group per evidence-less report, the script's own path", () => {
  const python = parsePythonTraceback(["Traceback (most recent call last):", "  File \"D:/ws/Game/Content/Python/build.py\", line 9, in main", "    check()", "BuildFailure: no materials"]);
  assert.deepEqual(python.exception, { type: "BuildFailure", message: "no materials" });
  const bare = (id) => ({ id, type: "Crash", frames: [] });
  assert.notEqual(crashSignature(bare("a")).id, crashSignature(bare("b")).id, "no evidence is not the same bug");
  const script = (file) => ({ id: "x", type: "Crash", frames: [], python: { frames: [{ file, line: 1, function: "<module>" }], exception: { type: "ValueError" } } });
  const root = "D:\\ws";
  assert.notEqual(crashSignature(script("D:\\ws\\Game\\Content\\Python\\build.py"), { root }).id, crashSignature(script("D:\\ws\\Game\\Plugins\\X\\Content\\Python\\build.py"), { root }).id);
  assert.match(crashSignature(script("D:\\ws\\Game\\Content\\Python\\build.py"), { root }).key, /python:Game\/Content\/Python\/build\.py:/);
  // `..` in a module path does not make it the project's.
  assert.equal(originOf("D:\\Projects\\Game\\Binaries\\..\\..\\..\\private.dll", { root: "D:\\Projects\\Game" }), "other");
});

test("a PE header past the first page is still read", async () => {
  const far = join(dir, "Far.dll");
  const bytes = Buffer.alloc(0x3000);
  bytes.write("MZ", 0, "latin1");
  bytes.writeUInt32LE(0x2000, 0x3c);
  bytes.write("PE\0\0", 0x2000, "latin1");
  bytes.writeUInt32LE(0x5eed, 0x2008);
  await writeFile(far, bytes);
  assert.equal(await readPeTimestamp(far), 0x5eed);
});
