/**
 * Logged runs: the shape every long Unreal operation takes (issue #15, "UE's long operations are
 * the point of CADRE"). A build, a cook or a test pass is **started**, returns at once with a run,
 * and is then **polled** -- its state, and its log from a byte cursor -- until it is done. Nothing
 * here blocks for the length of the operation.
 *
 * A run is a directory, `<workspace>/.cadre/unreal/runs/<runId>/`:
 *
 *   meta.json        what to run and why -- written once, here, before the runner starts
 *   status.json      the runner's pid and the tool's, once it is running   (runner.mjs writes)
 *   heartbeat        rewritten every two seconds while the runner lives    (runner.mjs writes)
 *   result.json      the outcome -- its only writer                        (runner.mjs writes)
 *   cancel.json      a request to stop it, with a token                    (this file writes)
 *   cancel-ack.json  the runner's answer to that token                     (runner.mjs writes)
 *   output.log       everything the tool printed, stdout and stderr interleaved
 *
 * Kept on disk rather than in memory because the service process does not outlive five idle
 * minutes, and because two people watching one build from two clients are two callers of the same
 * service: both read the same files. **This module never signals a process**: see runner.mjs for
 * why a persisted pid is not something to act on.
 */
import { spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, open, readFile, readdir, rename, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { readLock, releaseLock, withLockMutex, writeLock } from "./lockfile.mjs";
import { fail, workspaceRoot } from "./workspace.mjs";

const RUNNER = join(dirname(fileURLToPath(import.meta.url)), "runner.mjs");
/** Runs kept per workspace; older finished ones are deleted when a new one starts. */
export const RUN_RETENTION = 30;
/** Run directories a listing reads, newest first, however many a workspace holds. */
const LIST_READ_BUDGET = 200;
/** The most a single log read returns. */
export const LOG_PAGE_BYTES = 64 * 1024;
/** A heartbeat older than this means the runner is not answering. It beats every 2 s. */
export const HEARTBEAT_STALE_MS = 15_000;
/**
 * A runner that has not beaten for this long, whose pid is still taken, is declared lost. Until
 * then it is `unresponsive` -- a machine that slept, a process stopped in a debugger -- and keeps
 * its lock and its directory, because it may well wake up and carry on.
 */
export const UNRESPONSIVE_LOST_MS = 10 * 60_000;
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

/** Whether `pid` names a process at all. Used only to tell "gone" from "not answering", never to signal. */
function pidExists(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try { process.kill(pid, 0); return true; } catch (error) { return error.code === "EPERM"; }
}

// `finishedWork`: the runner found the run's completion marker (`doneMarker`), so the work was done
// whatever the exit code says -- an editor that crashes in its own shutdown after a script finished.
const outcomeOf = (result) => (result.cancelled ? "cancelled" : result.exitCode === 0 || result.finishedWork ? "succeeded" : "failed");

/**
 * The run as a caller sees it. `state` is derived, never stored:
 *
 *   starting      meta only; the runner has not beaten yet (within its grace period)
 *   running       a fresh heartbeat
 *   cancelling    a cancel request the runner has not answered yet
 *   unresponsive  no fresh heartbeat, but the runner's pid is still taken and it has not been long:
 *                 it may be asleep with the machine. Still holds its lock.
 *   succeeded / failed / cancelled   a result -- the runner's, and only the runner's
 *   lost          no result, and the runner is gone (its pid is free, or it has been silent too
 *                 long): nothing can say how the tool ended
 *
 * The result is read **again** before anything is called lost or unresponsive: a runner that wrote
 * its result and removed its heartbeat between two reads finished, it was not lost.
 */
export async function readRun(dir, runId) {
  const path = runPath(dir, runId);
  const meta = await readJson(join(path, "meta.json"));
  if (!meta) fail("RUN_NOT_FOUND", `There is no run ${runId} in this workspace. Runs older than the last ${RUN_RETENTION} are deleted.`);
  const status = await readJson(join(path, "status.json"));
  let result = await readJson(join(path, "result.json"));
  const cancel = await readJson(join(path, "cancel.json"));
  const ack = await readJson(join(path, "cancel-ack.json"));
  // A cancel is pending until the runner acknowledges its token; a refused one is reported, and the
  // run goes on being what it is.
  const cancelPending = Boolean(cancel) && (ack?.token ?? null) !== (cancel.token ?? cancel.at);
  let state;
  if (result) state = outcomeOf(result);
  else {
    let beat;
    try { beat = JSON.parse(await readFile(join(path, "heartbeat"), "utf8")); } catch { /* none yet, or finished */ }
    const age = beat ? Math.max(0, Date.now() - Date.parse(beat.at)) : undefined;
    if (age !== undefined && age < HEARTBEAT_STALE_MS) state = cancelPending ? "cancelling" : "running";
    else if (age === undefined && Date.now() - Date.parse(meta.createdAt) < START_GRACE_MS) state = cancelPending ? "cancelling" : "starting";
    else {
      result = await readJson(join(path, "result.json"));
      if (result) state = outcomeOf(result);
      else {
        const pid = beat?.pid ?? status?.runnerPid;
        const silentFor = age ?? Date.now() - Date.parse(meta.createdAt);
        state = pidExists(pid) && silentFor < UNRESPONSIVE_LOST_MS ? "unresponsive" : "lost";
      }
    }
  }
  const protection = await readJson(join(path, "sleep-prevention.json"));
  const protectedState = protection?.schema === 1 && ["held", "disabled", "limit", "released", "unavailable"].includes(protection.state)
    && Number.isSafeInteger(protection.updatedAt) && Date.now() - protection.updatedAt >= 0 && Date.now() - protection.updatedAt < HEARTBEAT_STALE_MS;
  const activeReleased = protectedState && protection.state === "released" && !["succeeded", "failed", "cancelled", "lost"].includes(state);
  const sleepPrevention = protectedState && !activeReleased ? {
    state: protection.state,
    warning: ["disabled", "limit", "unavailable"].includes(protection.state)
      ? (protection.state === "disabled" ? "Sleep prevention is off. This machine may sleep while work continues."
        : protection.state === "limit" ? "The six-hour sleep-prevention limit was reached. Work continues; this machine may sleep."
        : "Sleep prevention is unavailable. Work continues; this machine may sleep.") : null,
  } : {state: "unavailable", warning: "Sleep prevention is not reporting. Work continues; this machine may sleep."};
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
    ...(result?.finishedWork ? { note: "The work finished; the process then exited abnormally (an editor crashing in its own shutdown), which does not undo it." } : {}),
    logBytes: size,
    command: [meta.command, ...meta.args].join(" "),
    details: meta.details ?? {},
    sleepPrevention,
  };
  if (result?.error) run.error = result.error;
  if (ack && ack.ok === false && !cancelPending) run.cancelError = ack.error;
  if (result?.logCapped) run.logCapped = true;
  if (state === "unresponsive") run.error = "The run's runner has not answered for a while; the machine may have slept. It keeps the project until it answers or is declared lost.";
  if (state === "lost") run.error = "The run stopped without recording a result: its runner is gone (the machine may have restarted). Whatever it ran may have finished, failed, or still be running.";
  if (run.startedAt) {
    const end = run.finishedAt ? Date.parse(run.finishedAt) : Date.now();
    run.elapsedSeconds = Math.max(0, Math.round((end - Date.parse(run.startedAt)) / 1000));
  }
  return run;
}

