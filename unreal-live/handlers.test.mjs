import assert from "node:assert/strict";
import { EventEmitter } from "node:events";
import { existsSync } from "node:fs";
import { appendFile, mkdir, readdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, beforeEach, test } from "node:test";
import { makeFixture, request } from "../unreal-shared/test-support.mjs";
import { handlers, transport } from "./handlers.mjs";

// The editor is faked at the transport: discovery answers with the nodes a test sets, and a
// command is answered the way editor/cadre_live.py answers -- by reading the request file the
// command names and writing the response file. What the handlers send and how they read the answer
// is real; the protocol itself is remote.test.mjs's, and the Python was run against UE 5.7.4.
let fx;
let nodes;
let commands;
let respond;
before(async () => {
  fx = await makeFixture();
  await mkdir(join(fx.workspace, "Game", "Saved", "Logs"), { recursive: true });
});
after(async () => { await fx.cleanup(); });
beforeEach(() => {
  nodes = [{ nodeId: "N1", projectRoot: join(fx.workspace, "Game").replaceAll("\\", "/") + "/", projectName: "Game", engineVersion: "5.7.4" }];
  commands = [];
  respond = () => ({ ok: true, result: {} });
});
transport.discover = async ({ until } = {}) => {
  if (until) nodes.forEach((n) => until(n));
  return nodes;
};
transport.runCommand = async (nodeId, command) => {
  // sys.argv = [helper, request, response]: JSON string literals, as Python reads them.
  const argv = JSON.parse(/sys\.argv = (\[.*\])/.exec(command)[1]);
  const req = JSON.parse(await readFile(argv[1], "utf8"));
  commands.push({ nodeId, command, argv, req });
  const answer = await respond(req);
  if (answer === "crash") return { success: false, result: "Traceback (most recent call last):\n  ImportError: no module named unreal\n", output: [] };
  await writeFile(argv[2], JSON.stringify(answer));
  return { success: true, result: "None", output: [] };
};
const call = (op, params, options) => handlers[op](request(fx, op, params, options));

test("list_editors: this workspace's editors carry their projectId; another project's are only counted", async () => {
  nodes.push({ nodeId: "N2", projectRoot: "C:/Users/someone/Secret/", projectName: "Secret", user: "someone", machine: "THEIRS" });
  const listed = await call("editors.list", {});
  assert.equal(listed.editors.find((e) => e.nodeId === "N1").projectId, "Game/Game.uproject");
  assert.equal(listed.otherEditors, 1);
  assert.doesNotMatch(JSON.stringify(listed), /Secret|someone|THEIRS/);
});

test("an editor that opened its project through a symlink is still this workspace's", async () => {
  // The workspace root is resolved; the editor reports the path it was given. macOS's `/var` is such a
  // link for every temp directory, so on a Mac this held for every test above -- this case makes it
  // explicit on every platform.
  const link = join(tmpdir(), `cadre-unreal-link-${process.pid}`);
  await symlink(join(fx.workspace, "Game"), link, "junction");
  try {
    nodes = [{ nodeId: "N1", projectRoot: link.replaceAll("\\", "/") + "/", projectName: "Game", engineVersion: "5.7.4" }];
    const listed = await call("editors.list", {});
    assert.equal(listed.editors.find((e) => e.nodeId === "N1")?.projectId, "Game/Game.uproject");
  } finally {
    await rm(link, { force: true });
  }
});

test("a call goes only to the editor of this workspace's project, and says how to get one", async () => {
  nodes = [{ nodeId: "N2", projectRoot: "C:/Elsewhere/Game/", projectName: "Game" }];
  await assert.rejects(call("editor.info", {}), (e) => e.code === "EDITOR_NOT_FOUND" && /unreal_live__launch_editor/.test(e.message) && /Enable Remote Execution/.test(e.message));
  assert.equal(commands.length, 0, "nothing was sent to the other project's editor");
});

