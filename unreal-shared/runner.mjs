/**
 * The detached half of a logged run: `node runner.mjs <runDir>`.
 *
 * The plugin service that starts a build is a child the daemon stops after five idle minutes, and a
 * cook takes forty. So the service does not own the build: it writes `meta.json`, spawns this file
 * detached, and forgets it. This process owns the tool -- it spawns it, copies its output into
 * `output.log`, and records what happened -- and the service reads those files back whenever it is
 * asked, whether or not it is the same service process that started the run.
 *
 * # One writer per file, and this is the writer of the outcome
 *
 * `status.json`, `heartbeat` and `result.json` are this process's alone; the service writes only
 * `meta.json` (before this starts) and `cancel.json` (a request). So nothing can overwrite a real
 * exit result with a guess, and every file is written whole and renamed into place.
 *
 * # Liveness is a heartbeat, not a pid
 *
 * `heartbeat` is rewritten every few seconds while this runs. A reader decides "still running" from
 * its age, never from whether a recorded pid exists: after a reboot that pid can belong to anything,
 * and a cancel that trusted it would kill an unrelated process tree.
 *
 * # Cancel is a request this process carries out
 *
 * The service never signals a process. It writes `cancel.json`; this process sees it and stops its
 * **own child**, whose pid cannot have been reused while this process has not yet reaped it, then
 * records the outcome as cancelled -- or records that it could not stop it.
 */
import { execFile, spawn } from "node:child_process";
import { closeSync, existsSync, openSync, readFileSync, renameSync, rmSync, writeFileSync, writeSync } from "node:fs";
import { join } from "node:path";

const runDir = process.argv[2];
if (!runDir) {
  process.stderr.write("usage: runner.mjs <runDir>\n");
  process.exit(2);
}

/** A log that runs away stops growing here; the run goes on, and the cut is recorded. */
const LOG_CAP = 256 * 1024 * 1024;
export const HEARTBEAT_MS = 2_000;
const CANCEL_POLL_MS = 500;

function writeJson(name, value) {
  const path = join(runDir, name);
  const tmp = `${path}.${process.pid}.tmp`;
  writeFileSync(tmp, `${JSON.stringify(value, null, 2)}\n`);
  renameSync(tmp, path);
}

const meta = JSON.parse(readFileSync(join(runDir, "meta.json"), "utf8"));
const log = openSync(join(runDir, "output.log"), "a");
let written = 0;
let capped = false;
const append = (chunk) => {
  if (capped) return;
  const room = LOG_CAP - written;
  const bytes = chunk.length > room ? chunk.subarray(0, room) : chunk;
  writeSync(log, bytes);
  written += bytes.length;
  if (chunk.length > room) {
    capped = true;
    writeSync(log, Buffer.from(`\n[cadre] output.log reached ${LOG_CAP} bytes; later output was not kept.\n`));
  }
};

const beat = () => writeJson("heartbeat", { at: new Date().toISOString(), pid: process.pid });
beat();
const heartbeat = setInterval(beat, HEARTBEAT_MS);

let finished = false;
let cancelRequested = false;
let cancelFailure;
function finish(result) {
  if (finished) return;
  finished = true;
  clearInterval(heartbeat);
  clearInterval(cancelWatch);
  writeJson("result.json", {
    ...result,
    ...(cancelRequested ? { cancelled: true } : {}),
    ...(cancelFailure ? { cancelError: cancelFailure } : {}),
    finishedAt: new Date().toISOString(),
    logCapped: capped,
  });
  closeSync(log);
  // The exclusive lock names this run; releasing it is part of finishing, so a second run can start.
  if (meta.lockPath) {
    try {
      if (JSON.parse(readFileSync(meta.lockPath, "utf8")).runId === meta.id) rmSync(meta.lockPath, { force: true });
    } catch { /* already released, or taken by a later run */ }
  }
  rmSync(join(runDir, "heartbeat"), { force: true });
}

let child;
try {
  child = spawn(meta.command, meta.args, {
    cwd: meta.cwd,
    env: { ...process.env, ...(meta.env ?? {}) },
    stdio: ["ignore", "pipe", "pipe"],
    windowsHide: true,
    windowsVerbatimArguments: Boolean(meta.windowsVerbatimArguments),
    ...(meta.argv0 ? { argv0: meta.argv0 } : {}),
    // Its own process group off Windows, so a cancel can stop the whole tree with one signal.
    detached: process.platform !== "win32",
  });
} catch (error) {
  append(Buffer.from(`[cadre] could not start ${meta.command}: ${error.message}\n`));
  finish({ exitCode: null, error: error.message });
  process.exit(0);
}

writeJson("status.json", { runnerPid: process.pid, childPid: child.pid ?? null, startedAt: new Date().toISOString() });
child.stdout.on("data", append);
child.stderr.on("data", append);
child.on("error", (error) => {
  append(Buffer.from(`[cadre] ${meta.command} failed: ${error.message}\n`));
  finish({ exitCode: null, error: error.message });
});
child.on("close", (code, signal) => finish({ exitCode: code, signal: signal ?? null }));

/** Stop the child and everything it started. Resolves with an error sentence, or nothing. */
function stopTree(pid) {
  return new Promise((done) => {
    if (process.platform === "win32") {
      execFile("taskkill", ["/PID", String(pid), "/T", "/F"], { windowsHide: true }, (error, _stdout, stderr) => {
        done(error && !/not found|no running instance/i.test(String(stderr)) ? `taskkill failed: ${String(stderr).trim() || error.message}` : undefined);
      });
      return;
    }
    try { process.kill(-pid, "SIGTERM"); } catch (error) { if (error.code !== "ESRCH") { done(`SIGTERM failed: ${error.message}`); return; } }
    setTimeout(() => { try { process.kill(-pid, "SIGKILL"); } catch { /* gone */ } done(undefined); }, 3000);
  });
}

const cancelWatch = setInterval(() => {
  if (cancelRequested || finished || !existsSync(join(runDir, "cancel.json"))) return;
  cancelRequested = true;
  append(Buffer.from("\n[cadre] cancel requested; stopping the run.\n"));
  void stopTree(child.pid).then((error) => {
    if (error === undefined) return; // `close` follows and finishes the run as cancelled
    cancelFailure = error;
    append(Buffer.from(`[cadre] ${error}\n`));
    // The child could not be stopped. Say so, and keep the run alive: it is still running.
    cancelRequested = false;
    rmSync(join(runDir, "cancel.json"), { force: true });
  });
}, CANCEL_POLL_MS);