export const FINISHED = new Set(["succeeded", "failed", "cancelled", "lost"]);
export const isActive = (run) => !FINISHED.has(run.state);

/** Run directory names, newest first. A run id starts with its creation time in base 36. */
async function runNames(dir) {
  const names = (await readdir(dir).catch(() => [])).filter((name) => RUN_ID.test(name));
  return names.sort((a, b) => (a < b ? 1 : a > b ? -1 : 0));
}

/**
 * The newest runs matching `kind` and `projectId`, newest first. Reads directories newest first and
 * stops at `limit` matches or {@link LIST_READ_BUDGET} reads, whichever comes first, so a workspace
 * holding thousands costs a bounded amount of work -- and a match is found even when unrelated runs
 * are newer, as long as it is within the budget.
 */
export async function listRuns(dir, { kind, projectId, limit = RUN_RETENTION } = {}) {
  const runs = [];
  let read = 0;
  for (const name of await runNames(dir)) {
    if (runs.length >= limit || read >= LIST_READ_BUDGET) break;
    read += 1;
    let run;
    try { run = await readRun(dir, name); } catch { continue; }
    if ((!kind || run.kind === kind) && (!projectId || run.projectId === projectId)) runs.push(run);
  }
  // Read newest-name first, returned newest-created first: the same order for every run this code
  // made, and the right one for a directory that arrived by other means.
  return runs.sort((a, b) => b.createdAt.localeCompare(a.createdAt));
}

