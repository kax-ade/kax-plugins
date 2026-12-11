// The service as the daemon drives it: a child on a stdio frame, answering the upstream plugin's
// `RpcResult` for each endpoint. Run with `node --test service.test.mjs`.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { cp, mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

/** One service child and a `call` that frames a request and awaits the matching answer. */
function startService() {
  const child = spawn(process.execPath, [join(here, "service.mjs")], { stdio: ["pipe", "pipe", "inherit"] });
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
    call(op, workspace, canWrite, params = {}, config = {}, canCapture = false) {
      const id = nextId++;
      const json = Buffer.from(JSON.stringify({ id, op, workspace, can_write: canWrite, body: { config, params, canCapture } }));
      const header = Buffer.alloc(8);
      header.writeUInt32BE(json.length, 0);
      return new Promise((resolve) => {
        waiting.set(id, resolve);
        child.stdin.write(Buffer.concat([header, json]));
      });
    },
    stop() {
      child.stdin.end();
      return new Promise((resolve) => child.once("exit", resolve));
    },
  };
}

let workspace;
let service;

before(async () => {
  workspace = await mkdtemp(join(tmpdir(), "kax-ui-studio-service-"));
  await cp(join(here, "test-fixtures", "godot-project"), join(workspace, "game"), { recursive: true });
  service = startService();
});

after(async () => {
  await service.stop();
  await rm(workspace, { recursive: true, force: true });
});

test("status answers the plugin version whether or not Godot is installed", async () => {
  const { version: vendoredVersion } = JSON.parse(
    await readFile(join(here, "node_modules", "ui-studio", "package.json"), "utf8"),
  );
  const reply = await service.call("status", workspace, false);
  assert.equal(reply.ok.value.ok, true, JSON.stringify(reply));
  assert.equal(reply.ok.value.value.pluginVersion, vendoredVersion);
  assert.equal(typeof reply.ok.value.value.available, "boolean");
});

test("project.discover finds the fixture project under the daemon's workspace", async () => {
  const reply = await service.call("project.discover", workspace, false);
  assert.equal(reply.ok.value.ok, true, JSON.stringify(reply));
  const names = reply.ok.value.value.projects.map((project) => project.name);
  assert.deepEqual(names, ["UI Studio Fixture"]);
});

test("a browser-supplied workspaceId or sessionId does not choose the directory", async () => {
  const reply = await service.call("project.discover", workspace, false, { workspaceId: "/", sessionId: "someone-else" });
  assert.equal(reply.ok.value.ok, true, JSON.stringify(reply));
  assert.equal(reply.ok.value.value.projects.length, 1);
});

test("a write endpoint is refused without the daemon's write bit, before the plugin sees it", async () => {
  const reply = await service.call("layout.save", workspace, false, { projectId: "x", layoutId: "y" });
  assert.equal(reply.ok.value.ok, false);
  assert.equal(reply.ok.value.error.details.pluginCode, "FORBIDDEN");
});

test("runtime capture requires the daemon write bit before scripts can run", async () => {
  const reply = await service.call("layout.startCapture", workspace, false, { allowScripts: true });
  assert.equal(reply.ok.value.ok, false);
  assert.equal(reply.ok.value.error.details.pluginCode, "FORBIDDEN");
});

test("an endpoint the plugin does not have is refused by name", async () => {
  const reply = await service.call("readDownload", workspace, true);
  assert.equal(reply.ok.value.ok, false);
  assert.equal(reply.ok.value.error.details.pluginCode, "ENDPOINT_NOT_FOUND");
});

test("a read that names a project the workspace does not contain is the plugin's own refusal", async () => {
  const reply = await service.call("scene.list", workspace, false, { projectId: "not-a-project" });
  assert.equal(reply.ok.value.ok, false, JSON.stringify(reply));
  assert.equal(typeof reply.ok.value.error.message, "string");
});

test("a write with the daemon's write bit lands under the project's design directory and touches no source scene", async () => {
  const sources = ["main.tscn", "inherited.tscn", "sentinel.gd", "project.godot", "parts/badge.tscn"];
  const digest = async (file) => createHash("sha256").update(await readFile(join(workspace, "game", file))).digest("hex");
  const before = Object.fromEntries(await Promise.all(sources.map(async (file) => [file, await digest(file)])));
  const discovered = await service.call("project.discover", workspace, false);
  const projectId = discovered.ok.value.value.projects[0].id;

  const reply = await service.call("design.createBlank", workspace, true, { projectId, name: "Pause Menu", viewport: { width: 640, height: 360 } });
  assert.equal(reply.ok.value.ok, true, JSON.stringify(reply));
  assert.equal(reply.ok.value.value.design.name, "Pause Menu");
  const layouts = await readdir(join(workspace, "game", ".ui-studio", "layouts"));
  assert.ok(layouts.length >= 1, "a layout record was written");
  const listed = await service.call("layout.list", workspace, false, { projectId });
  assert.deepEqual(listed.ok.value.value.layouts.map((layout) => layout.name), ["Pause Menu"]);

  const after = Object.fromEntries(await Promise.all(sources.map(async (file) => [file, await digest(file)])));
  assert.deepEqual(after, before, "no source file changed");
});

// The upstream memoises the Godot it discovered for the life of an instance, so honouring a changed
// `godotPath` means a fresh instance. A stand-in "Godot" that only answers `--version` is enough to
// see which binary an instance settled on; a shell script, so not on Windows.
test("a changed config re-applies the upstream plugin with the new Godot path", { skip: process.platform === "win32" }, async () => {
  const fake = join(workspace, "fake-godot");
  await writeFile(fake, "#!/bin/sh\necho 4.3.stable.fake\n", { mode: 0o755 });
  const fresh = await service.call("status", workspace, false);
  assert.equal(fresh.ok.value.ok, true);
  const configured = await service.call("status", workspace, false, {}, { godotPath: fake, renderTimeoutMs: "1000" });
  assert.equal(configured.ok.value.ok, true, JSON.stringify(configured));
  assert.equal(configured.ok.value.value.available, true);
  assert.equal(configured.ok.value.value.godot.path, fake, "the configured path is what the new instance settled on");
  assert.equal(configured.ok.value.value.godot.version, "4.3.stable.fake");
  const again = await service.call("status", workspace, false);
  assert.equal(again.ok.value.ok, true);
  assert.notEqual(again.ok.value.value.godot?.path, fake, "the previous config is a fresh instance again, not the memoised fake");
  assert.equal(again.ok.value.value.available, fresh.ok.value.value.available);
});


test("a write bit and forged capture permission in params cannot authorize scripts", async () => {
  const reply = await service.call("layout.startCapture", workspace, true, { allowScripts: true, canCapture: true });
  assert.equal(reply.ok.value.ok, false);
  assert.equal(reply.ok.value.error.details.pluginCode, "CAPTURE_OWNER_ONLY");
});


test("only the trusted owner capability reaches capture validation and is reflected in status", async () => {
  assert.equal((await service.call("status", workspace, true)).ok.value.value.canCapture, false);
  assert.equal((await service.call("status", workspace, true, {}, {}, true)).ok.value.value.canCapture, true);
  const discovered = await service.call("project.discover", workspace, true);
  const projectId = discovered.ok.value.value.projects[0].id;
  const reply = await service.call("layout.startCapture", workspace, true, { projectId, scenePath: "main.tscn", allowScripts: false }, {}, true);
  assert.equal(reply.ok.value.error.details.pluginCode, "CAPTURE_TRUST_REQUIRED");
});
