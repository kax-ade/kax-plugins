/**
 * The service as the daemon drives it: a child on the `cadre-plugin-ipc` stdio frame, with a
 * scripted `p4` (`test-fixtures/fake-p4.mjs`) standing in for a depot.
 *
 * What only this level can catch: the request shape (`workspace`, `can_write` and `secret` on the
 * request, `sessionId` in the body), the envelope the frame reads, the arguments and environment
 * `p4` is actually given, and the guards that keep one chat out of another's work. Several cases
 * below exist because an independent review found the defect they pin; each says which.
 */

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { chmod, mkdir, mkdtemp, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { after, before, beforeEach, test } from "node:test";
import { fileURLToPath } from "node:url";
import { isExclusive } from "./service.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const FAKE_P4 = join(here, "test-fixtures", "fake-p4.mjs");
const windows = process.platform === "win32";

function startService() {
  const child = spawn(process.execPath, [join(here, "service.mjs")], {
    stdio: ["pipe", "pipe", "inherit"],
    // As the daemon spawns it: nothing but an OS minimum, so a test that passes cannot be leaning
    // on a P4PORT in the developer's own shell.
    env: { PATH: process.env.PATH, HOME: process.env.HOME, ANTHROPIC_API_KEY: "sk-must-not-leak" },
  });
  const waiting = new Map();
  let buffer = Buffer.alloc(0);
  child.stdout.on("data", (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    while (buffer.length >= 8) {
      const jsonLength = buffer.readUInt32BE(0);
      const blobLength = buffer.readUInt32BE(4);
      if (buffer.length < 8 + jsonLength + blobLength) return;
      const head = JSON.parse(buffer.subarray(8, 8 + jsonLength).toString("utf8"));
      buffer = buffer.subarray(8 + jsonLength + blobLength);
      waiting.get(head.id)?.(head);
      waiting.delete(head.id);
    }
  });
  let nextId = 1;
  return {
    /** One call left running: its `id`, to cancel it by, and its raw answer frame. */
    begin(op, { workspace: dir = workspace, canWrite = true, params = {}, config = {}, sessionId, secret } = {}) {
      const id = nextId++;
      const body = { config, params, canCapture: false, ...(sessionId === undefined ? {} : { sessionId }) };
      const json = Buffer.from(JSON.stringify({ id, op, workspace: dir, can_write: canWrite, body, ...(secret === undefined ? {} : { secret }) }));
      const header = Buffer.alloc(8);
      header.writeUInt32BE(json.length, 0);
      const reply = new Promise((resolve) => {
        waiting.set(id, resolve);
        child.stdin.write(Buffer.concat([header, json]));
      });
      return { id, reply };
    },
    /** The daemon's cancel frame for `id`. It gets no answer of its own. */
    cancel(id) {
      const json = Buffer.from(JSON.stringify({ cancel: id }));
      const header = Buffer.alloc(8);
      header.writeUInt32BE(json.length, 0);
      child.stdin.write(Buffer.concat([header, json]));
    },
    /** One call as the daemon frames it; resolves with the service's own value, or `{ ok: false }`. */
    async call(op, options = {}) {
      const reply = await this.begin(op, options).reply;
      // A refusal must be an `err` frame -- the daemon turns that into `{ ok: false, error }`, which
      // is what the frame rejects on and the agent sees as `isError`. A refusal smuggled out as an
      // ordinary value would look like success to both, so a value is never allowed to carry `ok`.
      if (reply.err !== undefined) return { ok: false, error: reply.err };
      assert.ok(reply.ok !== undefined, `${op} answered at the transport level: ${JSON.stringify(reply)}`);
      assert.equal(reply.ok.value?.ok, undefined, `${op} returned an envelope as a value: ${JSON.stringify(reply.ok.value)}`);
      return reply.ok.value;
    },
    stop() {
      child.stdin.end();
      return new Promise((resolve) => child.once("exit", resolve));
    },
  };
}

const WALK = "//game/main/Content/AS_Walk.uasset";
const INFO = [{ clientName: "dev_client", serverAddress: "p4.test:1666", userName: "alice", clientHost: "box", serverVersion: "P4D/TEST/2024.2", unicode: "enabled" }];
const pending = (change, extra = {}) => [{ change, user: "alice", client: "dev_client", status: "pending", desc: "work\n", ...extra }];
const SCRIPT = {
  info: INFO,
  "client -o dev_client": [{ Client: "dev_client", Root: "$CWD", Stream: "//game/main", View0: "//game/main/... //dev_client/..." }],
  "login -s": [{ User: "alice", AuthedBy: "UnlockedTicket" }],
  "describe -s 4792": pending("4792", { desc: "fix the walk loop\nsecond line\n", depotFile0: WALK, action0: "edit", type0: "binary+l", rev0: "3" }),
  "describe -s 4793": pending("4793"),
  "describe -s 4700": [{ change: "4700", user: "alice", client: "dev_client", status: "submitted", desc: "old work\n" }],
  "describe -s 4800": pending("4800", { client: "someone_else" }),
  "describe -s 9999": '{"code0":1,"data":"9999 - no such changelist.\\n","generic":17,"severity":2}\n',
  "opened -c 4792": [{ depotFile: WALK, clientFile: "//dev_client/Content/AS_Walk.uasset", action: "edit", change: "4792", type: "binary+l", user: "alice", rev: "3" }],
  "opened -c 4793": [],
  [`opened -c 4792 ${WALK}`]: [{ depotFile: WALK, clientFile: "//dev_client/Content/AS_Walk.uasset", action: "edit", change: "4792", type: "binary+l", user: "alice", rev: "3" }],
  "where Content/AS_Walk.uasset": [{ depotFile: WALK, clientFile: "//dev_client/Content/AS_Walk.uasset", path: "$CWD/Content/AS_Walk.uasset" }],
  // A file the client maps, but outside this chat's folder: one directory up.
  "where ../Other/Elsewhere.uasset": [{ depotFile: "//game/main/Other/Elsewhere.uasset", clientFile: "//dev_client/../Other/Elsewhere.uasset", path: "$CWD/../Other/Elsewhere.uasset" }],
  [`edit -c 4792 ${WALK}`]: [{ depotFile: WALK, clientFile: "//dev_client/Content/AS_Walk.uasset", action: "edit", change: "4792", type: "binary+l" }],
  // A refusal p4 states as a warning with no record: the file did not open.
  [`edit -c 4793 ${WALK}`]: '{"data":"//game/main/Content/AS_Walk.uasset - can\'t edit exclusive file already opened\\n","generic":0,"severity":2}\n',
  [`revert -c 4792 ${WALK}`]: [{ depotFile: WALK, action: "reverted" }],
  "changes -c dev_client -s pending -m 20": [
    { change: "4793", user: "bob", client: "dev_client", status: "pending", desc: "other chat" },
    { change: "4792", user: "bob", client: "dev_client", status: "pending", desc: "fix the walk loop", shelved: "" },
  ],
  "changes -s shelved -c dev_client -m 20": [{ change: "4792", user: "alice", client: "dev_client", status: "pending", desc: "fix the walk loop", shelved: "" }],
  "describe -s -S 4792": pending("4792", { depotFile0: WALK, action0: "edit", type0: "binary+l", rev0: "3" }),
  "change -i": [{ data: "Change 4801 created." }],
};

let workspace;
let service;
const config = () => ({ p4Path: FAKE_P4, p4Port: "p4.test:1666", p4User: "alice", p4Client: "dev_client" });
const log = async (dir = workspace) => (await readFile(join(dir, ".fake-p4.log"), "utf8").catch(() => "")).trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
const call = (op, options = {}) => service.call(op, { config: config(), sessionId: "chat-a", ...options });

before(async () => {
  if (windows) return;
  await chmod(FAKE_P4, 0o755);
  workspace = await mkdtemp(join(tmpdir(), "cadre-perforce-service-"));
  await mkdir(join(workspace, "Content"));
  await writeFile(join(workspace, ".fake-p4.json"), JSON.stringify(SCRIPT));
  service = startService();
});

/** This test's depot: the shared script with some answers replaced. Reset before every test. */
const script = (overrides) => writeFile(join(workspace, ".fake-p4.json"), JSON.stringify({ ...SCRIPT, ...overrides }));

beforeEach(async () => {
  if (windows) return;
  await rm(join(workspace, ".fake-p4.log"), { force: true });
  await rm(join(workspace, ".cadre"), { recursive: true, force: true });
  await script({});
});

after(async () => {
  if (windows) return;
  await service.stop();
  await rm(workspace, { recursive: true, force: true });
});

// The fake is a `#!/usr/bin/env node` script, which Windows will not execute by path.
const live = windows ? test.skip : test;

live("status reports the client, and p4 runs with this plugin's connection and nothing else", async () => {
  const status = await call("status");
  assert.equal(status.connected, true);
  assert.equal(status.client, "dev_client");
  assert.equal(status.stream, "//game/main");
  assert.equal(status.loggedIn, true);
  assert.equal(status.boundChange, undefined, "a fresh chat is bound to nothing");
  const [first] = await log();
  assert.equal(first.env.P4CHARSET, "utf8");
  assert.equal(first.env.ANTHROPIC_API_KEY, undefined, "the service passes no provider key to p4");
});

live("the connection is passed as -p/-u/-c, which outrank a .p4config", async () => {
  // Review finding 8: p4 ranks P4CONFIG above its environment, so a setting passed only as P4PORT
  // lost to a `.p4config` naming another server. Flags win over both. (`changelists`, because a
  // `status` within the discovery cache's window runs no `p4` at all.)
  await call("changelists");
  const ran = await log();
  assert.ok(ran.length > 0);
  for (const entry of ran) assert.deepEqual(entry.flags, { "-p": "p4.test:1666", "-u": "alice", "-c": "dev_client" }, entry.key);
});

live("the stored password reaches p4, and only as P4PASSWD", async () => {
  // Review finding 7: the secret was declared but never delivered.
  await call("status", { secret: JSON.stringify({ p4Passwd: "t1cket" }) });
  const [first] = await log();
  assert.equal(first.env.P4PASSWD, "t1cket");
  assert.equal(first.flags["-P"], undefined, "never on the command line, where `ps` shows it");
});

live("two chats in one checkout keep two bindings", async () => {
  await call("bind", { params: { change: "4792" } });
  await call("bind", { sessionId: "chat-b", params: { change: "4793" } });
  const a = await call("status");
  const b = await call("status", { sessionId: "chat-b" });
  assert.equal(a.boundChange.change, "4792");
  assert.equal(a.boundChange.files, 1);
  assert.equal(b.boundChange.change, "4793");
  assert.equal(b.boundChange.files, 0);
  const stored = JSON.parse(await readFile(join(workspace, ".cadre", "perforce", "bindings.json"), "utf8"));
  assert.deepEqual(Object.keys(stored.bindings).sort(), ["chat-a", "chat-b"]);
  assert.equal(stored.bindings["chat-a"].client, "dev_client", "a binding records the client it was made against");
  assert.equal(stored.bindings["chat-a"].server, "p4.test:1666");
});

live("a call with no session binds nothing and reads no one's binding", async () => {
  await call("bind", { params: { change: "4792" } });
  const refused = await call("bind", { sessionId: undefined, params: { change: "4793" } });
  assert.equal(refused.ok, false);
  assert.equal(refused.error.code, "NO_SESSION");
  const status = await call("status", { sessionId: undefined });
  assert.equal(status.boundChange, undefined, "a project-level call does not borrow chat-a's changelist");
});

live("only a pending changelist of this client can be bound", async () => {
  for (const [change, why] of [["9999", "does not exist"], ["4700", "is submitted"], ["4800", "belongs to another client"]]) {
    const refused = await call("bind", { params: { change } });
    assert.equal(refused.ok, false, `${change} ${why}`);
    assert.equal(refused.error.code, "P4_NOT_PENDING", `${change} ${why}`);
  }
  assert.equal((await call("status")).boundChange, undefined, "nothing was stored");
});

live("a changelist or path that would read as a flag never reaches p4", async () => {
  // Review finding 3 (arguments): `-m1` is an option to `describe`, not a changelist.
  const before = (await log()).length;
  assert.equal((await call("bind", { params: { change: "-m1" } })).error.code, "INVALID_CHANGE");
  assert.equal((await call("changelist", { params: { change: "4792 -a" } })).error.code, "INVALID_CHANGE");
  assert.equal((await call("open", { params: { path: "-a" } })).error.code, "INVALID_PATH");
  assert.equal((await call("locks", { params: { path: "-a" } })).error.code, "INVALID_PATH");
  const ran = (await log()).slice(before).map((entry) => entry.key);
  assert.ok(ran.every((key) => !/(^| )-[am]/.test(key.replace(/^(opened|changes|describe) -[a-zA-Z]+/, ""))), `nothing ran with a smuggled flag: ${ran.join(" | ")}`);
});

live("open refuses a wildcard or a revision instead of opening a whole tree", async () => {
  // Review finding 4: `p4 where ...` maps a wildcard like a file, so `open` of `...` was `p4 edit`
  // of every file beneath it.
  for (const path of ["...", "Content/...", "Content/*.uasset", "Content/AS_Walk.uasset#3", "Content/AS_Walk.uasset@4700"]) {
    const refused = await call("open", { params: { path } });
    assert.equal(refused.error?.code, "INVALID_PATH", path);
  }
  assert.ok(!(await log()).some((entry) => entry.key.startsWith("edit")), "no p4 edit ran");
});

live("open and revert refuse a file the client maps outside this chat's folder", async () => {
  // Review finding 3: `p4 where` proves the client maps a path, not that it is inside the folder
  // the daemon authorised for this chat.
  await call("bind", { params: { change: "4792" } });
  for (const op of ["open", "revert"]) {
    const refused = await call(op, { params: { path: "../Other/Elsewhere.uasset" } });
    assert.equal(refused.error?.code, "OUTSIDE_WORKSPACE", op);
  }
  assert.ok(!(await log()).some((entry) => /^(edit|revert)/.test(entry.key)), "neither edit nor revert ran");
});

live("open records the file as this chat's, and the panel's files show it locked", async () => {
  await call("bind", { params: { change: "4792" } });
  const opened = await call("open", { params: { path: "Content/AS_Walk.uasset" } });
  assert.equal(opened.change, "4792");
  assert.equal(opened.exclusive, true);
  const stored = JSON.parse(await readFile(join(workspace, ".cadre", "perforce", "bindings.json"), "utf8"));
  assert.deepEqual(stored.bindings["chat-a"].opened, [WALK]);
  // Review finding 15: rows read through `describe` lost the lock mark.
  const change = await call("changelist", { params: { change: "4792" } });
  assert.equal(change.files[0].exclusive, true);
});

live("an open p4 refused only with a warning is reported as a failure", async () => {
  // Review finding 11: a severity-2 refusal with no record was returned as a successful open.
  await call("bind", { params: { change: "4793" } });
  const refused = await call("open", { params: { path: "Content/AS_Walk.uasset" } });
  assert.equal(refused.ok, false);
  assert.match(refused.error.message, /exclusive file already opened/);
});

live("revert refuses a file this chat did not open, even in the chat's own changelist", async () => {
  // Review finding 1: chat-b binds the changelist chat-a's file is open in; "open in my changelist"
  // was the whole check, so chat-b could discard chat-a's edits.
  await call("bind", { params: { change: "4792" } });
  await call("open", { params: { path: "Content/AS_Walk.uasset" } });
  await call("bind", { sessionId: "chat-b", params: { change: "4792" } });
  const refused = await call("revert", { sessionId: "chat-b", params: { path: "Content/AS_Walk.uasset" } });
  assert.equal(refused.error?.code, "NOT_OPENED_HERE");
  assert.ok(!(await log()).some((entry) => entry.key.startsWith("revert")), "p4 revert never ran");
});

live("open does not claim a file another chat in this workspace already has open", async () => {
  // Second review, finding 1: `p4 edit` of an already-open file leaves it open, so the post-check
  // found it and recorded it as this chat's -- a licence to revert another chat's edits.
  await script({ [`opened ${WALK}`]: [{ depotFile: WALK, clientFile: "//dev_client/Content/AS_Walk.uasset", action: "edit", change: "4792", type: "binary+l", user: "alice" }] });
  await call("bind", { sessionId: "chat-b", params: { change: "4792" } });
  const refused = await call("open", { sessionId: "chat-b", params: { path: "Content/AS_Walk.uasset" } });
  assert.equal(refused.error?.code, "OPENED_ELSEWHERE");
  assert.ok(!(await log()).some((entry) => entry.key.startsWith("edit")), "no p4 edit ran");
  const stored = JSON.parse(await readFile(join(workspace, ".cadre", "perforce", "bindings.json"), "utf8"));
  assert.equal(stored.bindings["chat-b"].opened, undefined, "nothing was claimed");
});

live("opening a file this chat already opened answers as it stands", async () => {
  await call("bind", { params: { change: "4792" } });
  await call("open", { params: { path: "Content/AS_Walk.uasset" } });
  await script({ [`opened ${WALK}`]: [{ depotFile: WALK, clientFile: "//dev_client/Content/AS_Walk.uasset", action: "edit", change: "4792", type: "binary+l", user: "alice" }] });
  const again = await call("open", { params: { path: "Content/AS_Walk.uasset" } });
  assert.equal(again.alreadyOpen, true);
  assert.equal(again.change, "4792");
});

live("files recorded on another connection are no licence to revert", async () => {
  // Second review, finding 2: revert read the raw entry, so a list recorded against another client
  // (or an expired one) still authorised a revert here.
  await mkdir(join(workspace, ".cadre", "perforce"), { recursive: true });
  await writeFile(join(workspace, ".cadre", "perforce", "bindings.json"), JSON.stringify({ version: 1, bindings: { "chat-a": { change: "4792", client: "old_client", server: "p4.test:1666", boundAt: Date.now(), opened: [WALK] } } }));
  const refused = await call("revert", { params: { path: "Content/AS_Walk.uasset", change: "4792" } });
  assert.equal(refused.error?.code, "NOT_OPENED_HERE");
  // And rebinding here does not carry that list over.
  await call("bind", { params: { change: "4792" } });
  const stored = JSON.parse(await readFile(join(workspace, ".cadre", "perforce", "bindings.json"), "utf8"));
  assert.equal(stored.bindings["chat-a"].opened, undefined);
  assert.ok(!(await log()).some((entry) => entry.key.startsWith("revert")), "p4 revert never ran");
});

live("revert of the chat's own file is confined to its changelist with -c", async () => {
  // Review finding 2: a bare `revert <file>` discards the file wherever it is open now.
  await call("bind", { params: { change: "4792" } });
  await call("open", { params: { path: "Content/AS_Walk.uasset" } });
  const done = await call("revert", { params: { path: "Content/AS_Walk.uasset" } });
  assert.equal(done.reverted, true);
  assert.ok((await log()).some((entry) => entry.key === `revert -c 4792 ${WALK}`));
  const stored = JSON.parse(await readFile(join(workspace, ".cadre", "perforce", "bindings.json"), "utf8"));
  assert.equal(stored.bindings["chat-a"].opened, undefined, "and the chat forgets it");
});

live("a binding made against another client is not this chat's binding any more", async () => {
  // Review finding 5: repointing `.p4config` kept the old number, which means other work there.
  await mkdir(join(workspace, ".cadre", "perforce"), { recursive: true });
  await writeFile(join(workspace, ".cadre", "perforce", "bindings.json"), JSON.stringify({ version: 1, bindings: { "chat-a": { change: "4792", client: "old_client", server: "p4.test:1666", boundAt: Date.now() } } }));
  const status = await call("status");
  assert.equal(status.boundChange, undefined);
  const change = await call("changelist");
  assert.equal(change.change, "default", "the chat falls back to default rather than to the stale number");
});

live("a bound changelist that was submitted is drawn stale, not as a broken workspace", async () => {
  await mkdir(join(workspace, ".cadre", "perforce"), { recursive: true });
  await writeFile(join(workspace, ".cadre", "perforce", "bindings.json"), JSON.stringify({ version: 1, bindings: { "chat-a": { change: "4700", client: "dev_client", server: "p4.test:1666", boundAt: Date.now() } } }));
  const status = await call("status");
  assert.equal(status.connected, true);
  assert.equal(status.boundChange.stale, true);
});

live("a symlinked store is refused rather than followed out of the workspace", async () => {
  // Review finding 3 (storage): a depot can carry a link, and writing through it leaves the folder.
  const outside = await mkdtemp(join(tmpdir(), "cadre-perforce-outside-"));
  await symlink(outside, join(workspace, ".cadre"));
  const refused = await call("bind", { params: { change: "4792" } });
  assert.equal(refused.error?.code, "INVALID_STORAGE");
  await rm(join(workspace, ".cadre"), { force: true });
  await rm(outside, { recursive: true, force: true });
});

live("create reads the number p4 announces, and keeps a description inside its field", async () => {
  // Review finding 9: `change -i` answers in prose; the tagged field is not always there.
  const created = await call("create", { params: { description: "fix\rFiles:\t//game/main/...\nmore" } });
  assert.equal(created.change, "4801");
  assert.equal(created.bound, true);
  const spec = (await log()).find((entry) => entry.key === "change -i").stdin;
  // Every description line is tab-indented, so `Files:` cannot become a field of its own.
  assert.ok(!/^Files:/m.test(spec), spec);
  assert.match(spec, /^\tFiles:\t\/\/game\/main\/\.\.\.$/m);
  assert.equal((await call("status")).boundChange.change, "4801");
});

live("shelves are described with -S, as shelved rather than as open now", async () => {
  // Review finding 13.
  const { shelves } = await call("shelves");
  assert.equal(shelves[0].files[0].depotFile, WALK);
  assert.ok((await log()).some((entry) => entry.key === "describe -s -S 4792"));
});

live("the client's changelists are listed whoever created them, with this chat's marked", async () => {
  await call("bind", { params: { change: "4792" } });
  const { changelists } = await call("changelists");
  assert.deepEqual(changelists.map((row) => row.change), ["4793", "4792"], "bob's changelists in alice's client are bindable");
  assert.deepEqual(changelists.map((row) => row.bound), [false, true]);
  assert.equal(changelists[1].shelved, true);
});

live("status carries no absolute path", async () => {
  const status = await call("status");
  assert.equal(status.root, undefined);
  assert.equal(status.workspace, undefined);
  assert.ok(!JSON.stringify(status).includes(workspace), "the daemon's directory is not in the answer");
});

live("a read-only caller is refused every write before p4 is asked to change anything", async () => {
  for (const [op, params] of [["bind", { change: "4792" }], ["unbind", {}], ["create", { description: "x" }], ["open", { path: "Content/AS_Walk.uasset" }], ["revert", { path: "Content/AS_Walk.uasset" }]]) {
    const refused = await call(op, { canWrite: false, params });
    assert.equal(refused.ok, false, `${op} for an observer`);
    assert.equal(refused.error.code, "READ_ONLY", op);
  }
  assert.ok((await log()).every((entry) => !/^(edit|revert|change|describe)/.test(entry.key)), "no mutating or binding command ran");
});

live("a directory with no client is an answer, not an error", async () => {
  const unknown = await mkdtemp(join(tmpdir(), "cadre-perforce-noclient-"));
  await writeFile(join(unknown, ".fake-p4.json"), JSON.stringify({ info: [{ ...INFO[0], clientName: "*unknown*" }] }));
  const status = await call("status", { workspace: unknown, config: { p4Path: FAKE_P4 } });
  assert.equal(status.connected, false);
  assert.equal(status.code, "P4_NO_CLIENT");
  await rm(unknown, { recursive: true, force: true });
});

live("a client spec the server refuses is a failure, not a connected workspace", async () => {
  // Review finding 12.
  const refused = await mkdtemp(join(tmpdir(), "cadre-perforce-nospec-"));
  await writeFile(join(refused, ".fake-p4.json"), JSON.stringify({ info: INFO, "client -o dev_client": '{"data":"You don\'t have permission for this operation.\\n","generic":5,"severity":3}\n' }));
  const status = await call("status", { workspace: refused });
  assert.equal(status.connected, false);
  assert.equal(status.code, "P4_PROTECTION");
  await rm(refused, { recursive: true, force: true });
});

test("an exclusive type is found among combined modifiers", () => {
  // Second review, finding 6: only a trailing `+l` was recognised.
  for (const type of ["binary+l", "binary+Fl", "text+lx", "binary+S2l", "ubinary+lS10"]) assert.equal(isExclusive(type), true, type);
  for (const type of ["binary", "text+x", "binary+S10", "binary+F", undefined]) assert.equal(isExclusive(type), false, String(type));
});

live("a missing p4 executable is reported as such", async () => {
  const status = await call("status", { config: { ...config(), p4Path: join(workspace, "no-such-p4") } });
  assert.equal(status.connected, false);
  assert.equal(status.code, "P4_NOT_FOUND");
});

/*
 * `cadre.vcsStatusProvider@1` (owner, 2026-10-21): the daemon's file badges come from this plugin.
 * Opened files (any changelist), files changed on disk without `p4 edit` (`p4 status`), and files
 * waiting on a resolve -- which win over both.
 */
live("fileStatus reports opened, reconcile and resolve files relative to the workspace", async () => {
  const at = (path) => `${workspace.replace(/\\/g, "/")}/${path}`;
  await script({
    opened: [
      { depotFile: WALK, clientFile: "//dev_client/Content/AS_Walk.uasset", action: "edit", change: "4792" },
      { depotFile: "//game/main/Content/New.uasset", clientFile: "//dev_client/Content/New.uasset", action: "add", change: "default" },
      { depotFile: "//game/main/Content/Gone.uasset", clientFile: "//dev_client/Content/Gone.uasset", action: "delete", change: "default" },
      { depotFile: "//game/main/Content/Moved.uasset", clientFile: "//dev_client/Content/Moved.uasset", action: "move/add", change: "default" },
    ],
    [`status ${workspace.replace(/\\/g, "/")}/...`]: [
      { depotFile: "//game/main/Content/Stray.txt", clientFile: at("Content/Stray.txt"), action: "add" },
      { depotFile: "//game/main/Content/Touched.ini", clientFile: at("Content/Touched.ini"), action: "edit" },
    ],
    "resolve -n": [{ clientFile: at("Content/AS_Walk.uasset"), fromFile: WALK }],
    // With the ignore rules off, a reconcile would also add the build output: that is what is ignored.
    [`status -I ${workspace.replace(/\\/g, "/")}/...`]: [
      { depotFile: "//game/main/Content/Stray.txt", clientFile: at("Content/Stray.txt"), action: "add" },
      { depotFile: "//game/main/Binaries/Game.exe", clientFile: at("Binaries/Game.exe"), action: "add" },
    ],
  });
  // Codex review, P2: asked for ignored files, Perforce reports them too.
  const withIgnored = await call("fileStatus", { params: { ignored: true } });
  assert.equal(Object.fromEntries(withIgnored.files.map((file) => [file.path, file.status]))["Binaries/Game.exe"], "ignored");
  const answer = await call("fileStatus", { params: { ignored: false } });
  assert.equal(answer.applies, true);
  const byPath = Object.fromEntries(answer.files.map((file) => [file.path, file.status]));
  assert.deepEqual(byPath, {
    "Content/AS_Walk.uasset": "conflicted",
    "Content/New.uasset": "added",
    "Content/Gone.uasset": "deleted",
    "Content/Moved.uasset": "renamed",
    "Content/Stray.txt": "untracked",
    "Content/Touched.ini": "modified",
  });
});

live("fileStatus says a folder that is not a Perforce client is not its to answer", async () => {
  const unknown = await mkdtemp(join(tmpdir(), "cadre-perforce-nostatus-"));
  await writeFile(join(unknown, ".fake-p4.json"), JSON.stringify({ info: [{ ...INFO[0], clientName: "*unknown*" }] }));
  const answer = await call("fileStatus", { workspace: unknown, config: { p4Path: FAKE_P4 } });
  assert.deepEqual(answer, { applies: false });
  await rm(unknown, { recursive: true, force: true });
});

const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};
async function until(check, what) {
  for (let i = 0; i < 400; i += 1) {
    if (await check()) return;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  throw new Error(`timed out waiting for ${what}`);
}

// The daemon cancels a status call it gave up on (20 s). The running `p4` is killed before the
// call answers, and the signal does not stick to the discovery cache: the next call still runs.
live("a cancelled fileStatus kills its running p4, answers CANCELLED, and leaves the next call alone", { timeout: 15_000 }, async () => {
  await script({ opened: { $hang: true } });
  const { id, reply } = service.begin("fileStatus", { config: config(), sessionId: "chat-a" });
  await until(async () => (await log()).some((row) => row.key === "opened"), "p4 opened");
  service.cancel(id);
  assert.equal((await reply).err?.code, "CANCELLED");
  const { pid } = (await log()).find((row) => row.key === "opened");
  assert.equal(alive(pid), false, "the hung p4 was killed");
  await script({});
  // `changelists` runs `p4` on the cached discovery state; a signal left in it would cancel this.
  const listed = await call("changelists");
  assert.equal(listed.ok, undefined, `the next call did not inherit the cancel: ${JSON.stringify(listed)}`);
  assert.equal(listed.changelists.length, 2);
});

// Codex review, P2: discovery runs `p4` too. Cancelled there, it stops, and a `login -s` that was
// killed is not cached for 15 s as "not logged in".
for (const [step, port] of [["info", "p4.cancel-info:1666"], ["login -s", "p4.cancel-login:1666"]]) {
  live(`a fileStatus cancelled during discovery's \`${step}\` answers CANCELLED and caches nothing`, { timeout: 15_000 }, async () => {
    // A port discovery has not cached yet, so this call runs `info`, `client -o` and `login -s`.
    const fresh = { ...config(), p4Port: port };
    await script({ [step]: { $hang: true } });
    const { id, reply } = service.begin("fileStatus", { config: fresh, sessionId: "chat-a" });
    await until(async () => (await log()).some((row) => row.key === step), `p4 ${step}`);
    service.cancel(id);
    assert.equal((await reply).err?.code, "CANCELLED");
    await script({});
    const status = await service.call("status", { config: fresh, sessionId: "chat-a" });
    assert.equal(status.loggedIn, true, "the cancelled discovery was not cached");
  });
}