/**
 * Delete the oldest finished runs beyond {@link RUN_RETENTION}, walking every name -- oldest first,
 * so nothing is left behind unseen. A run that is still active, or still holds a lock, is kept.
 */
async function prune(dir) {
  const names = await runNames(dir);
  let excess = names.length - RUN_RETENTION;
  for (const name of [...names].reverse()) {
    if (excess <= 0) break;
    let run;
    try { run = await readRun(dir, name); } catch { await rm(join(dir, name), { recursive: true, force: true }); excess -= 1; continue; }
    if (isActive(run)) continue;
    await rm(join(dir, name), { recursive: true, force: true });
    excess -= 1;
  }
}

/** The lock file for an exclusive key. Hashed, so a key is never a path. */
function lockPath(dir, key) {
  return join(dirname(dir), "locks", `${createHash("sha256").update(key).digest("hex").slice(0, 32)}.json`);
}

/**
 * Take the exclusive lock for `key` on behalf of `runId`, or refuse with the run that holds it. The
 * whole read-decide-write happens under the locks directory's mutex (`lockfile.mjs`), so two callers
 * starting at once are serialised and exactly one wins. A lock whose run has finished or is lost is
 * stale and is taken over; one written moments ago by a run whose directory is not there yet is not.
 */
async function acquireLock(dir, key, runId, label) {
  const path = lockPath(dir, key);
  // The holder's state is read *outside* the mutex (it is async and slow), then confirmed inside
  // against the lock as it is then: if the holder changed in between, the decision is retaken.
  for (let attempt = 0; attempt < 3; attempt += 1) {
    const seen = readLock(path);
    const holder = seen?.runId ? await readRun(dir, seen.runId).catch(() => undefined) : undefined;
    const outcome = withLockMutex(dirname(path), () => {
      const now = readLock(path);
      if ((now?.runId ?? null) !== (seen?.runId ?? null)) return "retry";
      if (now) {
        const fresh = Date.now() - Date.parse(now.at) < START_GRACE_MS;
        if (holder ? isActive(holder) : fresh) return { busy: now.runId, label: holder?.label };
      }
      writeLock(path, { runId, key, at: new Date().toISOString() });
      return "taken";
    });
    if (outcome === "taken") return path;
    if (outcome === "retry") continue;
    fail("BUSY", `${outcome.label ?? "Another run"} is already running as ${outcome.busy} for this project. Poll it, or cancel it before starting ${label}.`, { detail: { runId: outcome.busy } });
  }
  fail("BUSY", "The project's run lock is changing hands; try again.");
}

/** Give up a lock this process took, if it still holds it (a run that failed to start). */
const dropLock = (path, runId) => releaseLock(path, runId);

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
  const { kind, label, projectId, cwd, exclusive, details, doneMarker } = options;
  let { env } = options;
  let { command, args, argv0, windowsVerbatimArguments } = options;
  const dir = await runsDir(workspace, { create: true });
  const id = `run-${Date.now().toString(36)}-${randomBytes(4).toString("hex")}`;
  const lock = exclusive ? await acquireLock(dir, exclusive, id, label) : undefined;
  const path = join(dir, id);
  try {
    await mkdir(path);
    await writeFile(join(path, "output.log"), "");
    if (typeof options.command === "function") {
      const built = await options.command(path);
      ({ command, args, argv0, windowsVerbatimArguments } = built);
      // A tool told where to write is often told through its environment too.
      if (built.env) env = { ...(env ?? {}), ...built.env };
    }
    await writeJson(join(path, "meta.json"), {
      schema: 1, id, kind, label, projectId, command, args, ...(argv0 ? { argv0 } : {}), cwd, env,
      windowsVerbatimArguments: Boolean(windowsVerbatimArguments),
      createdAt: new Date().toISOString(),
      ...(lock ? { lockPath: lock } : {}),
      ...(doneMarker ? { doneMarker } : {}),
      details: { ...(details ?? {}), ...(exclusive ? { exclusive } : {}) },
    });
    const helper = process.env.CADRE_PLUGIN_JOB_HELPER;
    const protectedRunner = typeof helper === "string" && helper.length > 0;
    // Native owns the hold until this exact detached runner exits, even if this service or the
    // daemon restarts. Existing result/cancel/lock semantics stay with runner.mjs.
    const runner = spawn(protectedRunner ? helper : process.execPath,
      protectedRunner ? ["--plugin-job-runner", process.execPath, RUNNER, path] : [RUNNER, path],
      { detached: true, stdio: "ignore", windowsHide: true, cwd });
    await new Promise((resolve, reject) => { runner.once("spawn", resolve); runner.once("error", reject); });
    runner.unref();
  } catch (error) {
    if (lock) dropLock(lock, id);
    throw error;
  }
  await prune(dir).catch(() => {});
  return readRun(dir, id);
}

