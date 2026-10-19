/**
 * The detached half of a logged run: `node runner.mjs <runDir>`.
 *
 * The plugin service that starts a build is a child the daemon stops after five idle minutes, and a
 * cook takes forty. So the service does not own the build: it writes `meta.json`, spawns this file
 * detached, and forgets it. This process owns the tool -- it spawns it, copies its output into
 * `output.log`, and records what happened -- and the service reads those files back whenever it is
 * asked, whether or not it is the same service process that started the run.
 *
 * Each file has one writer, so no update can be lost to another: this process writes `status.json`
 * and `result.json`; the service writes `meta.json` (before this starts) and `cancel.json`. Both are
 * written whole and renamed into place, so a reader never sees half of one.
 */
import { spawn } from "node:child_process";
import { closeSync, openSync, readFileSync, renameSync, writeFileSync, writeSync } from "node:fs";
import { join } from "node:path";

const runDir = process.argv[2];
if (!runDir) {
  process.stderr.write("usage: runner.mjs <runDir>\n");
  process.exit(2);
}

/** A log that runs away stops growing here; the run goes on, and the cut is recorded. */
const LOG_CAP = 256 * 1024 * 1024;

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

let finished = false;
function finish(result) {
  if (finished) return;
  finished = true;
  writeJson("result.json", { ...result, finishedAt: new Date().toISOString(), logCapped: capped });
  closeSync(log);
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
