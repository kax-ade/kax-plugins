// The Git plugin's file status (`cadre.vcsStatusProvider@1`, owner 2026-10-21): the porcelain
// mapping on its own, and once against a real `git` in a scratch repository.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { EventEmitter } from "node:events";
import { test } from "node:test";
import { fileStatus, parseStatusZ, relativeTo, runGit, statusOf } from "./status.mjs";
import { handlers } from "./service.mjs";

test("maps every porcelain code a checkout can show", () => {
  assert.equal(statusOf("??"), "untracked");
  assert.equal(statusOf("!!"), "ignored");
  for (const xy of ["UU", "AA", "DD", "AU", "UA", "DU", "UD"]) assert.equal(statusOf(xy), "conflicted", xy);
  assert.equal(statusOf("R "), "renamed");
  assert.equal(statusOf("A "), "added");
  assert.equal(statusOf("AM"), "added");
  assert.equal(statusOf("C "), "added");
  assert.equal(statusOf(" D"), "deleted");
  assert.equal(statusOf(" M"), "modified");
  assert.equal(statusOf("T "), "modified");
});

test("reads a rename's new path and skips its source field", () => {
  const output = "R  new.ts\0old.ts\0 M a.ts\0?? b.ts\0";
  assert.deepEqual(parseStatusZ(output), [
    { path: "new.ts", status: "renamed" },
    { path: "a.ts", status: "modified" },
    { path: "b.ts", status: "untracked" },
  ]);
});

// Codex review, P2: a work-tree-side rename or copy also carries a source field. Its source name is
// chosen to look like a record, so a parser that kept it would report a bogus row.
test("skips the source field of a work-tree-side rename or copy too", () => {
  const output = " R moved.ts\0 M fake.ts\0 C copy.ts\0orig.ts\0 M real.ts\0";
  assert.deepEqual(parseStatusZ(output), [
    { path: "moved.ts", status: "renamed" },
    { path: "copy.ts", status: "added" },
    { path: "real.ts", status: "modified" },
  ]);
});

test("strips a subfolder root's prefix", () => {
  assert.deepEqual(relativeTo([{ path: "pkg/a.ts", status: "modified" }, { path: "other/b.ts", status: "added" }], "pkg/"), [
    { path: "a.ts", status: "modified" },
  ]);
});

const git = (cwd, ...args) => execFileSync("git", ["-C", cwd, ...args], { encoding: "utf8" });

test("answers for a real checkout, ignored files only when asked, and not for a plain folder", async () => {
  const repo = await mkdtemp(join(tmpdir(), "cadre-git-status-"));
  try {
    git(repo, "init", "-q");
    git(repo, "config", "user.email", "t@example.com");
    git(repo, "config", "user.name", "T");
    await writeFile(join(repo, ".gitignore"), "dist/\n");
    await writeFile(join(repo, "kept.ts"), "a\n");
    await mkdir(join(repo, ".github"));
    await writeFile(join(repo, ".github", "ci.yml"), "on: push\n");
    git(repo, "add", ".");
    git(repo, "commit", "-q", "-m", "init");
    await writeFile(join(repo, "kept.ts"), "b\n");
    await writeFile(join(repo, "new.ts"), "c\n");
    await mkdir(join(repo, "dist"));
    await writeFile(join(repo, "dist", "out.js"), "d\n");

    const plain = await fileStatus({ root: repo, ignored: false });
    assert.equal(plain.applies, true);
    assert.deepEqual(new Set(plain.files.map((f) => `${f.status}:${f.path}`)), new Set(["modified:kept.ts", "untracked:new.ts"]));

    const withIgnored = await fileStatus({ root: repo, ignored: true });
    assert.ok(withIgnored.files.some((f) => f.status === "ignored" && f.path === "dist/"), JSON.stringify(withIgnored.files));
    // A tracked dot-folder is work, not ignored.
    assert.ok(!withIgnored.files.some((f) => f.path.startsWith(".github")));

    const folder = await mkdtemp(join(tmpdir(), "cadre-not-git-"));
    assert.deepEqual(await fileStatus({ root: folder, ignored: false }), { applies: false });
    await rm(folder, { recursive: true, force: true });
  } finally {
    await rm(repo, { recursive: true, force: true });
  }
});

test("the service reads the workspace the daemon authorized, not a root from params", async () => {
  const seen = [];
  const run = (_cmd, args, _opts, done) => { seen.push(args[1]); done(null, args.includes("--show-prefix") ? "\n" : args.includes("--is-inside-work-tree") ? "true\n" : "", ""); };
  await handlers(run).fileStatus({ workspace: "/authorized", body: { params: { root: "/elsewhere", ignored: false } } });
  assert.ok(seen.length > 0 && seen.every((cwd) => cwd === "/authorized"), JSON.stringify(seen));
});

// The daemon cancels a call it gave up on: the handler hands `serve`'s signal to git, and the call
// throws rather than answering, so `serve` replies CANCELLED instead of a git error or "not mine".
test("the fileStatus handler passes the cancel signal to git and throws once it is aborted", async () => {
  const controller = new AbortController();
  const seen = [];
  const run = (_cmd, _args, options, done) => {
    seen.push(options.signal);
    controller.abort();
    done(Object.assign(new Error("aborted"), { code: "ABORT_ERR" }), "", "");
  };
  const request = { workspace: "/repo", body: { params: {} } };
  await assert.rejects(handlers(run).fileStatus(request, Buffer.alloc(0), { signal: controller.signal }));
  assert.equal(seen[0], controller.signal);
});

// Codex review (second round), P1: `execFile` calls back on the abort before git has exited. The
// call answers only once it has, and a git that ignores SIGTERM is sent SIGKILL.
test("a cancelled git call waits for git to exit, and SIGKILLs one that will not", { timeout: 5_000 }, async () => {
  const controller = new AbortController();
  const child = Object.assign(new EventEmitter(), { exitCode: null, signalCode: null, signals: [] });
  child.kill = (signal) => {
    child.signals.push(signal);
    if (signal === "SIGKILL") setImmediate(() => { child.signalCode = signal; child.emit("exit", null, signal); });
  };
  const run = (_cmd, _args, _options, done) => {
    // As `execFile` does: SIGTERM is sent and the callback runs, the child still alive.
    setImmediate(() => { controller.abort(); child.signals.push("SIGTERM"); done(Object.assign(new Error("aborted"), { code: "ABORT_ERR" }), "", ""); });
    return child;
  };
  let settled = false;
  const running = runGit("/repo", ["status"], run, controller.signal, 50).catch((error) => { settled = true; throw error; });
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(settled, false, "no answer while git is still running");
  await assert.rejects(running);
  assert.deepEqual(child.signals, ["SIGTERM", "SIGKILL"]);
});