test("a call: a one-line command naming the helper and two files in the workspace; both files cleaned up", async () => {
  respond = (req) => ({ ok: true, result: { echoed: req } });
  const result = await call("actors.list", { query: "Door", limit: 5 });
  assert.deepEqual(result.echoed, { op: "actors", args: { query: "Door", limit: 5 } });
  const [{ command, argv, nodeId }] = commands;
  assert.equal(nodeId, "N1");
  assert.match(command, /runpy\.run_path\(".*cadre_live\.py", run_name="__cadre_live__"\)/);
  assert.match(argv[1].replaceAll("\\", "/"), /\/ws\/\.cadre\/unreal\/live\/req-[0-9a-f]+\.json$/);
  assert.deepEqual(await readdir(join(fx.workspace, ".cadre", "unreal", "live")), []);
});

test("the editor's refusal and its traceback reach the caller; an editor that cannot run the helper is said so", async () => {
  respond = () => ({ ok: false, error: "ZeroDivisionError: division by zero", trace: "Traceback...\n  File \"<unreal_live__run_python>\", line 1\nZeroDivisionError" });
  await assert.rejects(call("python.run", { code: "1/0" }), (e) => e.code === "EDITOR_REFUSED" && /ZeroDivisionError/.test(e.message) && /<unreal_live__run_python>/.test(e.message));
  respond = () => "crash";
  await assert.rejects(call("editor.info", {}), (e) => e.code === "EDITOR_ERROR" && /ImportError/.test(e.message));
});

test("parameters are checked before the editor is asked; writes need write access", async () => {
  for (const [op, params] of [["actor.spawn", { what: "/Script/Engine.PointLight", location: [1, 2] }], ["actor.set", { actor: "A", properties: [1] }],
    ["actors.delete", { actors: [] }], ["console.run", { command: "stat fps\nquit" }], ["python.run", { code: " " }], ["viewport.screenshot", { name: "../x" }],
    ["viewport.screenshot", { width: 10 }], ["actor.get", { actor: "A", properties: "Tags" }]]) {
    await assert.rejects(call(op, params), (e) => e.code === "INVALID_PARAMS", `${op} ${JSON.stringify(params)}`);
  }
  for (const op of ["actor.spawn", "actor.set", "actors.delete", "level.save", "level.open", "viewport.screenshot", "play.start", "play.stop", "console.run", "python.run", "editor.launch"]) {
    await assert.rejects(call(op, {}, { canWrite: false }), (e) => e.code === "FORBIDDEN", op);
  }
  assert.equal(commands.length, 0);
});

test("screenshot: the file goes in Saved/CadreLive, and the call waits for the editor to write it", async () => {
  respond = (req) => {
    // The editor writes the image on a later frame.
    setTimeout(() => writeFile(req.args.file, Buffer.from("PNGDATA")), 600);
    return { ok: true, result: { file: req.args.file, pending: true } };
  };
  const shot = await call("viewport.screenshot", { name: "door", width: 640, height: 360, focus: "Door" });
  assert.deepEqual(shot, { file: "Game/Saved/CadreLive/door.png", width: 640, height: 360, bytes: 7 });
  assert.equal(commands[0].req.args.focus, "Door");
});

test("play: start gives a log cursor at the end; stop reads what was logged since, errors first", async () => {
  const log = join(fx.workspace, "Game", "Saved", "Logs", "Game.log");
  await writeFile(log, "[2026.10.19-23.03.22:295][575]LogInit: before play\n".repeat(50));
  let playing = false;
  respond = (req) => {
    if (req.op === "info") return { ok: true, result: { log, playing } };
    if (req.op === "pie_start") { playing = true; return { ok: true, result: { requested: true } }; }
    if (req.op === "pie_stop") { playing = false; return { ok: true, result: { wasPlaying: true } }; }
    return { ok: false, error: "unexpected" };
  };
  const started = await call("play.start", {});
  assert.equal(started.logCursor, (await readFile(log)).length);
  await appendFile(log, "[2026.10.19-23.03.26:509][ 42]LogBlueprintUserMessages: Error: Door BP failed to open\n[2026.10.19-23.03.26:600][ 50]LogTemp: Warning: slow tick\n");
  const stopped = await call("play.stop", { logCursor: started.logCursor });
  assert.equal(stopped.wasPlaying, true);
  assert.equal(stopped.log.errors, 1);
  assert.equal(stopped.log.warnings, 1);
  assert.ok(stopped.log.tail.every((line) => !line.includes("before play")), "only what play logged");
  // A cursor past the end is a new log after an editor restart: read from its start.
  const fresh = await call("log.read", { cursor: 10 ** 9 });
  assert.match(fresh.lines[0], /before play/);
  // An identifier the editor logged does not come back.
  await appendFile(log, "[2026.10.19-23.03.27:000][ 51]LogInit: Error: LoginId: PII-SECRET-LOGIN\n");
  const tail = await call("log.read", {});
  assert.ok(tail.lines.some((l) => /LoginId: <redacted>/.test(l)) && !JSON.stringify(tail).includes("PII-SECRET"));
});

