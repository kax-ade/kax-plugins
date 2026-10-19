/**
 * Logged runs: the shape every long Unreal operation takes (issue #15, "UE's long operations are
 * the point of CADRE"). A build, a cook or a test pass is **started**, returns at once with a run,
 * and is then **polled** -- its state, and its log from a byte cursor -- until it is done. Nothing
 * here blocks for the length of the operation.
 *
 * A run is a directory, `<workspace>/.cadre/unreal/runs/<runId>/`:
 *
 *   meta.json     what to run and why -- written once, here, before the runner starts
 *   status.json   the runner's pid and the tool's, once it is running     (runner.mjs writes)
 *   heartbeat     rewritten every two seconds while the runner lives      (runner.mjs writes)
 *   result.json   the outcome, once it has finished -- its only writer    (runner.mjs writes)
 *   cancel.json   a request to stop it                                    (this file writes)
 *   output.log    everything the tool printed, stdout and stderr interleaved
 *
 * Kept on disk rather than in memory because the service process does not outlive five idle
 * minutes, and because two people watching one build from two clients are two callers of the same
 * service: both read the same files. **This module never signals a process** -- see runner.mjs for
 * why a persisted pid is not something to act on.
 */
import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, open, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { fail, workspaceRoot } from "./workspace.mjs";

const RUNNER = join(dirname(fileURLToPath(import.meta.url)), "runner.mjs");
/** Runs kept per workspace; older finished ones are deleted when a new one starts. */
export const RUN_RETENTION = 30;
/** Run directories a listing looks at, newest first, however many a workspace holds. */
const LIST_SCAN_LIMIT = 200;
/** The most a single log read returns. */
export const LOG_PAGE_BYTES = 64 * 1024;
/** A heartbeat older than this means the runner is gone. The runner beats every 2 s. */
export const HEARTBEAT_STALE_MS = 15_000;
/** How long a starting run may go without a heartbeat before it reads as lost. */
const START_GRACE_MS = 30_000;
/** How long `cancelRun` waits for the runner to confirm. */
const CANCEL_WAIT_MS = 15_000;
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
    await mkdir(join(base, "locks"), { recursive: true });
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

/** Milliseconds since the runner last beat, or `undefined` when it never has (or has finished). */
async function heartbeatAge(path) {
  try {
    const beat = JSON.parse(await readFile(join(path, "heartbeat"), "utf8"));
    return Math.max(0, Date.now() - Date.parse(beat.at));
  } catch {
    return undefined;
  }
}

/**
 * The run as a caller sees it. `state` is derived, never stored:
 *
 *   starting    meta only; the runner has not beaten yet (within its grace period)
 *   running     a fresh heartbeat
 *   cancelling  a fresh heartbeat and a cancel request
 *   succeeded / failed / cancelled   a result -- the runner's, and only the runner's
 *   lost        no result and no fresh heartbeat: the runner is gone (the machine restarted, or
 *               it was killed from outside), and nothing can say how the tool ended
 *
 * The result is read **again** after a stale heartbeat is seen: a runner that wrote its result and
 * removed its heartbeat between the two reads finished, it was not lost.
 */
export async function readRun(dir, runId) {
  const path = runPath(dir, runId);
  const meta = await readJson(join(path, "meta.json"));
  if (!meta) fail("RUN_NOT_FOUND", `There is no run ${runId} in this workspace. Runs older than the last ${RUN_RETENTION} are deleted.`);
  const status = await readJson(join(path, "status.json"));
  let result = await readJson(join(path, "result.json"));
  const cancel = await readJson(join(path, "cancel.json"));
  let state;
  if (result) {
    state = result.cancelled ? "cancelled" : result.exitCode === 0 ? "succeeded" : "failed";
  } else {
    const age = await heartbeatAge(path);
    if (age !== undefined && age < HEARTBEAT_STALE_MS) state = cancel ? "cancelling" : "running";
    else if (age === undefined && Date.now() - Date.parse(meta.createdAt) < START_GRACE_MS) state = "starting";
    else {
      result = await readJson(join(path, "result.json"));
      state = result ? (result.cancelled ? "cancelled" : result.exitCode === 0 ? "succeeded" : "failed") : "lost";
    }
  }
  const size = await stat(join(path, "output.log")).then((s) => s.size, () => 0);
  const run = {
    id: meta.id,
    kind: meta.kind,
    label: meta.label,
    projectId: meta.projectId,
    state,
    createdAt: meta.createdAt,
    startedAt: status?.startedAt,
    finishedAt: result?.finishedAt,
    exitCode: result?.exitCode ?? undefined,
    logBytes: size,
    command: [meta.command, ...meta.args].join(" "),
    details: meta.details ?? {},
  };
  if (result?.error) run.error = result.error;
  if (result?.cancelError) run.cancelError = result.cancelError;
  if (result?.logCapped) run.logCapped = true;
  if (state === "lost") run.error = "The run stopped without recording a result: its runner is gone (the machine may have restarted). Whatever it ran may have finished, failed, or still be running.";
  if (run.startedAt) {
    const end = run.finishedAt ? Date.parse(run.finishedAt) : Date.now();
    run.elapsedSeconds = Math.max(0, Math.round((end - Date.parse(run.startedAt)) / 1000));
  }
  return run;
}

