/**
 * Logged runs: the shape every long Unreal operation takes (issue #15, "UE's long operations are
 * the point of CADRE"). A build, a cook or a test pass is **started**, returns at once with a run,
 * and is then **polled** -- its state, and its log from a byte cursor -- until it is done. Nothing
 * here blocks for the length of the operation.
 *
 * A run is a directory, `<workspace>/.cadre/unreal/runs/<runId>/`:
 *
 *   meta.json     what to run and why -- written once, here, before the runner starts
 *   status.json   the runner's pid and the tool's, once it is running   (runner.mjs writes)
 *   result.json   the exit code, once it has finished                   (runner.mjs writes)
 *   cancel.json   that someone asked to stop it                         (this file writes)
 *   output.log    everything the tool printed, stdout and stderr interleaved
 *
 * Kept on disk rather than in memory because the service process does not outlive five idle
 * minutes, and because two people watching one build from two clients are two callers of the same
 * service: both read the same files.
 */
import { execFile, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, open, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { fail, workspaceRoot } from "./workspace.mjs";

const RUNNER = join(dirname(fileURLToPath(import.meta.url)), "runner.mjs");
/** Runs kept per workspace; older finished ones are deleted when a new one starts. */
export const RUN_RETENTION = 30;
/** The most a single log read returns. */
export const LOG_PAGE_BYTES = 64 * 1024;
const RUN_ID = /^run-[a-z0-9]{6,16}-[a-f0-9]{8}$/;

async function writeJson(path, value) {
  const tmp = `${path}.${process.pid}.${randomBytes(3).toString("hex")}.tmp`;
  await writeFile(tmp, `${JSON.stringify(value, null, 2)}\n`);
  await rename(tmp, path);
}

async function readJson(path) {
  try { return JSON.parse(await readFile(path, "utf8")); } catch { return undefined; }
}

/** The runs directory of a workspace, created with a `.gitignore` so nothing in it is committed. */
export async function runsDir(workspace, { create = false } = {}) {
  const root = await workspaceRoot(workspace);
  const base = join(root, ".cadre", "unreal");
  const dir = join(base, "runs");
  if (create) {
    await mkdir(dir, { recursive: true });
    const ignore = join(base, ".gitignore");
    if (!existsSync(ignore)) await writeFile(ignore, "# Written by the CADRE Unreal plugins: build logs and run state.\n*\n");
  }
  return dir;
}

function runPath(dir, runId) {
  if (typeof runId !== "string" || !RUN_ID.test(runId)) fail("INVALID_RUN", "runId is the id a start call returned, like run-lq3k2x9a-1f2e3d4c.");
  return join(dir, runId);
}

/** Whether a pid names a live process. `EPERM` means it exists but is not ours, which is alive. */
export function alive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try { process.kill(pid, 0); return true; } catch (error) { return error.code === "EPERM"; }
}

/**
 * The run as a caller sees it. `state` is derived, never stored, from which files exist:
 * `starting` (meta only, runner not yet reporting), `running`, `succeeded`/`failed` (a result),
 * `cancelled` (asked to stop, and stopped), or `lost` (no result and no live runner -- the machine
 * restarted, or the runner was killed from outside).
 */
