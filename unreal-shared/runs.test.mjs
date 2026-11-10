import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { cancelRun, isActive, listRuns, readLog, readRun, runsDir, startRun, tailLog } from "./runs.mjs";

let workspace;
before(async () => { workspace = await mkdtemp(join(tmpdir(), "cadre-unreal-runs-")); });
// Windows refuses to remove a directory a process that is still exiting has open; retried.
after(async () => { await rm(workspace, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 }); });

const node = (script) => ({ command: process.execPath, args: ["-e", script], cwd: workspace });

async function settle(dir, id, timeoutMs = 15_000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const run = await readRun(dir, id);
    if (["succeeded", "failed", "cancelled", "lost"].includes(run.state)) return run;
    if (Date.now() > deadline) throw new Error(`run ${id} still ${run.state}`);
    await new Promise((r) => setTimeout(r, 100));
  }
}

test("a run starts at once, finishes on its own, and keeps its exit code and output", async () => {
  const started = await startRun(workspace, { kind: "build", label: "Test build", projectId: "Game.uproject",
    ...node("for (let i = 0; i < 3; i++) console.log('line ' + i); console.error('to stderr'); process.exit(3)") });
  assert.match(started.id, /^run-/);
  assert.ok(["starting", "running"].includes(started.state));
  const dir = await runsDir(workspace);
  const done = await settle(dir, started.id);
  assert.equal(done.state, "failed");
  assert.equal(done.exitCode, 3);
  const log = await readLog(dir, started.id, 0);
  // stdout and stderr share the log in the order they arrived, which is not the order printed.
  assert.deepEqual(log.text.trim().split(/\r?\n/).sort(), ["line 0", "line 1", "line 2", "to stderr"]);
  assert.equal(log.more, false);
  assert.equal(log.cursor, done.logBytes);
  // The workspace is told not to commit any of it.
  assert.equal((await readFile(join(workspace, ".cadre", "unreal", ".gitignore"), "utf8")).trim().split("\n").at(-1), "*");
});

test("a log is paged from a cursor on line boundaries, and tail gives the last lines", async () => {
  const started = await startRun(workspace, { kind: "build", label: "Long log", ...node("for (let i = 0; i < 2000; i++) console.log('row ' + String(i).padStart(4, '0'))") });
  const dir = await runsDir(workspace);
  await settle(dir, started.id);
  let cursor = 0; let pages = 0; let text = "";
  for (;;) {
    const page = await readLog(dir, started.id, cursor, 4096);
    assert.ok(page.text === "" || page.text.endsWith("\n"), "a page ends at the end of a line");
    text += page.text; cursor = page.cursor; pages += 1;
    if (!page.more) break;
  }
  assert.ok(pages > 3);
  assert.equal(text.trim().split(/\r?\n/).length, 2000);
  const tail = await tailLog(dir, started.id, 2);
  assert.deepEqual(tail.lines, ["row 1998", "row 1999"]);
});

test("an exclusive key refuses a second live run and names the first", async () => {
  const first = await startRun(workspace, { kind: "build", label: "Exclusive build", exclusive: "ubt:Game", ...node("setTimeout(() => {}, 20000)") });
  await assert.rejects(
    startRun(workspace, { kind: "build", label: "Second", exclusive: "ubt:Game", ...node("") }),
    (error) => error.code === "BUSY" && error.detail.runId === first.id,
  );
  const dir = await runsDir(workspace);
  const cancelled = await cancelRun(dir, first.id);
  assert.equal(cancelled.state, "cancelled");
});

test("cancel stops the tool and everything it started, and the run reads as cancelled", async () => {
  // The tool starts a grandchild that writes a file after two seconds; cancelling must stop both.
  const marker = join(workspace, "grandchild-ran");
  const grandchild = "setTimeout(() => require('fs').writeFileSync(process.env.CADRE_TEST_MARKER, 'x'), 2500)";
  // `detached` on Windows only, because there libuv puts a Node process's ordinary children in a job
  // object that dies with it -- a grandchild spawned that way is stopped by killing the tool alone, so
  // the test would pass without a tree kill. UBT's own children (cl.exe, UBA workers) are not Node's.
  // Elsewhere `detached` is `setsid`: the grandchild would leave the tool's process group on purpose,
  // which no group kill can follow, and an ordinary child is what a real tool starts.
  const script = `require('child_process').spawn(process.execPath, ['-e', ${JSON.stringify(grandchild)}], { stdio: 'ignore', detached: process.platform === 'win32' }).unref(); console.log('spawned'); setTimeout(() => {}, 30000)`;
  const started = await startRun(workspace, { kind: "cook", label: "Long cook", env: { CADRE_TEST_MARKER: marker }, ...node(script) });
  const dir = await runsDir(workspace);
  for (let i = 0; i < 50 && !(await readLog(dir, started.id, 0)).text.includes("spawned"); i += 1) await new Promise((r) => setTimeout(r, 100));
  assert.equal((await readRun(dir, started.id)).state, "running");
  const cancelled = await cancelRun(dir, started.id);
  assert.equal(cancelled.state, "cancelled");
  await new Promise((r) => setTimeout(r, 3500));
  assert.equal(existsSync(marker), false, "the grandchild was stopped with its parent");
  assert.equal((await readRun(dir, started.id)).state, "cancelled");
});

