import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, mkdir, writeFile, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHandlers } from "./handlers.mjs";
import { readState, writeState } from "./storage.mjs";
import { summarize } from "./report.mjs";
const report = (id) =>
  summarize({
    id,
    revision: "a".repeat(64),
    startedAt: 0,
    durationMs: 60000,
    source: { directory: "dist", entry: "index.html" },
    errors: [],
    samples: [],
    contextLost: 0,
    crashed: false,
  });
const pause = () => new Promise((r) => setTimeout(r, 10));
async function setup(t, measure) {
  const workspace = await mkdtemp(join(tmpdir(), "cadre-check-"));
  await mkdir(join(workspace, "dist"));
  await writeFile(join(workspace, "dist/index.html"), "<p>game</p>");
  t.after(() => rm(workspace, { recursive: true, force: true }));
  const handlers = createHandlers({ measure, chromium: {} }),
    request = (body = {}, can_write = true) => ({ workspace, can_write, body });
  return { workspace, handlers, request };
}
test("writer starts once, freezes source and persists report for a fresh service", async (t) => {
  let resolve;
  const held = new Promise((r) => (resolve = r));
  let captured;
  const { workspace, handlers, request } = await setup(t, async (_, f, o) => {
    captured = f;
    await held;
    return { ...report(o.id), revision: f.revision };
  });
  const started = await handlers.start(request());
  await assert.rejects(handlers.start(request()), { code: "BUSY" });
  await writeFile(join(workspace, "dist/index.html"), "edited");
  assert.equal(captured.files.get("index.html").toString(), "<p>game</p>");
  assert.equal((await handlers.status(request())).id, started.id);
  resolve();
  for (
    let n = 0;
    n < 200 && (await handlers.status(request())).state === "running";
    n++
  )
    await pause();
  assert.equal(
    (await createHandlers({}).status(request())).report.id,
    started.id,
  );
});
test("cancel closes its owned run and preserves previous report; late completion cannot overlap", async (t) => {
  const { workspace, handlers, request } = await setup(
    t,
    async (_, f, o, signal) => {
      await new Promise((resolve, reject) =>
        signal.addEventListener("abort", () => reject(new Error("cancelled")), {
          once: true,
        }),
      );
    },
  );
  await writeState(workspace, { state: "done", report: report("old") });
  await handlers.start(request());
  assert.deepEqual(await handlers.cancel(request()), { cancelRequested: true });
  await assert.rejects(handlers.start(request()), { code: "BUSY" });
  for (
    let n = 0;
    n < 200 && (await handlers.status(request())).state === "running";
    n++
  )
    await pause();
  assert.deepEqual((await handlers.status(request())).report, report("old"));
  assert.equal((await handlers.status(request())).state, "cancelled");
});
test("observer cannot run/cancel and unknown params cannot choose workspace or executable", async (t) => {
  const { handlers, request } = await setup(t, () =>
    assert.fail("must not launch"),
  );
  await assert.rejects(handlers.start(request({}, false)), {
    code: "READ_ONLY",
  });
  await assert.rejects(handlers.cancel(request({}, false)), {
    code: "READ_ONLY",
  });
  for (const body of [
    { workspace: "/tmp" },
    { executablePath: "/tmp/evil" },
    { durationMs: 1 },
  ])
    await assert.rejects(handlers.start(request(body)));
});
test("startup reports an interrupted run rather than inventing completion; stale report id rejected", async (t) => {
  const { workspace, handlers, request } = await setup(t);
  await writeState(workspace, {
    state: "running",
    id: "gone",
    previous: report("old"),
  });
  assert.equal((await handlers.status(request())).state, "interrupted");
  assert.equal((await handlers.report(request({ id: "old" }))).id, "old");
  await assert.rejects(handlers.report(request({ id: "gone" })), {
    code: "REPORT_MISSING",
  });
});
test("linked report storage and linked report leaves are refused without following them", async (t) => {
  const { workspace, handlers, request } = await setup(t);
  await mkdir(join(workspace, ".cadre"));
  await symlink(tmpdir(), join(workspace, ".cadre/phone-check"));
  await assert.rejects(handlers.status(request()), { code: "UNSAFE_STORAGE" });
  await rm(join(workspace, ".cadre/phone-check"));
  await mkdir(join(workspace, ".cadre/phone-check"));
  await symlink("/etc/passwd", join(workspace, ".cadre/phone-check/last.json"));
  await assert.rejects(readState(workspace));
});