export async function readRun(dir, runId) {
  const path = runPath(dir, runId);
  const meta = await readJson(join(path, "meta.json"));
  if (!meta) fail("RUN_NOT_FOUND", `There is no run ${runId} in this workspace. Runs older than the last ${RUN_RETENTION} are deleted.`);
  const status = await readJson(join(path, "status.json"));
  const result = await readJson(join(path, "result.json"));
  const cancel = await readJson(join(path, "cancel.json"));
  const size = await stat(join(path, "output.log")).then((s) => s.size, () => 0);
  let state;
  if (result) {
    state = cancel ? "cancelled" : result.exitCode === 0 ? "succeeded" : "failed";
  } else if (status && alive(status.runnerPid)) {
    state = cancel ? "cancelling" : "running";
  } else if (!status && Date.now() - Date.parse(meta.createdAt) < 30_000) {
    state = "starting";
  } else {
    state = cancel ? "cancelled" : "lost";
  }
  const run = {
    id: meta.id,
    kind: meta.kind,
    label: meta.label,
    projectId: meta.projectId,
    state,
    createdAt: meta.createdAt,
    startedAt: status?.startedAt,
    finishedAt: result?.finishedAt ?? cancel?.at,
    exitCode: result?.exitCode ?? undefined,
    logBytes: size,
    command: [meta.command, ...meta.args].join(" "),
    details: meta.details ?? {},
  };
  if (result?.error) run.error = result.error;
  if (result?.logCapped) run.logCapped = true;
  if (state === "lost") run.error = "The run stopped without recording a result: its runner is gone (the machine may have restarted).";
  if (run.startedAt) {
    const end = run.finishedAt ? Date.parse(run.finishedAt) : Date.now();
    run.elapsedSeconds = Math.max(0, Math.round((end - Date.parse(run.startedAt)) / 1000));
  }
  return run;
}

export const FINISHED = new Set(["succeeded", "failed", "cancelled", "lost"]);
export const isActive = (run) => !FINISHED.has(run.state);

/** Every run in the directory, newest first. */
export async function listRuns(dir, { kind, projectId, limit = RUN_RETENTION } = {}) {
  const names = await readdir(dir).catch(() => []);
  const runs = [];
  for (const name of names) {
    if (!RUN_ID.test(name)) continue;
    try { runs.push(await readRun(dir, name)); } catch { /* a half-written run is not listed */ }
  }
  runs.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  return runs.filter((r) => (!kind || r.kind === kind) && (!projectId || r.projectId === projectId)).slice(0, limit);
}

async function prune(dir) {
  const runs = await listRuns(dir, { limit: Number.MAX_SAFE_INTEGER });
  const finished = runs.filter((run) => !isActive(run));
  const excess = runs.length - RUN_RETENTION;
  if (excess <= 0) return;
  for (const run of finished.slice(-excess)) await rm(join(dir, run.id), { recursive: true, force: true });
}

/**
 * Start a run of `command args` and return it at once. `command` may instead be a function of the
 * run's directory returning `{ command, args, argv0?, windowsVerbatimArguments? }`, for a tool that
 * has to be told where to write.
 *
 * `exclusive` is a key two runs may not share while both are live -- one UBT build of a project at
 * a time, say -- and a second start is refused with the run that holds it, so a caller polls that
 * one instead of queueing a duplicate behind it.
 */
export async function startRun(workspace, options) {
  const { kind, label, projectId, cwd, env, exclusive, details } = options;
  let { command, args, argv0, windowsVerbatimArguments } = options;
  const dir = await runsDir(workspace, { create: true });
  if (exclusive) {
    const holder = (await listRuns(dir, { limit: Number.MAX_SAFE_INTEGER })).find((run) => isActive(run) && run.details?.exclusive === exclusive);
    if (holder) fail("BUSY", `${holder.label} is already running as ${holder.id}. Poll it, or cancel it before starting another.`, { detail: { runId: holder.id } });
  }
  const id = `run-${Date.now().toString(36)}-${randomBytes(4).toString("hex")}`;
  const path = join(dir, id);
  await mkdir(path);
  await writeFile(join(path, "output.log"), "");
  // A tool that writes files of its own (a test report) is pointed into the run's directory, which
  // exists only now: `command(runPath)` builds the command line from it.
  if (typeof options.command === "function") ({ command, args, argv0, windowsVerbatimArguments } = await options.command(path));
  await writeJson(join(path, "meta.json"), {
    schema: 1, id, kind, label, projectId, command, args, ...(argv0 ? { argv0 } : {}), cwd, env, windowsVerbatimArguments: Boolean(windowsVerbatimArguments),
    createdAt: new Date().toISOString(), details: { ...(details ?? {}), ...(exclusive ? { exclusive } : {}) },
  });
  const runner = spawn(process.execPath, [RUNNER, path], { detached: true, stdio: "ignore", windowsHide: true, cwd });
  runner.unref();
  await prune(dir).catch(() => {});
  return readRun(dir, id);
}

