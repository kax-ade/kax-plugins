/**
 * The `p4` boundary, tested without a depot.
 *
 * Every fixture below is a transcript this file's author took from a real `p4d 2024.2` (`-Mj -ztag`
 * against a client with three depots mapped), not a shape invented to fit the parser. That is the
 * point of the module: the parse is where a plugin like this goes wrong, and it goes wrong on
 * multi-line descriptions, on numbered file fields, and on the server's habit of reporting an error
 * as a *record on stdout with exit 0*.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { EventEmitter, getEventListeners } from "node:events";
import { classify, configCandidates, connectionFlags, environmentFor, errorMessage, isAbsent, readP4Config, resolveConnection, runP4, ztagArgs } from "./p4.mjs";

test("a record is JSON per line, and a multi-line desc survives it", () => {
  // Taken from `p4 -Mj -ztag describe -s 4791`, shortened.
  const stdout = [
    '{"action0":"add","change":"4791","client":"alice_game","depotFile0":"//game/Tools/a.py","desc":"fix(meta): bound presentation\\n\\nSecond paragraph.\\n","shelved":"","status":"pending","time":"1791628507","user":"alice"}',
    "",
  ].join("\n");
  const { records, messages } = classify(stdout);
  assert.equal(records.length, 1);
  assert.equal(messages.length, 0);
  assert.equal(records[0].desc, "fix(meta): bound presentation\n\nSecond paragraph.\n");
});

test("a server error is a record, not an exit code", () => {
  // `p4 -Mj -ztag opened -c 999999` -- exit status 0, one record, severity 3.
  const stdout = '{"code0":822220826,"data":"Change 999999 unknown.\\n","fmt0":"%change% unknown.","generic":2,"severity":3,"severityformat":"error"}\n';
  const { records, messages } = classify(stdout);
  assert.equal(records.length, 0, "an error is not a row");
  assert.equal(messages.length, 1);
  assert.equal(errorMessage(messages), "Change 999999 unknown.");
});

test("a warning is a message but not a failure", () => {
  // `p4 resolve -n` with nothing to do -- severity 2, and a status poll must not fail on it.
  const stdout = '{"code0":554768771,"data":"No file(s) to resolve.\\n","generic":17,"severity":2,"severityformat":"warning"}\n';
  const { messages } = classify(stdout);
  assert.equal(errorMessage(messages), undefined, "a warning does not fail the call");
  assert.equal(isAbsent(messages), false, "and with no error there is nothing to forgive as an absence");
});

test("an absence is forgiven only when every error is one", () => {
  // Review finding 10: a "no file(s) to" line beside a protection error made the whole reply read
  // as empty, which handed back a partial answer as a complete one.
  const absent = { severity: 3, text: "//depot/x - no such file(s)." };
  const denied = { severity: 3, text: "You don't have permission for this operation." };
  const warning = { severity: 2, text: "No file(s) to resolve." };
  assert.equal(isAbsent([absent]), true);
  assert.equal(isAbsent([absent, warning]), true, "a warning beside it changes nothing");
  assert.equal(isAbsent([absent, denied]), false, "a real error is never forgiven");
  assert.equal(isAbsent([warning, denied]), false);
});

test("non-JSON output is kept as text rather than dropped", () => {
  const { records, messages, text } = classify("Perforce password (P4PASSWD) invalid or unset.\n");
  assert.equal(records.length, 0);
  assert.equal(messages.length, 0);
  assert.deepEqual(text, ["Perforce password (P4PASSWD) invalid or unset."]);
});

test("an empty changelist answers no rows and no messages", () => {
  // `p4 -Mj -ztag opened -c default` in a clean client: an empty string and exit 0.
  assert.deepEqual(classify(""), { records: [], messages: [], text: [] });
  assert.deepEqual(classify("\n\n"), { records: [], messages: [], text: [] });
});

test("the environment is the OS allowlist plus this connection's P4 values, and nothing else", () => {
  const env = environmentFor(
    { port: "p4.example:1666", user: "alice", client: "my_client", passwd: "abc123", charset: "utf8" },
    // A daemon-spawned child would see only these; the test also proves a provider key cannot leak.
    { PATH: "/usr/bin", HOME: "/home/u", ANTHROPIC_API_KEY: "sk-secret", P4PORT: "/something/else" },
  );
  assert.equal(env.P4PORT, "p4.example:1666", "the connection wins over whatever the child inherited");
  assert.equal(env.P4USER, "alice");
  assert.equal(env.P4CLIENT, "my_client");
  assert.equal(env.P4PASSWD, "abc123");
  assert.equal(env.P4CHARSET, "utf8");
  assert.equal(env.P4CONFIG, ".p4config");
  assert.equal(env.PATH, "/usr/bin");
  assert.equal(env.ANTHROPIC_API_KEY, undefined, "no provider key reaches the Perforce child");
});

test("a `.p4config` is read as KEY=value, with comments and blanks ignored", async () => {
  const { mkdtemp, writeFile, mkdir } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const root = await mkdtemp(join(tmpdir(), "perforce-config-"));
  await mkdir(join(root, "nested"));
  await writeFile(join(root, ".p4config"), "# a comment\nP4PORT=192.0.2.10:1666\n\nP4USER = alice\nP4CLIENT=alice_game\n");
  const values = await readP4Config(join(root, "nested"));
  assert.equal(values.P4PORT, "192.0.2.10:1666");
  assert.equal(values.P4USER, "alice", "spaces around `=` are trimmed");
  assert.equal(values.P4CLIENT, "alice_game");
  assert.equal(values.P4PASSWD, undefined);
});

test("a workspace setting wins over the file, and a file fills what the settings leave empty", async () => {
  const { mkdtemp, writeFile } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const root = await mkdtemp(join(tmpdir(), "perforce-resolve-"));
  await writeFile(join(root, ".p4config"), "P4PORT=file:1666\nP4USER=fileuser\nP4CLIENT=fileclient\n");
  const connection = await resolveConnection({ workspace: root, settings: { p4User: "typed.user" } });
  assert.equal(connection.user, "typed.user", "a typed setting wins");
  assert.equal(connection.port, "file:1666", "the file fills the rest");
  assert.equal(connection.client, "fileclient");
  assert.equal(connection.charset, "utf8", "the default charset is utf8, which a unicode server needs");
});

test("a password is never taken from `.p4config`", async () => {
  const { mkdtemp, writeFile } = await import("node:fs/promises");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const root = await mkdtemp(join(tmpdir(), "perforce-secret-"));
  await writeFile(join(root, ".p4config"), "P4PORT=file:1666\nP4PASSWD=hunter2\n");
  const connection = await resolveConnection({ workspace: root });
  assert.equal(connection.passwd, undefined, "a checked-in password is not one this plugin will use");
});

test("`.p4config` candidates walk up the way p4 does, and stop short of the filesystem root", () => {
  // `p4` searches the cwd and every parent for P4CONFIG, so a project inside a larger client root
  // finds the file at the client's top; `/` itself is nobody's project.
  const candidates = configCandidates("/srv/studio/work/project");
  assert.deepEqual(candidates, [
    "/srv/studio/work/project/.p4config",
    "/srv/studio/work/.p4config",
    "/srv/studio/.p4config",
    "/srv/.p4config",
  ]);
  assert.ok(!candidates.includes("/.p4config"), "the filesystem root is not searched");
});

test("a Windows path's candidates keep the drive and stop before the bare root", () => {
  const candidates = configCandidates("D:/work/studio/project");
  assert.equal(candidates.at(-1), "D:/work/.p4config");
  assert.ok(candidates.every((candidate) => candidate.startsWith("D:/")));
});

test("the connection becomes -p/-u/-c flags, and a value that would read as a flag is refused", () => {
  assert.deepEqual(connectionFlags({ port: "p4.example:1666", user: "alice", client: "alice_game" }), ["-p", "p4.example:1666", "-u", "alice", "-c", "alice_game"]);
  assert.deepEqual(connectionFlags({ port: "p4.example:1666" }), ["-p", "p4.example:1666"], "an unset value adds nothing");
  assert.throws(() => connectionFlags({ client: "-a" }), { code: "INVALID_SETTING" });
});

test("`-Mj -ztag` is the flag pair every call uses", () => {
  assert.deepEqual(ztagArgs(["opened", "-c", "4792"]), ["-Mj", "-ztag", "opened", "-c", "4792"]);
});

/** A spawned `p4` stand-in: `kill` records its signal, and the child exits only on one in `exitsOn`. */
function fakeChild({ exitsOn = ["SIGTERM", "SIGKILL"] } = {}) {
  const child = Object.assign(new EventEmitter(), { stdout: new EventEmitter(), stderr: new EventEmitter(), stdin: null, signals: [], pid: 4242 });
  child.kill = (signal = "SIGTERM") => {
    child.signals.push(signal);
    if (exitsOn.includes(signal)) setImmediate(() => child.emit("close", null));
  };
  return child;
}
const p4Call = (child, signal, extra = {}) => runP4({
  connection: { executable: "p4", port: "p:1666", user: "u", client: "c" },
  args: ["opened"], timeoutMs: 60_000, spawnImpl: () => child, signal, ...extra,
});

