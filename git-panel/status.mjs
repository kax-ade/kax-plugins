// Per-file git status for the daemon (`cadre.vcsStatusProvider@1`, owner 2026-10-21: VCS status is
// the VCS plugins' job). Dependency-free: it shells out to `git`, which is on the machine or is not.
//
// One call is one `git status --porcelain=v1 -z` (with `--ignored=matching` when asked), parsed into
// `{ path, status }` rows relative to the checkout root -- the shape `FileStatusEntry` carries.

import { execFile } from "node:child_process";

/**
 * How long one `git` may run. A call runs three, and the daemon waits 20 seconds for the whole
 * answer, so each gets five: a status that cannot finish inside that is reported, not left running.
 */
const TIMEOUT_MS = 5_000;
/** The most a status may print: a checkout bigger than this is reported, not truncated silently. */
const MAX_BUFFER = 32 * 1024 * 1024;

/** The seven two-letter codes git uses for an unmerged path. */
const UNMERGED = new Set(["DD", "AU", "UD", "UA", "DU", "AA", "UU"]);

/**
 * Run git in `root`, resolving stdout. Rejects with git's own sentence on failure.
 *
 * `signal` kills `git` when the daemon cancels the call (`serve`'s cancel frame). `execFile` calls
 * back on the abort at once, while `git` may still be running; the rejection waits for it to exit,
 * with SIGKILL after `cancelGraceMs`, so the service never takes the next request beside it.
 */
export function runGit(root, args, run = execFile, signal, cancelGraceMs = 2_000) {
  return new Promise((resolve, reject) => {
    const options = { timeout: TIMEOUT_MS, maxBuffer: MAX_BUFFER, encoding: "utf8", ...(signal ? { signal } : {}) };
    const child = run("git", ["-C", root, ...args], options, (error, stdout, stderr) => {
      if (error) {
        const message = (typeof stderr === "string" && stderr.trim()) || error.message;
        const failure = Object.assign(new Error(message), { code: error.code });
        const running = child !== undefined && child.exitCode === null && child.signalCode === null;
        if (signal?.aborted && running) {
          const kill = setTimeout(() => child.kill("SIGKILL"), cancelGraceMs);
          child.once("exit", () => {
            clearTimeout(kill);
            reject(failure);
          });
          return;
        }
        reject(failure);
      } else resolve(stdout);
    });
  });
}

/** One porcelain v1 status code as a `FileEntryStatus`. */
export function statusOf(xy) {
  if (xy === "??") return "untracked";
  if (xy === "!!") return "ignored";
  if (UNMERGED.has(xy)) return "conflicted";
  const x = xy[0];
  const y = xy[1];
  // The index side first, then the work tree, so a staged add stays "added" after a later edit.
  if (x === "R" || y === "R") return "renamed";
  if (x === "A" || x === "C" || y === "C") return "added";
  if (x === "D" || y === "D") return "deleted";
  if (x === "M" || y === "M" || x === "T" || y === "T") return "modified";
  return "clean";
}

/**
 * `git status --porcelain=v1 -z` output as rows. A rename or copy -- on **either** side, index or
 * work tree -- is followed by a second NUL-terminated field holding its *source* path, which is
 * skipped: the row names where it is now.
 */
export function parseStatusZ(output) {
  const fields = output.split("\0");
  const files = [];
  for (let i = 0; i < fields.length; i += 1) {
    const field = fields[i];
    if (field.length < 4) continue;
    const xy = field.slice(0, 2);
    const path = field.slice(3);
    if ("RC".includes(xy[0]) || "RC".includes(xy[1])) i += 1;
    const status = statusOf(xy);
    if (status !== "clean") files.push({ path, status });
  }
  return files;
}

/**
 * The contract method. `applies: false` when `root` is not inside a git work tree (or git is not
 * installed): the daemon then asks the next provider. An `error` is a git checkout git could not read.
 */
export async function fileStatus({ root, ignored }, run = execFile, signal) {
  let prefix;
  try {
    const inside = (await runGit(root, ["rev-parse", "--is-inside-work-tree"], run, signal)).trim();
    if (inside !== "true") return { applies: false };
    // Where `root` sits inside the repository, e.g. `packages/client/` -- empty at the top.
    prefix = (await runGit(root, ["rev-parse", "--show-prefix"], run, signal)).trim();
  } catch (error) {
    if (signal?.aborted) throw error;
    return { applies: false };
  }
  try {
    const args = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];
    if (ignored) args.push("--ignored=matching");
    // Limited to `root`, which may be a folder inside the checkout rather than its top.
    args.push("--", ".");
    const output = await runGit(root, args, run, signal);
    return { applies: true, files: relativeTo(parseStatusZ(output), prefix) };
  } catch (error) {
    // Cancelled: thrown, so `serve` answers CANCELLED rather than a git error.
    if (signal?.aborted) throw error;
    return { applies: true, error: error instanceof Error ? error.message : String(error) };
  }
}

/**
 * Porcelain v1 prints paths relative to the repository top whatever `-C` names, so a root inside the
 * checkout strips its own prefix. A path outside the prefix cannot occur under `-- .`, but is dropped
 * rather than reported under a wrong name if git ever prints one.
 */
export function relativeTo(files, prefix) {
  if (!prefix) return files;
  return files.flatMap((file) => (file.path.startsWith(prefix) ? [{ ...file, path: file.path.slice(prefix.length) }] : []));
}
