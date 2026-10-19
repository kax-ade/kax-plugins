import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { cancelRun, runsDir } from "../unreal-shared/runs.mjs";
import { makeFixture, request, runMeta } from "../unreal-shared/test-support.mjs";
import { handlers } from "./handlers.mjs";

let fx;
before(async () => { fx = await makeFixture(); });
after(async () => { await fx.cleanup(); });
const call = (op, params, options) => handlers[op](request(fx, op, params, options));
const host = process.platform === "win32" ? "Win64" : process.platform === "darwin" ? "Mac" : "Linux";

/** The run's tool arguments without the Windows quoting, for comparison. */
const plain = (meta) => meta.args.map((a) => a.replace(/="(.*)"$/, "=$1").replace(/^"(.*)"$/, "$1"));

async function settle(runId) {
  for (let i = 0; i < 100; i += 1) {
    const { run } = await call("run.status", { runId });
    if (!["starting", "running", "cancelling"].includes(run.state)) return run;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("run did not finish");
}

test("status: engine tools, targets, and the Editor target as the default", async () => {
  const status = await call("status");
  assert.equal(status.engine.version, "5.7.4");
  assert.deepEqual(status.engine.tools.sort(), ["editor", "editorCmd", "insights", "uat", "ubt"]);
  assert.equal(status.defaultTarget, "GameEditor");
  assert.equal(status.platform, host);
});

test("build: UBT with the target, platform, configuration and project, started at once", async () => {
  const { run, next } = await call("build.start", { configuration: "debuggame" });
  assert.match(next, /build_status/);
  assert.equal(run.kind, "build");
  assert.equal(run.label, `Build GameEditor ${host} DebugGame`);
  const meta = await runMeta(fx, run.id);
  assert.match(meta.command, /UnrealBuildTool(\.exe)?$/);
  const args = plain(meta);
  assert.deepEqual(args.slice(0, 3), ["GameEditor", host, "DebugGame"]);
  assert.ok(args.some((a) => a.startsWith("-Project=") && a.endsWith("Game.uproject")));
  assert.ok(args.includes("-WaitMutex"));
  // The fake UBT is Node, which fails on a UBT command line: the run ends, and reads as failed.
  assert.equal((await settle(run.id)).state, "failed");
});

test("rebuild and clean are UBT flags; an unknown target or configuration is refused", async () => {
  const { run } = await call("build.start", { mode: "rebuild", target: "Game" });
  assert.ok(plain(await runMeta(fx, run.id)).includes("-Rebuild"));
  await settle(run.id);
  await assert.rejects(call("build.start", { target: "Nope" }), (e) => e.code === "UNKNOWN_TARGET" && /GameEditor \(Editor\)/.test(e.message));
  await assert.rejects(call("build.start", { configuration: "Fast" }), (e) => e.code === "INVALID_PARAMS");
  await assert.rejects(call("build.start", { target: "A B" }), (e) => e.code === "INVALID_PARAMS");
});

test("a start without write access is refused before anything runs", async () => {
  await assert.rejects(call("build.start", {}, { canWrite: false }), (e) => e.code === "FORBIDDEN");
  await assert.rejects(call("cook.start", {}, { canWrite: false }), (e) => e.code === "FORBIDDEN");
  await assert.rejects(call("run.cancel", { runId: "run-aaaaaa-00000000" }, { canWrite: false }), (e) => e.code === "FORBIDDEN");
});

test("cook and package go through BuildCookRun; the archive stays in the workspace", async () => {
  const cook = await call("cook.start", { maps: ["/Game/Maps/Main"] });
  const cookArgs = plain(await runMeta(fx, cook.run.id));
  assert.equal(cookArgs[0], "BuildCookRun");
  assert.ok(cookArgs.includes("-cook") && cookArgs.includes("-skipstage") && cookArgs.includes("-noP4"));
  assert.ok(cookArgs.includes("-map=/Game/Maps/Main"));
  await settle(cook.run.id);
  const pkg = await call("package.start", { configuration: "Shipping" });
  const pkgArgs = plain(await runMeta(fx, pkg.run.id));
  for (const flag of ["-build", "-cook", "-stage", "-pak", "-archive", "-distribution"]) assert.ok(pkgArgs.includes(flag), flag);
  const archive = pkgArgs.find((a) => a.startsWith("-archivedirectory="));
  assert.ok(archive.includes(fx.workspace.split(/[\\/]/).pop()) && /CadrePackages/.test(archive));
  await settle(pkg.run.id);
  await assert.rejects(call("package.start", { archiveDirectory: "../escape" }), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
  await assert.rejects(call("cook.start", { maps: ["a;b"] }), (e) => e.code === "INVALID_PARAMS");
});

test("a link halfway down an archive path creates nothing outside the workspace (review #1)", async () => {
  const { mkdir, symlink } = await import("node:fs/promises");
  const { existsSync } = await import("node:fs");
  const { join } = await import("node:path");
  const outside = join(fx.root, "outside");
  await mkdir(outside, { recursive: true });
  // A junction on Windows (no privilege needed), a directory symlink elsewhere.
  await symlink(outside, join(fx.workspace, "escape"), process.platform === "win32" ? "junction" : "dir");
  await assert.rejects(call("package.start", { archiveDirectory: "escape/new/deeper" }), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
  assert.equal(existsSync(join(outside, "new")), false, "the refusal came before any directory was made out there");
});

test("one heavy run per project: a second start names the first", async () => {
  // A long-lived fake: Node reading a script that waits.
  const first = await call("build.start", {});
  // The fake UBT exits at once, so hold the project with a run that does not.
  await settle(first.run.id);
  const { startRun } = await import("../unreal-shared/runs.mjs");
  const holder = await startRun(fx.workspace, { kind: "cook", label: "Holder", projectId: fx.projectId, command: process.execPath, args: ["-e", "setTimeout(()=>{},20000)"], cwd: fx.workspace, exclusive: `project:${fx.projectId}` });
  await assert.rejects(call("build.start", {}), (e) => e.code === "BUSY" && e.detail.runId === holder.id);
  await cancelRun(await runsDir(fx.workspace), holder.id);
});

test("build_errors and build_status read the newest build when no runId is given", async () => {
  const status = await call("run.status", {});
  assert.ok(["build", "cook", "package"].includes(status.run.kind));
  const errors = await call("run.errors", { severity: "all" });
  assert.ok(Array.isArray(errors.diagnostics));
  const list = await call("run.list", { limit: 3 });
  assert.equal(list.runs.length, 3);
  await assert.rejects(call("run.status", { runId: "nope" }), (e) => e.code === "INVALID_RUN");
});