// The daemon cancels a call it gave up on. The running `p4` is killed, and the call answers only
// once it has exited, so the service never takes the next request with this one still running.
test("a cancelled call kills the running p4 and rejects CANCELLED once it has exited", { timeout: 5_000 }, async () => {
  const child = fakeChild({ exitsOn: [] });
  const controller = new AbortController();
  let settled = false;
  const running = p4Call(child, controller.signal).finally(() => { settled = true; });
  controller.abort();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.deepEqual(child.signals, ["SIGTERM"]);
  assert.equal(settled, false, "no answer while p4 is still running");
  child.emit("close", null);
  await assert.rejects(running, (error) => error.code === "CANCELLED");
});

// Codex review, P1: a `p4` that ignores SIGTERM must not outlive the cancel.
test("a p4 that ignores SIGTERM is sent SIGKILL after the grace", { timeout: 5_000 }, async () => {
  const child = fakeChild({ exitsOn: ["SIGKILL"] });
  const controller = new AbortController();
  const running = p4Call(child, controller.signal, { cancelGraceMs: 20 });
  controller.abort();
  await assert.rejects(running, (error) => error.code === "CANCELLED");
  assert.deepEqual(child.signals, ["SIGTERM", "SIGKILL"]);
});

// Codex review, P2: every `p4` of one call shares its signal, so each must take its listener off.
test("a finished command leaves no listener on the call's signal", async () => {
  const child = fakeChild();
  const controller = new AbortController();
  const running = p4Call(child, controller.signal);
  child.emit("close", 0);
  await running;
  assert.equal(getEventListeners(controller.signal, "abort").length, 0);
  controller.abort();
  assert.deepEqual(child.signals, [], "a later cancel does not touch a finished p4");
});

// Codex review (second round), P2: a SIGTERM that fails is reported as `error`. The child is still
// running, so that must not settle the call; the SIGKILL and its `close` do.
test("a SIGTERM that fails does not settle a cancelled p4 that is still running", { timeout: 5_000 }, async () => {
  const child = fakeChild({ exitsOn: ["SIGKILL"] });
  const kill = child.kill;
  child.kill = (signal = "SIGTERM") => {
    kill(signal);
    if (signal === "SIGTERM") child.emit("error", Object.assign(new Error("kill EPERM"), { code: "EPERM" }));
  };
  const controller = new AbortController();
  let settled = false;
  const running = p4Call(child, controller.signal, { cancelGraceMs: 50 }).finally(() => { settled = true; });
  controller.abort();
  await new Promise((resolve) => setTimeout(resolve, 20));
  assert.equal(settled, false, "the failed SIGTERM did not answer for a live p4");
  await assert.rejects(running, (error) => error.code === "CANCELLED");
  assert.deepEqual(child.signals, ["SIGTERM", "SIGKILL"]);
});
