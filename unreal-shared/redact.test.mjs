import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { redact, redactDeep } from "./redact.mjs";
import { runHandlers } from "./run-handlers.mjs";
import { readRun, runsDir, startRun } from "./runs.mjs";

test("the identifiers a crash report or log carries are replaced, in every form they come in", () => {
  assert.equal(redact("LogInit: LoginId: 0a1b2c3d4e EpicAccountId: 99f00d"), "LogInit: LoginId: <redacted> EpicAccountId: <redacted>");
  assert.equal(redact("<MachineId>ABCDEF123</MachineId><Other>x</Other>"), "<MachineId><redacted></MachineId><Other>x</Other>");
  assert.equal(redact("{\"LoginId\": \"abc-123\", \"x\": 1}"), "{\"LoginId\": \"<redacted>\", \"x\": 1}");
  assert.equal(redact("MachineId=DEADBEEF,next"), "MachineId=<redacted>,next");
  assert.equal(redact("-epicusername=\"Jo Q\" -epicuserid=1234abcd"), "-epicusername=\"<redacted>\" -epicuserid=<redacted>");
  // A game's own data is not Epic's to hide.
  assert.equal(redact("AccountId=42 Login id"), "AccountId=42 Login id");
  assert.deepEqual(redactDeep({ a: ["LoginId=1"], b: { c: "MachineId: 2" }, n: 3 }), { a: ["LoginId=<redacted>"], b: { c: "MachineId: <redacted>" }, n: 3 });
  assert.deepEqual(redactDeep({ MachineId: "secret", nested: { epicAccountId: 7 } }), { MachineId: "<redacted>", nested: { epicAccountId: "<redacted>" } }, "a key that is one");
});

test("the run tools never hand out an identifier a tool printed", async () => {
  const workspace = await mkdtemp(join(tmpdir(), "cadre-unreal-redact-"));
  try {
    const started = await startRun(workspace, { kind: "build", label: "Crashy", projectId: "Game.uproject", cwd: workspace,
      command: process.execPath, args: ["-e", "console.log('LogWindows: Error: crashed'); console.log('LoginId: abcdef0123 EpicAccountId: 77aa'); process.exit(1)"] });
    const dir = await runsDir(workspace);
    for (let i = 0; i < 100 && ["starting", "running"].includes((await readRun(dir, started.id)).state); i += 1) await new Promise((r) => setTimeout(r, 100));
    const handlers = runHandlers(["build"]);
    const request = (op, params) => ({ op, workspace, can_write: true, body: { params } });
    const answers = JSON.stringify([
      await handlers["run.log"](request("run.log", { runId: started.id })),
      await handlers["run.status"](request("run.status", { runId: started.id, tail: 10 })),
      await handlers["run.errors"](request("run.errors", { runId: started.id, severity: "all" })),
    ]);
    assert.doesNotMatch(answers, /abcdef0123|77aa/);
    assert.match(answers, /LoginId: <redacted>/);
  } finally {
    await rm(workspace, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
  }
});