export const FINISHED = new Set(["succeeded", "failed", "cancelled", "lost"]);
export const isActive = (run) => !FINISHED.has(run.state);

/**
 * The newest runs in the directory, newest first. A run id starts with its creation time in base 36,
 * so the newest are found from the names alone and only those are read: a workspace holding
 * thousands of directories costs one listing, not thousands of reads.
 */
export async function listRuns(dir, { kind, projectId, limit = RUN_RETENTION } = {}) {
  const names = (await readdir(dir).catch(() => [])).filter((name) => RUN_ID.test(name));
  names.sort((a, b) => (a < b ? 1 : a > b ? -1 : 0));
  const runs = [];
  for (const name of names.slice(0, LIST_SCAN_LIMIT)) {
    try { runs.push(await readRun(dir, name)); } catch { /* a half-written run is not listed */ }
  }
  runs.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  return runs.filter((r) => (!kind || r.kind === kind) && (!projectId || r.projectId === projectId)).slice(0, limit);
}

async function prune(dir) {
  const runs = await listRuns(dir, { limit: Number.MAX_SAFE_INTEGER });
  const excess = runs.length - RUN_RETENTION;
  if (excess <= 0) return;
  for (const run of runs.filter((r) => !isActive(r)).slice(-excess)) await rm(join(dir, run.id), { recursive: true, force: true });
}

/** The lock file for an exclusive key. Hashed, so a key is never a path. */
function lockPath(dir, key) {
  return join(dirname(dir), "locks", `${createHash("sha256").update(key).digest("hex").slice(0, 32)}.json`);
}

/**
 * Take the exclusive lock for `key` on behalf of `runId`, or refuse with the run that holds it.
 *
 * Created with `wx` -- the operating system's create-if-absent -- so two callers starting at the
 * same moment cannot both succeed, which a "list the runs, see none active, start one" check could.
 * A lock whose run has finished, is lost, or is gone is stale: it is removed and taken again, once.
 */
async function acquireLock(dir, key, runId, label) {
  const path = lockPath(dir, key);
  for (let attempt = 0; attempt < 2; attempt += 1) {
    try {
      const handle = await open(path, "wx");
      try { await handle.writeFile(JSON.stringify({ runId, key, at: new Date().toISOString() })); } finally { await handle.close(); }
      return path;
    } catch (error) {
      if (error.code !== "EEXIST") throw error;
    }
    const holder = await readJson(path);
    let holderRun;
    if (holder?.runId) holderRun = await readRun(dir, holder.runId).catch(() => undefined);
    // A lock written a moment ago whose run directory is not there yet is being taken right now.
    const fresh = holder?.at && Date.now() - Date.parse(holder.at) < START_GRACE_MS;
    if (holderRun ? isActive(holderRun) : fresh) {
      const name = holderRun?.label ?? "Another run";
      fail("BUSY", `${name} is already running as ${holder.runId} for this project. Poll it, or cancel it before starting ${label}.`, { detail: { runId: holder.runId } });
    }
    await rm(path, { force: true });
  }
  fail("BUSY", "The project's run lock is changing hands; try again.");
}

/**
 * Start a run of `command args` and return it at once. `command` may instead be a function of the
 * run's directory returning `{ command, args, argv0?, windowsVerbatimArguments? }`, for a tool that
 * has to be told where to write.
 *
 * `exclusive` is a key two runs may not share while both are live -- one heavy Unreal operation per
 * project -- and a second start is refused with the run that holds it, so a caller polls that one
 * instead of queueing a duplicate behind it.
 */