test("the editor's log is read only inside the workspace", async () => {
  respond = () => ({ ok: true, result: { log: join(fx.root, "outside.log") } });
  await writeFile(join(fx.root, "outside.log"), "secret\n");
  await assert.rejects(call("log.read", {}), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
});

test("launch_editor: an editor already running is reused; otherwise the editor starts with remote execution on", async () => {
  const reused = await call("editor.launch", {});
  assert.equal(reused.alreadyRunning, true);
  nodes = [];
  const ini = join(fx.workspace, "Game", "Config", "DefaultEngine.ini");
  const before = existsSync(ini) ? await readFile(ini, "utf8") : undefined;
  let spawned;
  transport.spawn = (command, args, options) => {
    spawned = { command, args: args.map((a) => a.replace(/="(.*)"$/, "=$1")), options };
    const child = Object.assign(new EventEmitter(), { pid: 4242, unref() {} });
    setImmediate(() => child.emit("spawn"));
    return child;
  };
  const started = await call("editor.launch", { offscreen: true, map: "/Game/Maps/Main" });
  assert.deepEqual({ started: started.started, pid: started.pid }, { started: true, pid: 4242 });
  assert.match(spawned.command, /UnrealEditor(\.exe)?$/);
  assert.ok(spawned.args.includes("-ini:Engine:[/Script/PythonScriptPlugin.PythonScriptPluginSettings]:bRemoteExecution=True"), spawned.args.join(" "));
  for (const a of ["/Game/Maps/Main", "-RenderOffScreen", "-noxgeshadercompile"]) assert.ok(spawned.args.includes(a), a);
  assert.equal(spawned.options.detached, true);
  assert.equal(existsSync(ini) ? await readFile(ini, "utf8") : undefined, before, "the project's config is not edited");
});

test("a log line longer than a page, in multi-byte characters, reads back whole across pages", async () => {
  const log = join(fx.workspace, "Game", "Saved", "Logs", "Long.log");
  const long = `[2026.10.19-23.03.30:000][ 60]LogTemp: ${"日本語のログ".repeat(9000)}\n`;
  await writeFile(log, `first line\n${long}last line\n`);
  respond = () => ({ ok: true, result: { log } });
  let cursor = 0;
  let text = "";
  for (let page = 0; page < 20; page += 1) {
    const read = await call("log.read", { cursor, lines: 1000 });
    text += read.lines.map((l) => `${l}\n`).join("");
    cursor = read.cursor;
    if (!read.more) break;
  }
  // Each character exactly once (a page cut mid-line comes back as a line of its own), none mangled.
  assert.equal([...text].filter((c) => c === "日").length, 9000, "nothing skipped or read twice");
  assert.ok(!text.includes("�"), "no character split across pages");
  assert.match(text, /^first line\n/);
  assert.match(text, /last line\n$/);
  // The last page, inside one line longer than a page: it starts at a whole character.
  await writeFile(log, `x\n${"日".repeat(30000)}`);
  const tail = await call("log.read", {});
  assert.ok(tail.lines.length > 0 && !tail.lines.join("").includes("�"), "the tail starts at a whole character");
});
