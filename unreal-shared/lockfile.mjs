/**
 * The per-project exclusive lock, and the short mutex every change to it happens under.
 *
 * # Why a mutex, and not a cleverer lock file
 *
 * A lock that is a file someone reads, judges stale and deletes has a gap between each step: a
 * second process can find it empty before it is filled, or take it over between "read the owner" and
 * "delete it", and both then run. Node offers no compare-and-delete on a path and no OS lock that dies
 * with its process. So every read-decide-write of a lock happens inside one **mutex**: a directory,
 * whose creation the file system makes atomic, held for the few milliseconds the decision takes. The
 * lock file itself is then written whole (temp file, rename) and read by nobody outside the mutex.
 *
 * A mutex left behind by a process that died inside its critical section is removed once it is
 * older than {@link MUTEX_STALE_MS} -- hundreds of times longer than any critical section here.
 *
 * Synchronous on purpose: the runner calls it on its way out, after its event loop has nothing left.
 */
import { mkdirSync, readFileSync, renameSync, rmSync, rmdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const MUTEX_STALE_MS = 10_000;
const MUTEX_WAIT_MS = 5_000;
const sleep = (ms) => Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);

/** Run `fn` holding the mutex of the locks directory `dir`. */
export function withLockMutex(dir, fn) {
  const mutex = join(dir, ".mutex");
  const deadline = Date.now() + MUTEX_WAIT_MS;
  for (;;) {
    try {
      mkdirSync(mutex);
      break;
    } catch (error) {
      if (error.code !== "EEXIST") throw error;
      try {
        if (Date.now() - statSync(mutex).mtimeMs > MUTEX_STALE_MS) { rmdirSync(mutex); continue; }
      } catch { continue; }
      if (Date.now() > deadline) throw Object.assign(new Error("The project's run lock is busy; try again."), { code: "BUSY", recoverable: true });
      sleep(15);
    }
  }
  try {
    return fn();
  } finally {
    try { rmdirSync(mutex); } catch { /* removed as stale by someone who waited too long */ }
  }
}

/** The lock's content, or `undefined` when there is none (or it is unreadable, which only a crash mid-rename could leave). */
export function readLock(path) {
  try { return JSON.parse(readFileSync(path, "utf8")); } catch { return undefined; }
}

/** Write the lock whole: a reader inside the mutex never sees it half-written. */
export function writeLock(path, value) {
  const tmp = `${path}.${process.pid}.tmp`;
  writeFileSync(tmp, JSON.stringify(value));
  renameSync(tmp, path);
}

/** Remove the lock at `path` only if `runId` still owns it. Under the mutex, so it cannot remove a successor's. */
export function releaseLock(path, runId) {
  const dir = join(path, "..");
  withLockMutex(dir, () => {
    if (readLock(path)?.runId === runId) rmSync(path, { force: true });
  });
}
