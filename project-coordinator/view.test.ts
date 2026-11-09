import test from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { CoordinatorView } from "./view.js";
import type { Project, Thread } from "./model.js";
function setup(project: Project) {
  const dom = new JSDOM("<!doctype html><body></body>", { url: "https://cadre.test" });
  for (const key of ["window", "document", "HTMLElement", "HTMLTextAreaElement"] as const) Object.defineProperty(globalThis, key, { configurable: true, value: key === "window" ? dom.window : key === "document" ? dom.window.document : dom.window[key] });
  const calls: { method: string; params: unknown }[] = [];
  const bridge = { connect: async () => {}, call: async (method: string, params: unknown) => { calls.push({ method, params }); return { ok: true, value: method === "thread.list" ? project : project.threads[0] }; } };
  const view = new CoordinatorView(document.body, bridge);
  return { dom, calls, view, bridge };
}
function thread(extra: Partial<Thread> = {}): Thread {
  return { id: "thread-1", title: "Improve movement", revision: 7, phase: "ready", branch: "cadre/thread/abc", worktree: "/private/worktree", vendor: "codex", notes: [], turns: [{ id: "turn-1", prompt: "Improve movement", before: "a".repeat(40), after: "b".repeat(40), changed: ["player.gd"], outcome: "checkpointed-after-stop" }], ...extra };
}
const button = (text: string) => [...document.querySelectorAll("button")].find(node => node.textContent === text)!;
async function click(text: string): Promise<void> { button(text).click(); await new Promise(resolve => setTimeout(resolve, 10)); }
test("renders preserved results, progress and exact branch preview without claiming game health", async () => {
  const t = thread({ notes: [{ sequence: 1, kind: "decision", text: "Keep keyboard controls" }], landing: { id: "ticket-1", destination: "a".repeat(40), destinationBranch: "refs/heads/main", source: "b".repeat(40), applied: false } });
  const { view, calls } = setup({ threads: [t] }); await view.start(); await click("Improve movement · ready");
  assert.match(document.body.textContent!, /player.gd/); assert.match(document.body.textContent!, /Keep keyboard controls/); assert.match(document.body.textContent!, /refs\/heads\/main/);
  assert.match(document.body.textContent!, /Review the worker's checks separately/); await click("Land reviewed changes");
  assert.deepEqual(calls.find(row => row.method === "thread.land")?.params, { id: "thread-1", revision: 7, ticket: "ticket-1" }); view.dispose();
});
test("working threads offer stop/checkpoint and withhold landing and lifecycle actions", async () => {
  const { view } = setup({ threads: [thread({ phase: "working", landing: { id: "old", destination: "a".repeat(40), destinationBranch: "refs/heads/main", source: "b".repeat(40), applied: false } })] }); await view.start(); await click("Improve movement · working");
  assert.ok(button("Stop and checkpoint")); assert.equal(button("Preview landing"), undefined); assert.equal(button("Resolve thread"), undefined); assert.equal(button("Delete thread"), undefined); assert.equal(button("Land reviewed changes"), undefined); view.dispose();
});
test("deletion hides a retained thread and allows explicit reopening", async () => {
  const { view, calls } = setup({ threads: [thread({ phase: "deleted" })] }); await view.start(); assert.equal(button("Improve movement · deleted"), undefined);
  await click("Show deleted threads"); await click("Improve movement · deleted"); assert.match(document.body.textContent!, /player.gd/); await click("Reopen thread");
  assert.deepEqual(calls.find(row => row.method === "thread.reopen")?.params, { id: "thread-1", revision: 7 }); view.dispose();
});
test("prepared turns start only by an explicit action and carry the revision", async () => {
  const t = thread({ turns: [{ id: "turn-1", prompt: "Work", before: "a".repeat(40), changed: [], outcome: "prepared" }] });
  const { view, calls } = setup({ threads: [t] }); await view.start(); await click("Improve movement · ready"); assert.equal(calls.some(row => row.method === "thread.dispatch"), false); await click("Start worker");
  assert.deepEqual(calls.find(row => row.method === "thread.dispatch")?.params, { id: "thread-1", revision: 7 }); view.dispose();
});
test("errors remain visible and a failed create reuses its operation identity", async () => {
  const { dom } = setup({ threads: [] }); const requests: unknown[] = [];
  const view = new CoordinatorView(document.body, { connect: async () => {}, call: async (method, params) => { if (method === "thread.list") return { ok: true, value: { threads: [] } }; requests.push(params); return { ok: false, error: { message: "Worker admission uncertain" } }; } });
  await view.start(); const inputs = document.querySelectorAll("input"); inputs[0]!.value = "Movement"; inputs[0]!.dispatchEvent(new dom.window.Event("input")); const prompt = document.querySelector("textarea")!; prompt.value = "Work"; prompt.dispatchEvent(new dom.window.Event("input"));
  await click("Create working thread"); assert.match(document.querySelector('[role="alert"]')!.textContent!, /admission uncertain/); assert.equal(button("Create working thread").disabled, true); assert.equal(document.querySelector("input")!.disabled, true); await click("Refresh"); await click("New working thread"); await click("Create working thread");
  assert.equal((requests[0] as { operationId: string }).operationId, (requests[1] as { operationId: string }).operationId); view.dispose();
});

test("uncertain dispatch requires refresh and retains its once-only recovery state", async () => {
  const t = thread({ turns: [{ id: "turn-1", prompt: "Work", before: "a".repeat(40), changed: [], outcome: "prepared" }] });
  const { view, bridge } = setup({ threads: [t] }); const original = bridge.call;
  bridge.call = async (method, params) => { if (method === "thread.dispatch") throw new Error("Response lost"); return original(method, params); };
  await view.start(); await click("Improve movement · ready"); await click("Start worker");
  assert.equal(button("Start worker").disabled, true); assert.match(document.body.textContent!, /latest state is uncertain/);
  t.phase = "recovery-required"; await click("Refresh"); assert.equal(button("Start worker"), undefined); view.dispose();
});
test("committed mutation survives failed refresh without reverting its revision", async () => {
  const t = thread(); const { view, bridge } = setup({ threads: [t] }); let failRead = false;
  bridge.call = async (method) => { if (method === "thread.list") { if (failRead) throw new Error("read unavailable"); return { ok: true, value: { threads: [t] } }; } failRead = true; return { ok: true, value: { ...t, revision: 8, phase: "resolved" } }; };
  await view.start(); await click("Improve movement · ready"); await click("Resolve thread");
  assert.ok(button("Reopen thread")); assert.equal(button("Reopen thread").disabled, true); assert.match(document.body.textContent!, /action completed/); assert.equal(document.querySelector('[role="alert"]'), null); view.dispose();
});
test("drafts do not cross threads and hiding deleted threads clears their detail", async () => {
  const a = thread(), b = thread({ id: "thread-2", title: "Other", phase: "deleted" }); const { view, dom } = setup({ threads: [a, b] });
  await view.start(); await click("Improve movement · ready"); const draft = document.querySelector("textarea")!; draft.value = "Only A"; draft.dispatchEvent(new dom.window.Event("input"));
  await click("Show deleted threads"); await click("Other · deleted"); await click("Hide deleted threads"); assert.equal(button("Reopen thread"), undefined);
  await click("Improve movement · ready"); assert.equal(document.querySelector("textarea")!.value, ""); view.dispose();
});
test("refresh reconnects after a failed initial connection", async () => {
  setup({ threads: [] }); let connections = 0;
  const view = new CoordinatorView(document.body, { connect: async () => { if (++connections === 1) throw new Error("Offline"); }, call: async () => ({ ok: true, value: { threads: [] } }) });
  await view.start(); assert.match(document.body.textContent!, /Offline/); await click("Refresh"); assert.equal(connections, 2); assert.equal(document.querySelector('[role="alert"]'), null); view.dispose();
});

test("bounded binary JSON histories render through the production bridge envelope", async () => {
  const project={threads:[thread({notes:[{sequence:1,kind:"progress",text:"History "+"x".repeat(70000)}]})]};
  const {view,bridge}=setup(project); bridge.call=async()=>({encoding:"json",bytes:new TextEncoder().encode(JSON.stringify({ok:true,value:project})).buffer}) as never;
  await view.start(); await click("Improve movement · ready"); assert.match(document.body.textContent!,/History xxx/); view.dispose();
});

test("declining host confirmation leaves the known current state editable", async () => {
  const {view,bridge}=setup({threads:[thread()]}); const original=bridge.call;
  bridge.call=async(method,params)=>{if(method==="thread.resolve") throw new Error("this call needs a confirmation in CADRE's own interface"); return original(method,params);};
  await view.start(); await click("Improve movement · ready"); await click("Resolve thread");
  assert.equal(button("Resolve thread").disabled,false); assert.equal(document.querySelector("textarea")!.disabled,false); view.dispose();
});

test("repair merge state exposes the native worker action", async () => {
  const t=thread(); t.turns[0].after=undefined; t.turns[0].outcome="repair-awaiting-commit";
  const {view,bridge}=setup({threads:[t]}); let dispatched=false;
  const original=bridge.call; bridge.call=async(method,params)=>{if(method==="thread.dispatch") {dispatched=true; return {ok:true,value:{...t,phase:"working"}};}return original(method,params);};
  await view.start(); await click("Improve movement · ready"); await click("Start worker"); assert.equal(dispatched,true); view.dispose();
});
