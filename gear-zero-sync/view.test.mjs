import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { SyncView } from "./view.ts";

const tick = () => new Promise(resolve => setTimeout(resolve, 20));

test("official names and description are editable and sent with presentation", async t => {
  const { document, calls } = await setup(t, { configured: false, title: "pond-kitchen", presentation: {
    title: "鱼塘小馆", language: "zh", description: "蘑菇屋边钓鱼、做菜。", localizedTitles: { en: "Pond & Plate", zh: "鱼塘小馆" },
  } });
  assert.equal(document.querySelector("#title").value, "鱼塘小馆");
  assert.equal(document.querySelector('[data-language="en"]').value, "Pond & Plate");
  document.querySelector("#description").value = "新的玩法简介";
  document.querySelector("#configure").click(); await tick();
  assert.equal(calls.at(-1).params.presentation.description, "新的玩法简介");
  assert.equal(calls.at(-1).params.presentation.localizedTitles.en, "Pond & Plate");
  assert.equal(calls.at(-1).params.presentation.title, "鱼塘小馆");
});
async function setup(t, overrides = {}, inspectFailures = 0) {
  const dom = new JSDOM("<!doctype html><body></body>");
  const state = { projectId: "project", title: "Little Forest", configured: true, build: { kind: "static", outputDir: "." },
    server: "https://zero-staging.alayalab.ai", phase: "idle", log: [], conflicts: [], ...overrides };
  const calls = [];
  const bridge = { async connect() {}, dispose() {}, async call(method, params) {
    calls.push({ method, params });
    if (method === "project.inspect" && state.phase === "ready" && inspectFailures-- > 0) throw new Error("temporary network failure");
    if (method === "status") return { ok: true, value: { server: state.server, connected: true } };
    if (method === "task.start") return { ok: true, value: { started: true } };
    if (method === "conflict.read") return { ok: true, value: { local: "<img src=x onerror=alert(1)>", cloud: "cloud", merged: "edit here" } };
    if (method === "conflict.resolve") state.conflicts = [];
    return { ok: true, value: { state: structuredClone(state), files: [{ path: "<script>file</script>", size: 10 }], active: false,
      ...(method === "project.inspect" ? { localChanges: state.phase === "ready" ? 0 : 1, cloudChanged: false } : {}) } };
  } };
  const view = new SyncView(dom.window.document.body, bridge);
  t.after(() => { view.dispose(); dom.window.close(); });
  await view.start();
  return { document: dom.window.document, calls, state };
}

test("upload remains separate from publishing and displays the staging destination", async t => {
  const { document, calls } = await setup(t);
  assert.match(document.querySelector("#environment").textContent, /zero-staging/);
  assert.equal(document.querySelector("#publish").disabled, true);
  assert.equal(document.querySelector("#files script"), null);
  document.querySelector("#upload").click(); await tick();
  assert.equal(calls.filter(call => call.method === "task.start").length, 1);
  assert.equal(calls.at(-1).params.action, "upload");
  assert.equal(calls.some(call => call.method === "publish"), false);
  assert.equal(document.querySelector("#upload").disabled, true);
});

test("text conflict choices preserve user text and prevent upload until resolved", async t => {
  const { document, calls } = await setup(t, { phase: "conflicts", conflicts: ["src/game.js"] });
  assert.equal(document.querySelector("#upload").disabled, true);
  const buttons = [...document.querySelectorAll(".conflict button")];
  buttons.find(button => button.textContent === "查看差异").click(); await tick();
  assert.equal(document.querySelector(".conflict img"), null);
  document.querySelector(".conflict textarea").value = "resolved text";
  buttons.find(button => button.textContent === "保存编辑").click(); await tick();
  assert.deepEqual(calls.at(-1).params, { project: ".", path: "src/game.js", choice: "manual", content: "resolved text" });
  assert.equal(document.querySelectorAll(".conflict").length, 0);
  assert.equal(document.querySelector("#resume").disabled, false);
});

test("completed sync refreshes the local and cloud change summary", async t => {
  const { document, calls, state } = await setup(t);
  assert.match(document.querySelector("#changes").textContent, /本地 1 个文件/);
  document.querySelector("#upload").click(); await tick();
  state.phase = "ready"; state.head = "synced-commit";
  await new Promise(resolve => setTimeout(resolve, 1600));
  assert.match(document.querySelector("#changes").textContent, /本地 0 个文件/);
  assert.equal(calls.filter(call => call.method === "project.inspect").length, 2);
});

test("retries a failed change refresh on the next poll", async t => {
  const { document, calls, state } = await setup(t, {}, 1);
  document.querySelector("#upload").click(); await tick();
  state.phase = "ready"; state.head = "synced-commit";
  await new Promise(resolve => setTimeout(resolve, 3200));
  assert.match(document.querySelector("#changes").textContent, /本地 0 个文件/);
  assert.equal(calls.filter(call => call.method === "project.inspect").length, 3);
});
