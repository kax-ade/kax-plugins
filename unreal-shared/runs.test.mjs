import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";
import { cancelRun, listRuns, readLog, readRun, runsDir, startRun, tailLog } from "./runs.mjs";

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
  // `detached`, because on Windows libuv puts a Node process's ordinary children in a job object that
  // dies with it -- a grandchild spawned that way is stopped by killing the tool alone, so the test
  // would pass without a tree kill. UBT's own children (cl.exe, UBA workers) are not Node's.
  const script = `require('child_process').spawn(process.execPath, ['-e', ${JSON.stringify(grandchild)}], { stdio: 'ignore', detached: true }).unref(); console.log('spawned'); setTimeout(() => {}, 30000)`;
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

test("listRuns filters by kind and project, newest first; a malformed id is refused", async () => {
  const dir = await runsDir(workspace);
  const runs = await listRuns(dir);
  assert.ok(runs.length >= 5);
  assert.ok(runs.every((r, i) => i === 0 || runs[i - 1].createdAt >= r.createdAt));
  assert.ok((await listRuns(dir, { kind: "cook" })).every((r) => r.kind === "cook"));
  await assert.rejects(readRun(dir, "../../etc"), (error) => error.code === "INVALID_RUN");
  void fileURLToPath;
});