test("a run outlives the process that started it", async () => {
  // A separate Node process starts the run and exits at once -- what the daemon does to an idle
  // service. The run must still finish and record its result.
  const runsModule = new URL("./runs.mjs", import.meta.url).href;
  const id = execFileSync(process.execPath, ["--input-type=module", "-e", `
    import { startRun } from ${JSON.stringify(runsModule)};
    const run = await startRun(${JSON.stringify(workspace)}, { kind: "build", label: "Orphan", command: process.execPath, args: ["-e", "setTimeout(() => console.log('still here'), 1500)"], cwd: ${JSON.stringify(workspace)} });
    process.stdout.write(run.id);
  `], { encoding: "utf8" });
  const dir = await runsDir(workspace);
  const done = await settle(dir, id);
  assert.equal(done.state, "succeeded");
  assert.match((await readLog(dir, id, 0)).text, /still here/);
});

test("a command that cannot start fails the run instead of leaving it running", async () => {
  const started = await startRun(workspace, { kind: "build", label: "Missing tool", command: join(workspace, "no-such-tool.exe"), args: [], cwd: workspace });
  const dir = await runsDir(workspace);
  const done = await settle(dir, started.id);
  assert.equal(done.state, "failed");
  assert.ok(done.error);
});

test("two simultaneous starts on one exclusive key: exactly one runs (review #4)", async () => {
  const start = () => startRun(workspace, { kind: "build", label: "Racer", exclusive: "ubt:Race", ...node("setTimeout(() => {}, 20000)") });
  const outcomes = await Promise.allSettled(Array.from({ length: 6 }, start));
  const won = outcomes.filter((o) => o.status === "fulfilled");
  assert.equal(won.length, 1, "the lock is the operating system's create-if-absent, not a listing");
  assert.ok(outcomes.filter((o) => o.status === "rejected").every((o) => o.reason.code === "BUSY"));
  const dir = await runsDir(workspace);
  assert.equal((await cancelRun(dir, won[0].value.id)).state, "cancelled");
  // Finishing released the lock: the key is free again.
  const next = await start();
  await cancelRun(dir, next.id);
});

test("a run whose runner is gone reads as lost, and cancel signals nothing (review #2, #3)", async () => {
  // A run directory as a crashed or rebooted machine leaves it: status.json names pids that are
  // now *someone else's* -- here, a live bystander process -- and the heartbeat is old.
  const { spawn } = await import("node:child_process");
  const { mkdir, writeFile } = await import("node:fs/promises");
  const bystander = spawn(process.execPath, ["-e", "setTimeout(() => {}, 30000)"], { stdio: "ignore" });
  try {
    const dir = await runsDir(workspace, { create: true });
    const id = "run-aaaaaaaa-0badf00d";
    await mkdir(join(dir, id));
    const old = new Date(Date.now() - 10 * 60_000).toISOString();
    await writeFile(join(dir, id, "meta.json"), JSON.stringify({ id, kind: "build", label: "Stale", command: "x", args: [], createdAt: old }));
    await writeFile(join(dir, id, "status.json"), JSON.stringify({ runnerPid: bystander.pid, childPid: bystander.pid, startedAt: old }));
    await writeFile(join(dir, id, "heartbeat"), JSON.stringify({ at: old, pid: bystander.pid }));
    await writeFile(join(dir, id, "output.log"), "");
    assert.equal((await readRun(dir, id)).state, "lost", "a live pid is not proof the runner is alive");
    assert.equal((await cancelRun(dir, id)).state, "lost");
    await new Promise((r) => setTimeout(r, 500));
    assert.equal(bystander.exitCode, null, "the process the stale pid now names was not touched");
  } finally {
    bystander.kill();
  }
});