/**
 * A page of a run's log from byte `cursor`. A page ends on a line boundary unless the run is over,
 * so a caller never sees half a line it will see again; `cursor` in the answer is where the next
 * page starts, and `more` says whether anything is already waiting there.
 */
export async function readLog(dir, runId, cursor = 0, maxBytes = LOG_PAGE_BYTES) {
  const run = await readRun(dir, runId);
  const from = Number.isInteger(cursor) && cursor >= 0 ? Math.min(cursor, run.logBytes) : 0;
  const budget = Math.max(1024, Math.min(Number.isInteger(maxBytes) ? maxBytes : LOG_PAGE_BYTES, 1024 * 1024));
  const length = Math.min(budget, run.logBytes - from);
  let bytes = Buffer.alloc(0);
  if (length > 0) {
    const file = await open(join(runPath(dir, runId), "output.log"), "r");
    try {
      bytes = Buffer.alloc(length);
      await file.read(bytes, 0, length, from);
    } finally { await file.close(); }
  }
  const atEnd = from + bytes.length >= run.logBytes;
  if (!(atEnd && !isActive(run))) {
    const lastNewline = bytes.lastIndexOf(0x0a);
    if (lastNewline >= 0) bytes = bytes.subarray(0, lastNewline + 1);
    else if (!atEnd) { /* one line longer than the page: hand it over whole-page */ } else bytes = Buffer.alloc(0);
  }
  const next = from + bytes.length;
  return { run, text: bytes.toString("utf8"), cursor: next, more: next < run.logBytes };
}

/** The last `lines` lines of a run's log (from its last 256 KiB). */
export async function tailLog(dir, runId, lines = 40) {
  const run = await readRun(dir, runId);
  const window = Math.min(run.logBytes, 256 * 1024);
  if (window === 0) return { run, lines: [] };
  const file = await open(join(runPath(dir, runId), "output.log"), "r");
  const bytes = Buffer.alloc(window);
  try { await file.read(bytes, 0, window, run.logBytes - window); } finally { await file.close(); }
  const all = bytes.toString("utf8").split(/\r?\n/);
  if (all.at(-1) === "") all.pop();
  return { run, lines: all.slice(-Math.max(1, Math.min(lines, 500))) };
}

/** The whole log as text, up to `max` bytes from its start; what the diagnostics parser reads. */
export async function readWholeLog(dir, runId, max = 64 * 1024 * 1024) {
  const run = await readRun(dir, runId);
  const file = await open(join(runPath(dir, runId), "output.log"), "r");
  try {
    const length = Math.min(run.logBytes, max);
    const bytes = Buffer.alloc(length);
    await file.read(bytes, 0, length, 0);
    return { run, text: bytes.toString("utf8"), truncated: run.logBytes > max };
  } finally { await file.close(); }
}

function killTree(pid) {
  return new Promise((done) => {
    if (process.platform === "win32") {
      execFile("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true }, () => done());
    } else {
      try { process.kill(-pid, "SIGTERM"); } catch { try { process.kill(pid, "SIGTERM"); } catch { /* already gone */ } }
      setTimeout(() => { try { process.kill(-pid, "SIGKILL"); } catch { /* gone */ } done(); }, 3000);
    }
  });
}

/** Ask a run to stop, and stop it: the runner and everything it started. */
export async function cancelRun(dir, runId) {
  const before = await readRun(dir, runId);
  if (!isActive(before)) return before;
  await writeJson(join(runPath(dir, runId), "cancel.json"), { at: new Date().toISOString() });
  const status = await readJson(join(runPath(dir, runId), "status.json"));
  if (status?.runnerPid && alive(status.runnerPid)) await killTree(status.runnerPid);
  if (status?.childPid && alive(status.childPid)) await killTree(status.childPid);
  // The runner was killed before it could write its result; record one so the run reads as over.
  const resultPath = join(runPath(dir, runId), "result.json");
  if (!existsSync(resultPath)) await writeJson(resultPath, { exitCode: null, signal: "cancelled", finishedAt: new Date().toISOString() });
  return readRun(dir, runId);
}
