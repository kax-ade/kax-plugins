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
 * `status.json`, `heartbeat`, `cancel-ack.json` and `result.json` are this process's alone; the
 * service writes only `meta.json` (before this starts) and `cancel.json` (a request). So nothing can
 * overwrite a real exit result with a guess, and every file is written whole and renamed into place.
 *
 * # Liveness is a heartbeat, not a pid
 *
 * `heartbeat` is rewritten every two seconds while this runs. A reader decides "still running" from
 * its age, and only consults a pid to tell "gone" from "not answering" -- never to signal it.
 *
 * # Cancel is a request this process carries out, on its own child
 *
 * The service never signals a process. It writes `cancel.json` with a token; this process sees a
 * token it has not handled, stops its **own child** -- whose pid cannot have been reused, because this
 * process has not reaped it -- and acknowledges the token in `cancel-ack.json`. A run is recorded as
 * cancelled only when a stop was actually sent and the child then ended; a run that finished on its
 * own first is recorded as what it was.
 */
import { execFile, spawn } from "node:child_process";
import { closeSync, existsSync, openSync, readFileSync, renameSync, rmSync, writeFileSync, writeSync } from "node:fs";
import { join } from "node:path";
import { releaseLock } from "./lockfile.mjs";

const runDir = process.argv[2];
if (!runDir) {
  process.stderr.write("usage: runner.mjs <runDir>\n");
  process.exit(2);
}

/** A log that runs away stops growing here; the run goes on, and the cut is recorded. */
const LOG_CAP = 256 * 1024 * 1024;
const HEARTBEAT_MS = 2_000;
const CANCEL_POLL_MS = 500;

function writeJson(name, value) {
  const path = join(runDir, name);
  const tmp = `${path}.${process.pid}.tmp`;
  writeFileSync(tmp, `${JSON.stringify(value, null, 2)}\n`);
  renameSync(tmp, path);
}

const readJson = (name) => { try { return JSON.parse(readFileSync(join(runDir, name), "utf8")); } catch { return undefined; } };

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
// Declared before `finish`, which clears it: a spawn that throws synchronously finishes the run
// before the watch below would otherwise exist.
let cancelWatch;

let finished = false;
/** A stop was sent to the child and accepted -- the only thing that makes a run "cancelled". */
let stopSent = false;
let stopping = false;
let handledToken;
let child;

function finish(result) {
  if (finished) return;
  finished = true;
  clearInterval(heartbeat);
  if (cancelWatch) clearInterval(cancelWatch);
  // `close` can arrive before taskkill's own callback says the stop was sent: the kill is what ended
  // the child. So a stop in flight counts too -- unless the child exited 0, which means it finished
  // on its own just before the stop reached it.
  const cancelled = stopSent || (stopping && result.exitCode !== 0);
  // A run that says when its work is done (a file in the run's directory, written last) has done it
  // even if the process then dies: Unreal's editor crashes in its own shutdown often enough.
  const finishedWork = !cancelled && result.exitCode !== 0 && Boolean(meta.doneMarker) && existsSync(join(runDir, meta.doneMarker));
  writeJson("result.json", { ...result, ...(cancelled ? { cancelled: true } : {}), ...(finishedWork ? { finishedWork: true } : {}), finishedAt: new Date().toISOString(), logCapped: capped });
  closeSync(log);
  // The exclusive lock names this run; releasing it is part of finishing, so a second run can start.
  if (meta.lockPath) {
    try { releaseLock(meta.lockPath, meta.id); } catch { /* reclaimed by the next start once this run reads as finished */ }
  }
  rmSync(join(runDir, "heartbeat"), { force: true });
}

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

/** Whether the child has been reaped -- after which its pid is not ours to signal. */
const reaped = () => child.exitCode !== null || child.signalCode !== null || finished;

/**
 * Stop the child and everything it started. Resolves with an error sentence, or nothing when the
 * stop was sent. Off Windows the follow-up `SIGKILL` is sent only while the child is still unreaped:
 * a timer that outlived the child would signal whatever process group took its number.
 */
function stopTree() {
  return new Promise((done) => {
    if (reaped()) { done("the run had already ended"); return; }
    if (process.platform === "win32") {
      execFile("taskkill", ["/PID", String(child.pid), "/T", "/F"], { windowsHide: true }, (error, _stdout, stderr) => {
        done(error ? `taskkill failed: ${String(stderr).trim() || error.message}` : undefined);
      });
      return;
    }
    try { process.kill(-child.pid, "SIGTERM"); } catch (error) { done(`SIGTERM failed: ${error.message}`); return; }
    const escalate = setTimeout(() => { if (!reaped()) { try { process.kill(-child.pid, "SIGKILL"); } catch { /* gone */ } } }, 3000);
    child.once("close", () => clearTimeout(escalate));
    done(undefined);
  });
}

cancelWatch = setInterval(() => {
  if (finished || stopping || !existsSync(join(runDir, "cancel.json"))) return;
  const request = readJson("cancel.json");
  const token = request?.token ?? request?.at;
  if (token === undefined || token === handledToken) return;
  handledToken = token;
  stopping = true;
  append(Buffer.from("\n[cadre] cancel requested; stopping the run.\n"));
  void stopTree().then((error) => {
    stopping = false;
    if (error === undefined) stopSent = true;
    else append(Buffer.from(`[cadre] could not stop the run: ${error}\n`));
    // Acknowledged either way, by token, so a reader can tell a refused cancel from a pending one.
    writeJson("cancel-ack.json", { token, at: new Date().toISOString(), ok: error === undefined, ...(error ? { error } : {}) });
  });
}, CANCEL_POLL_MS);