test("every line of a multi-megabyte log is read, in megabyte chunks (review #7, second pass #4)", async () => {
  // Over three 1 MiB chunks: filler, a compile error in the middle, multi-byte text on every filler
  // line (so some line is cut by a chunk boundary inside a character), and the verdict at the end.
  // A window, a prefix, or a decode that splits a character would each lose one of these.
  const script = [
    "const out = [];",
    "for (let i = 0; i < 40000; i++) out.push('[1/2] Compile [x64] Filler' + i + '.cpp \\u00e9\\u4e2d');",
    "out.push('D:\\\\Projects\\\\Game\\\\Source\\\\Game\\\\Private\\\\Middle.cpp(7,3): error C2065: \\'Mid\\': undeclared identifier');",
    "for (let i = 0; i < 40000; i++) out.push('[2/2] Compile [x64] Filler' + i + '.cpp \\u00e9\\u4e2d');",
    "out.push('Result: Failed (OtherCompilationError)');",
    "process.stdout.write(out.join('\\n') + '\\n');",
  ].join("");
  const started = await startRun(workspace, { kind: "build", label: "Long", ...node(script) });
  const dir = await runsDir(workspace);
  const done = await settle(dir, started.id);
  assert.ok(done.logBytes > 3 * 1024 * 1024, `the log is ${done.logBytes} bytes`);
  const { forEachLogLine } = await import("./runs.mjs");
  const { DiagnosticParser } = await import("./diagnostics.mjs");
  const parser = new DiagnosticParser();
  let lines = 0;
  let mangled = 0;
  await forEachLogLine(dir, started.id, (line) => {
    lines += 1;
    if (line.includes("\uFFFD")) mangled += 1;
    parser.feed(line);
  });
  const parsed = parser.finish();
  assert.equal(lines, 80002, "every line, none joined and none split");
  assert.equal(mangled, 0, "no character was cut in half at a chunk boundary");
  assert.equal(parsed.diagnostics.find((d) => d.code === "C2065")?.line, 7, "the error in the middle was read");
  assert.equal(parsed.result?.outcome, "Failed", "and so was the verdict at the end");
});

test("a CRLF log's lines come back without their carriage return, the last one before a newline included", async () => {
  // What an editor on Windows writes. The chunk is cut at its last `\n`, so the line just before
  // that cut used to keep its `\r` -- and a parser anchored on `$` (the test-name listing) dropped it.
  const script = "process.stdout.write(['one', 'two', 'three'].join('\\r\\n') + '\\r\\n');";
  const started = await startRun(workspace, { kind: "build", label: "Crlf", ...node(script) });
  const dir = await runsDir(workspace);
  await settle(dir, started.id);
  const { forEachLogLine } = await import("./runs.mjs");
  const lines = [];
  await forEachLogLine(dir, started.id, (line) => lines.push(line));
  assert.deepEqual(lines, ["one", "two", "three"]);
});

test("listRuns reads at most the newest 200 run directories, however many there are (review #9)", async () => {
  const { mkdir, writeFile } = await import("node:fs/promises");
  const dir = await runsDir(workspace, { create: true });
  // Started first: a start prunes to the last 30, which would delete what is written next.
  const fresh = await startRun(workspace, { kind: "build", label: "Fresh", ...node("") });
  // Two hundred and fifty complete, finished, very old runs -- the shape a workspace someone filled
  // with directories would have. Each one a listing reads costs a handful of file reads.
  for (let i = 0; i < 250; i += 1) {
    const id = `run-0000${String(i).padStart(4, "0")}-00000000`;
    await mkdir(join(dir, id), { recursive: true });
    const at = new Date(Date.UTC(2020, 0, 1, 0, 0, i)).toISOString();
    await writeFile(join(dir, id, "meta.json"), JSON.stringify({ id, kind: "build", label: "Old", command: "x", args: [], createdAt: at }));
    await writeFile(join(dir, id, "result.json"), JSON.stringify({ exitCode: 0, finishedAt: at }));
    await writeFile(join(dir, id, "output.log"), "");
  }
  const runs = await listRuns(dir, { limit: Number.MAX_SAFE_INTEGER });
  assert.ok(runs.length <= 200, `read ${runs.length} runs; the scan stops at the newest 200 names`);
  assert.equal(runs[0].id, fresh.id, "the newest comes first, found by the time in its name");
});