export async function startRun(workspace, options) {
  const { kind, label, projectId, cwd, env, exclusive, details } = options;
  let { command, args, argv0, windowsVerbatimArguments } = options;
  const dir = await runsDir(workspace, { create: true });
  const id = `run-${Date.now().toString(36)}-${randomBytes(4).toString("hex")}`;
  const lock = exclusive ? await acquireLock(dir, exclusive, id, label) : undefined;
  const path = join(dir, id);
  try {
    await mkdir(path);
    await writeFile(join(path, "output.log"), "");
    if (typeof options.command === "function") ({ command, args, argv0, windowsVerbatimArguments } = await options.command(path));
    await writeJson(join(path, "meta.json"), {
      schema: 1, id, kind, label, projectId, command, args, ...(argv0 ? { argv0 } : {}), cwd, env,
      windowsVerbatimArguments: Boolean(windowsVerbatimArguments),
      createdAt: new Date().toISOString(),
      ...(lock ? { lockPath: lock } : {}),
      details: { ...(details ?? {}), ...(exclusive ? { exclusive } : {}) },
    });
    const runner = spawn(process.execPath, [RUNNER, path], { detached: true, stdio: "ignore", windowsHide: true, cwd });
    runner.unref();
  } catch (error) {
    if (lock) await rm(lock, { force: true });
    throw error;
  }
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
  if (length > 0) bytes = await readRange(join(runPath(dir, runId), "output.log"), from, length);
  const atEnd = from + bytes.length >= run.logBytes;
  if (!(atEnd && !isActive(run))) {
    const lastNewline = bytes.lastIndexOf(0x0a);
    if (lastNewline >= 0) bytes = bytes.subarray(0, lastNewline + 1);
    else if (atEnd) bytes = Buffer.alloc(0);
    // else: one line longer than the page, handed over whole-page rather than never.
  }
  const next = from + bytes.length;
  return { run, text: bytes.toString("utf8"), cursor: next, more: next < run.logBytes };
}

async function readRange(path, from, length) {
  const file = await open(path, "r");
  try {
    const bytes = Buffer.alloc(length);
    const { bytesRead } = await file.read(bytes, 0, length, from);
    return bytes.subarray(0, bytesRead);
  } finally { await file.close(); }
}

/** The last `lines` lines of a run's log (from its last 256 KiB). */
export async function tailLog(dir, runId, lines = 40) {
  const run = await readRun(dir, runId);
  const window = Math.min(run.logBytes, 256 * 1024);
  if (window === 0) return { run, lines: [] };
  const bytes = await readRange(join(runPath(dir, runId), "output.log"), run.logBytes - window, window);
  const all = bytes.toString("utf8").split(/\r?\n/);
  if (all.at(-1) === "") all.pop();
  return { run, lines: all.slice(-Math.max(1, Math.min(lines, 500))) };
}

/** Bytes of a log the diagnostics parser reads: the start, and the end. */
export const PARSE_HEAD_BYTES = 16 * 1024 * 1024;
export const PARSE_TAIL_BYTES = 48 * 1024 * 1024;

/**
 * The log as text for the diagnostics parser. A log within the head and tail budgets is read whole;
 * a longer one is its first 16 MiB and its last 48 MiB, joined by a marker line -- because the
 * errors that matter are early (the first compile error) **and late** (a cook error, the tool's own
 * verdict), and reading only a prefix would miss the verdict of exactly the longest runs.
 */
export async function readWholeLog(dir, runId, { headBytes = PARSE_HEAD_BYTES, tailBytes = PARSE_TAIL_BYTES } = {}) {
  const run = await readRun(dir, runId);
  const path = join(runPath(dir, runId), "output.log");
  if (run.logBytes <= headBytes + tailBytes) {
    return { run, text: (await readRange(path, 0, run.logBytes)).toString("utf8"), truncated: false };
  }
  const head = (await readRange(path, 0, headBytes)).toString("utf8");
  const tail = (await readRange(path, run.logBytes - tailBytes, tailBytes)).toString("utf8");
  const skipped = run.logBytes - headBytes - tailBytes;
  // The tail starts mid-line; its first partial line is dropped rather than misread.
  return { run, text: `${head}\n\n[cadre] ${skipped} bytes of the log were not read here.\n\n${tail.slice(tail.indexOf("\n") + 1)}`, truncated: true };
}

/**
 * Ask a run to stop, and wait (up to 15 s) for its runner to say it has. The runner stops its own
 * child and records the outcome; this only writes the request. A run that does not confirm in time
 * is returned as it is -- `cancelling` -- rather than declared stopped, and a lost run cannot be
 * stopped by anyone here, so it is returned unchanged.
 */
export async function cancelRun(dir, runId, { waitMs = CANCEL_WAIT_MS } = {}) {
  const before = await readRun(dir, runId);
  if (!isActive(before)) return before;
  await writeJson(join(runPath(dir, runId), "cancel.json"), { at: new Date().toISOString() });
  const deadline = Date.now() + waitMs;
  for (;;) {
    const run = await readRun(dir, runId);
    if (!isActive(run) || Date.now() > deadline) return run;
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}
