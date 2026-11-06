import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { PhoneCheckView } from "./view.ts";
import { summarize } from "./report.mjs";
const report = summarize({
  id: "saved",
  revision: "a".repeat(64),
  startedAt: 0,
  durationMs: 60000,
  source: { directory: "dist", entry: "index.html" },
  errors: ["<script>unsafe</script>"],
  contextLost: 0,
  crashed: false,
  samples: [],
});
function setup(t, overrides = {}, sessionId = "chat") {
  const dom = new JSDOM("<body></body>"),
    calls = [];
  let state = { state: "done", report };
  const handlers = {
    status: () => state,
    start: () => {
      state = {
        state: "running",
        id: "run",
        startedAt: Date.now(),
        durationMs: 60000,
      };
      return state;
    },
    cancel: () => ({ cancelRequested: true }),
    ...overrides,
  };
  const bridge = {
    sessionId,
    async connect() {},
    async call(method, params) {
      calls.push({ method, params });
      if (method === "host.askFix") return { sent: true };
      return { ok: true, value: await handlers[method](params) };
    },
    dispose() {},
  };
  const view = new PhoneCheckView(dom.window.document.body, bridge);
  t.after(() => {
    view.dispose();
    dom.window.close();
  });
  return { view, calls, dom, get: (s) => dom.window.document.querySelector(s) };
}
test("renders unknown metrics, exact revision, explicit desktop limits and errors as text", async (t) => {
  const { view, get } = setup(t);
  await view.start();
  assert.match(get(".revision").textContent, /a{64}/);
  assert.match(get(".metrics").textContent, /Unmeasured/);
  assert.match(get(".limits").textContent, /not a real phone/);
  assert.match(get("pre").textContent, /<script>/);
  assert.equal(get("pre script"), null);
});
test("fixed check inputs are explicit and repeated clicks cannot double start", async (t) => {
  let resolve;
  const pending = new Promise((r) => (resolve = r));
  const { view, calls, get } = setup(t, { start: () => pending });
  await view.start();
  const first = view.action("start");
  await view.action("start");
  assert.equal(calls.filter((c) => c.method === "start").length, 1);
  assert.deepEqual(calls.find((c) => c.method === "start").params, {
    directory: "dist",
    entry: "index.html",
    durationMs: 60000,
  });
  resolve({
    state: "running",
    id: "new",
    startedAt: Date.now(),
    durationMs: 60000,
  });
  await first;
  assert.equal(get("[data-action=start]").disabled, true);
  assert.equal(get("[data-action=cancel]").disabled, false);
});
test("only report id reaches host ask; project view offers manual request and no auto send", async (t) => {
  const { view, calls, get } = setup(t);
  await view.start();
  assert.equal(
    calls.some((c) => c.method === "host.askFix"),
    false,
  );
  await view.action("ask");
  assert.deepEqual(calls.find((c) => c.method === "host.askFix").params, {
    reportId: "saved",
  });
  assert.match(get(".ask-status").textContent, /Sent to this chat/);
  const project = setup(t, {}, null);
  await project.view.start();
  assert.equal(project.get("[data-action=ask]").disabled, true);
  await project.view.action("copy");
  assert.match(project.get("textarea").value, /untrusted game output/);
  assert.equal(project.get(".fix-label").hidden, false);
});
test("late initial status after disposal cannot repaint a destroyed view", async (t) => {
  let resolve;
  const pending = new Promise((r) => (resolve = r));
  const { view, get } = setup(t, { status: () => pending });
  const start = view.start();
  await new Promise((r) => setImmediate(r));
  view.dispose();
  resolve({ state: "done", report });
  await start;
  assert.equal(get(".report").hidden, true);
});
test("a poll started before a new run cannot overwrite its running state", async (t) => {
  let resolve;
  const pending = new Promise((r) => (resolve = r));
  let reads = 0;
  const { view, get } = setup(t, {
    status: () => (++reads === 1 ? { state: "done", report } : pending),
  });
  await view.start();
  const poll = view.refresh();
  await view.action("start");
  resolve({ state: "done", report });
  await poll;
  assert.equal(get("[data-action=start]").disabled, true);
  assert.match(get(".status").textContent, /Running/);
});