test("starts from six separate processes at once: exactly one wins (second pass #1)", async () => {
  const runsModule = new URL("./runs.mjs", import.meta.url).href;
  const racer = `
    import { startRun } from ${JSON.stringify(runsModule)};
    try {
      const run = await startRun(${JSON.stringify(workspace)}, { kind: "build", label: "Proc", exclusive: "ubt:Procs", command: process.execPath, args: ["-e", "setTimeout(()=>{},20000)"], cwd: ${JSON.stringify(workspace)} });
      process.stdout.write("WON " + run.id);
    } catch (error) { process.stdout.write("LOST " + error.code); }`;
  const { spawn } = await import("node:child_process");
  const outcomes = await Promise.all(Array.from({ length: 6 }, () => new Promise((resolve) => {
    const child = spawn(process.execPath, ["--input-type=module", "-e", racer]);
    let out = "";
    child.stdout.on("data", (d) => { out += d; });
    child.on("close", () => resolve(out.trim()));
  })));
  const won = outcomes.filter((o) => o.startsWith("WON"));
  assert.equal(won.length, 1, outcomes.join(" | "));
  assert.ok(outcomes.filter((o) => !o.startsWith("WON")).every((o) => o === "LOST BUSY"), outcomes.join(" | "));
  await cancelRun(await runsDir(workspace), won[0].slice(4));
});

async function fabricate(dir, id, { createdAt, heartbeatAt, pid, cancel }) {
  const { mkdir, writeFile } = await import("node:fs/promises");
  await mkdir(join(dir, id), { recursive: true });
  await writeFile(join(dir, id, "meta.json"), JSON.stringify({ id, kind: "build", label: "Made", command: "x", args: [], createdAt }));
  await writeFile(join(dir, id, "output.log"), "");
  if (heartbeatAt) await writeFile(join(dir, id, "heartbeat"), JSON.stringify({ at: heartbeatAt, pid }));
  if (pid) await writeFile(join(dir, id, "status.json"), JSON.stringify({ runnerPid: pid, startedAt: createdAt }));
  if (cancel) await writeFile(join(dir, id, "cancel.json"), JSON.stringify({ token: "t", at: createdAt }));
}

test("a runner silent for a minute with its pid still taken is unresponsive, not lost (second pass #2)", async () => {
  const { spawn } = await import("node:child_process");
  const dir = await runsDir(workspace, { create: true });
  const minuteAgo = new Date(Date.now() - 60_000).toISOString();
  const sleeper = spawn(process.execPath, ["-e", "setTimeout(() => {}, 30000)"], { stdio: "ignore" });
  try {
    await fabricate(dir, "run-aaaaaaab-0badf00d", { createdAt: minuteAgo, heartbeatAt: minuteAgo, pid: sleeper.pid });
    const run = await readRun(dir, "run-aaaaaaab-0badf00d");
    assert.equal(run.state, "unresponsive", "as after a machine slept: it may carry on");
    assert.ok(isActive(run), "so it keeps its lock and is not pruned");
  } finally { sleeper.kill(); }
  // The same silence with the pid free: the runner is gone.
  const gone = spawn(process.execPath, ["-e", ""], { stdio: "ignore" });
  await new Promise((r) => gone.on("close", r));
  await fabricate(dir, "run-aaaaaaac-0badf00d", { createdAt: minuteAgo, heartbeatAt: minuteAgo, pid: gone.pid });
  assert.equal((await readRun(dir, "run-aaaaaaac-0badf00d")).state, "lost");
});

test("a cancel sent before the runner's first heartbeat reads as cancelling (second pass #13)", async () => {
  const dir = await runsDir(workspace, { create: true });
  await fabricate(dir, "run-aaaaaaad-0badf00d", { createdAt: new Date().toISOString(), cancel: true });
  assert.equal((await readRun(dir, "run-aaaaaaad-0badf00d")).state, "cancelling");
});

test("a spawn that throws at once still records a failed result (second pass #7)", async () => {
  // A NUL in an argument makes spawn throw synchronously -- the path that once reached a variable
  // before its declaration and died without writing anything.
  const started = await startRun(workspace, { kind: "build", label: "Throws", command: process.execPath, args: ["a\u0000b"], cwd: workspace });
  const dir = await runsDir(workspace);
  const done = await settle(dir, started.id, 10_000);
  assert.equal(done.state, "failed");
  assert.match(done.error ?? "", /null bytes|NUL|\\0|invalid/i);
});