/** `length` bytes from `from`, or fewer at end of file -- however many reads that takes. */
async function readRange(path, from, length) {
  const file = await open(path, "r");
  try {
    const bytes = Buffer.alloc(length);
    let filled = 0;
    while (filled < length) {
      const { bytesRead } = await file.read(bytes, filled, length - filled, from + filled);
      if (bytesRead === 0) break;
      filled += bytesRead;
    }
    return bytes.subarray(0, filled);
  } finally { await file.close(); }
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

const STREAM_CHUNK = 1024 * 1024;

/**
 * Every line of a run's log, in order, to `onLine` -- read a megabyte at a time, so a log of any size
 * is read whole without being held whole. A line split across two chunks is joined before it is
 * handed over; a single line longer than a chunk is handed over in chunk-sized pieces.
 */
const withoutCr = (line) => (line.endsWith("\r") ? line.slice(0, -1) : line);

export async function forEachLogLine(dir, runId, onLine) {
  const run = await readRun(dir, runId);
  const path = join(runPath(dir, runId), "output.log");
  const file = await open(path, "r");
  try {
    const buffer = Buffer.alloc(STREAM_CHUNK);
    // Carried as bytes, not text: decoding only up to a newline means a multi-byte character is
    // never cut in half between two chunks.
    let carry = Buffer.alloc(0);
    let position = 0;
    while (position < run.logBytes) {
      const { bytesRead } = await file.read(buffer, 0, Math.min(STREAM_CHUNK, run.logBytes - position), position);
      if (bytesRead === 0) break;
      position += bytesRead;
      const combined = Buffer.concat([carry, buffer.subarray(0, bytesRead)]);
      const cut = combined.lastIndexOf(0x0a);
      if (cut < 0) {
        if (combined.length > STREAM_CHUNK) { onLine(combined.toString("utf8")); carry = Buffer.alloc(0); } else carry = combined;
        continue;
      }
      // The text stops *before* the last `\n`, so on a CRLF log its final line still ends in the
      // `\r` that preceded it; `split` alone would hand that line over with it, and a parser anchored
      // on `$` drops it. Every line is stripped of one trailing `\r`, the carried tail included.
      const lines = combined.subarray(0, cut).toString("utf8").split("\n");
      for (const line of lines) onLine(withoutCr(line));
      carry = Buffer.from(combined.subarray(cut + 1));
    }
    if (carry.length) onLine(withoutCr(carry.toString("utf8")));
  } finally { await file.close(); }
  return run;
}

/**
 * Ask a run to stop, and wait (up to 15 s) for its runner to answer. The runner stops its own child
 * and records the outcome; this only writes the request, with a token the runner acknowledges. A run
 * that has not answered in time is returned as it is -- `cancelling` -- rather than declared stopped;
 * a lost run cannot be stopped by anyone here, so it is returned unchanged.
 */
export async function cancelRun(dir, runId, { waitMs = CANCEL_WAIT_MS } = {}) {
  const before = await readRun(dir, runId);
  if (!isActive(before) || before.state === "unresponsive") return before;
  const token = randomBytes(8).toString("hex");
  await writeJson(join(runPath(dir, runId), "cancel.json"), { token, at: new Date().toISOString() });
  const deadline = Date.now() + waitMs;
  for (;;) {
    const run = await readRun(dir, runId);
    if (!isActive(run) || Date.now() > deadline) return run;
    const ack = await readJson(join(runPath(dir, runId), "cancel-ack.json"));
    if (ack?.token === token && ack.ok === false) return run; // refused: `cancelError` says why
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}
