import { test } from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { BuildView } from "./view.js";
import { emptyLibrary, prepareRun } from "./model.js";
import { parseBoardReport, type BoardObservation } from "./board.js";
import { sampleReport } from "./board-fixture.js";
const observation: BoardObservation = { observedAt: "2026-11-06T01:00:00Z", sessions: [{ sessionId: "real-chat", name: "Actual project chat", vendor: "codex", state: "running", status: "idle", startedAt: "2026-11-06T00:00:00Z" }], workers: [], rounds: [], versions: [], versionsComplete: false, omittedSessions: 0, omittedWorkers: 0, omittedRounds: 0, history: "unread", judge: "unavailable", nativeEvidence: "unavailable", currentHead: null };
test("Builds starts with actual observations and explicit unavailable states, not fabricated scores or worker screens", async () => {
  const dom = new JSDOM("<!doctype html><body></body>"), library = emptyLibrary();
  Object.assign(globalThis, { document: dom.window.document, HTMLTextAreaElement: dom.window.HTMLTextAreaElement });
  prepareRun(library, { flowId: "builtin-playable", project: "/games/a", task: "Improve camera" }, () => "snapshot");
  const calls: string[] = [], view = new BuildView(dom.window.document.body, { connect: async () => {}, callBinary: async () => ({}), call: async method => { calls.push(method); return { ok: true, value: method === "build.load" ? { library } : observation }; } });
  await view.start(); await click(dom, "Builds");
  assert.ok(calls.includes("build.observe")); assert.match(dom.window.document.body.textContent!, /Actual project chat/); assert.match(dom.window.document.body.textContent!, /No judged build report/); assert.match(dom.window.document.body.textContent!, /unavailable/);
  assert.doesNotMatch(dom.window.document.body.textContent!, /8\/10|Delivered|Phone passed/);
  await click(dom, "Workers"); assert.match(dom.window.document.body.textContent!, /Select a project chat/); assert.equal(dom.window.document.querySelectorAll("img,video").length, 0);
  view.dispose(); dom.window.close();
});
test("a supplied report renders honest score provenance, action rubric, graph and an explicit unsent follow-up", async () => {
  const dom = new JSDOM("<!doctype html><body></body>"), library = emptyLibrary();
  Object.assign(globalThis, { document: dom.window.document, HTMLTextAreaElement: dom.window.HTMLTextAreaElement });
  prepareRun(library, { flowId: "builtin-playable", project: "/games/a", task: "Improve camera" }, () => "snapshot"); library.boards = [parseBoardReport(sampleReport(), "snapshot")];
  const calls: { method: string; params: unknown }[] = [];
  const view = new BuildView(dom.window.document.body, { connect: async () => {}, callBinary: async () => ({}), call: async (method, params) => { calls.push({ method, params }); return { ok: true, value: method === "build.load" ? { library } : method === "build.observe" ? observation : { status: "draft-opened" } }; } });
  await view.start(); await click(dom, "Builds");
  const body = dom.window.document.body;
  assert.match(body.textContent!, /6.5\/10/); assert.match(body.textContent!, /ORIGIN UNVERIFIED/); assert.match(body.textContent!, /feet0\/2/); assert.match(body.textContent!, /reported target not reached/);
  await click(dom, "Open weakest-first follow-up draft"); assert.ok(calls.some(each => each.method === "build.board.open" && (each.params as { revision: number }).revision === 0));
  assert.equal(calls.some(each => /send|spawn|session\.input/.test(each.method)), false);
  await click(dom, "Steps"); assert.match(body.textContent!, /not-merged/); assert.match(body.textContent!, /Candidate remains separate/);
  await click(dom, "Versions"); assert.match(body.textContent!, /Current live version: unavailable/); assert.match(body.textContent!, /not a playable version/);
  await click(dom, "Optimization"); assert.match(body.textContent!, /18 → 12 ms/); assert.match(body.textContent!, /Not phone evidence/);
  view.dispose(); dom.window.close();
});
async function click(dom: JSDOM, label: string) { const node = [...dom.window.document.querySelectorAll("button")].find(each => each.textContent === label); assert.ok(node, label); node.click(); await new Promise(resolve => setTimeout(resolve, 0)); }