test("a start prunes every finished run beyond the newest 30, however many there are (second pass #9)", async () => {
  const { readdir } = await import("node:fs/promises");
  const dir = await runsDir(workspace, { create: true });
  const old = new Date(Date.UTC(2021, 0, 1)).toISOString();
  for (let i = 0; i < 260; i += 1) {
    const id = `run-0001${String(i).padStart(4, "0")}-00000000`;
    await fabricate(dir, id, { createdAt: old });
    const { writeFile } = await import("node:fs/promises");
    await writeFile(join(dir, id, "result.json"), JSON.stringify({ exitCode: 0, finishedAt: old }));
  }
  const fresh = await startRun(workspace, { kind: "build", label: "Pruner", ...node("") });
  await settle(dir, fresh.id);
  const left = (await readdir(dir)).filter((n) => n.startsWith("run-"));
  assert.ok(left.length <= 32, `${left.length} run directories are left`);
});

test("listRuns filters by kind and project, newest first; a malformed id is refused", async () => {
  const dir = await runsDir(workspace);
  const runs = await listRuns(dir);
  assert.ok(runs.length >= 5);
  assert.ok(runs.every((r, i) => i === 0 || runs[i - 1].createdAt >= r.createdAt));
  assert.ok((await listRuns(dir, { kind: "cook" })).every((r) => r.kind === "cook"));
  await assert.rejects(readRun(dir, "../../etc"), (error) => error.code === "INVALID_RUN");
  void fileURLToPath;
});

test("a run that wrote its done marker succeeded, whatever its exit code; one that did not, failed", async () => {
  const dir = await runsDir(workspace);
  // The editor off screen can crash in its own shutdown after the script finished (0xC0000005).
  const finished = await startRun(workspace, { kind: "asset-export", label: "Finished, then crashed", doneMarker: "done",
    command: async (runPath) => node(`require("fs").writeFileSync(${JSON.stringify(join(runPath, "done"))}, ""); process.exit(3)`) });
  const ok = await settle(dir, finished.id);
  assert.equal(ok.state, "succeeded");
  assert.equal(ok.exitCode, 3, "the exit code is kept");
  const crashed = await startRun(workspace, { kind: "asset-export", label: "Crashed halfway", doneMarker: "done", ...node("process.exit(3)") });
  assert.equal((await settle(dir, crashed.id)).state, "failed");
});

test("sleep protection reports only fresh bounded native states and warns on an active released hold", async () => {
  const { writeFile } = await import("node:fs/promises");
  const dir = await runsDir(workspace, { create: true });
  const id = "run-zzzzzzzz-0badf00d";
  const now = new Date().toISOString();
  await fabricate(dir, id, { createdAt: now, heartbeatAt: now, pid: process.pid });
  const marker = join(dir, id, "sleep-prevention.json");
  for (const state of ["held", "disabled", "unavailable", "limit", "released"]) {
    await writeFile(marker, JSON.stringify({ schema: 1, state, updatedAt: Date.now(), warning: "SECRET_PROVIDER_ERROR" }));
    const run = await readRun(dir, id);
    assert.equal(run.state, "running");
    assert.equal(run.sleepPrevention.state, state === "released" ? "unavailable" : state);
    assert.equal(Boolean(run.sleepPrevention.warning), state !== "held");
    assert.ok(!JSON.stringify(run.sleepPrevention).includes("SECRET_PROVIDER_ERROR"));
  }
  for (const protection of [
    { schema: 1, state: "held", updatedAt: Date.now() - 60_000 },
    { schema: 1, state: "held", updatedAt: Date.now() + 60_000 },
    { schema: 2, state: "held", updatedAt: Date.now() },
    { schema: 1, state: "invalid", updatedAt: Date.now() },
  ]) {
    await writeFile(marker, JSON.stringify(protection));
    assert.equal((await readRun(dir, id)).sleepPrevention.state, "unavailable");
  }
});

test("a configured native helper that cannot start rejects without a fallback or replay", async () => {
  const previous = process.env.CADRE_PLUGIN_JOB_HELPER;
  process.env.CADRE_PLUGIN_JOB_HELPER = join(workspace, "missing-cadre-helper");
  const marker = join(workspace, "no-fallback-marker");
  try {
    await assert.rejects(startRun(workspace, { kind: "build", label: "Missing helper", exclusive: "helper-failure", ...node(`require('fs').writeFileSync(${JSON.stringify(marker)}, 'unexpected')`) }), /ENOENT/);
    assert.equal(existsSync(marker), false);
  } finally {
    if (previous === undefined) delete process.env.CADRE_PLUGIN_JOB_HELPER;
    else process.env.CADRE_PLUGIN_JOB_HELPER = previous;
  }
  // The failed launch gives up its exclusive lock; a later explicit request can proceed.
  const next = await startRun(workspace, { kind: "build", label: "Explicit retry", exclusive: "helper-failure", ...node("") });
  await settle(await runsDir(workspace), next.id);
});
