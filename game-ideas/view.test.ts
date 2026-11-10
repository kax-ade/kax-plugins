import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { emptyIdea, patchIdea, type Idea } from "./model.js";
import { IdeasView, type IdeasBridge } from "./view.js";

async function mount() {
  const dom = new JSDOM("<!doctype html><body></body>");
  Object.defineProperty(globalThis, "document", { configurable: true, value: dom.window.document });
  const documents = new Map<string, Idea>(), calls: { method: string; params: Record<string, unknown> }[] = [];
  let sequence = 0, failHandover = false;
  const bridge: IdeasBridge = {
    connect: async () => {}, callBinary: async () => { throw new Error("not used"); },
    call: async (method, raw) => {
      const params = (raw ?? {}) as Record<string, unknown>; calls.push({ method, params });
      let value: unknown;
      if (method === "ideas.list") value = [...documents.values()].map(({ id, title, engine }) => ({ id, title, engine }));
      if (method === "ideas.create") { const idea = emptyIdea(`idea-${++sequence}`); documents.set(idea.id, idea); value = idea; }
      const idea = documents.get(String(params.id));
      if (method === "ideas.load") value = idea;
      if (method === "ideas.save") { if (params.expectedRevision !== idea!.revision) return { ok: false, error: "This idea changed in another tab." }; value = { ...patchIdea(idea!, params.patch), revision: idea!.revision + 1 }; documents.set(idea!.id, value as Idea); }
      if (method === "ideas.assist") {
        assert.equal(params.retry, true); assert.equal(params.mode, "chat");
        value = { ...idea!, revision: idea!.revision + 1, retryMessageId: undefined, messages: [...idea!.messages, { id: "reply", role: "assistant", text: "A recovered reply" }] };
        documents.set(idea!.id, value as Idea);
      }
      if (method === "ideas.handover") {
        if (failHandover) { documents.set(idea!.id, { ...idea!, handover: { status: "failed", path: "/games/partial" } }); return { ok: false, error: "The new folder was kept." }; }
        value = { ...idea!, handover: { status: "ready", path: "/games/new-game" } }; documents.set(idea!.id, value as Idea);
      }
      return { bytes: new TextEncoder().encode(JSON.stringify({ ok: true, value })).buffer };
    },
  };
  const view = new IdeasView(dom.window.document.body, bridge); await view.start();
  const button = (label: string) => { const node = [...dom.window.document.querySelectorAll("button")].find(row => row.textContent === label); assert.ok(node, label); return node; };
  const click = async (label: string) => { button(label).click(); await new Promise(resolve => setTimeout(resolve, 0)); };
  return { dom, view, calls, documents, button, click, fail: () => { failHandover = true; } };
}

test("projectless creation explains caption-only assistance and explicit project creation/Send", async () => {
  const f = await mount(); await f.click("New idea");
  assert.match(f.dom.window.document.body.textContent!, /captions only/);
  assert.match(f.dom.window.document.body.textContent!, /work starts only after.*Send/);
  assert.deepEqual(f.calls.map(row => row.method), ["ideas.list", "ideas.create", "ideas.list"]);
  assert.equal(f.documents.get("idea-1")!.handover, undefined); f.view.dispose(); f.dom.window.close();
});

test("switching ideas saves typed brief/engine and plain text renders without HTML execution", async () => {
  const f = await mount(); await f.click("New idea");
  const title = f.dom.window.document.querySelector<HTMLInputElement>('[aria-label="Idea title"]')!;
  title.value = "<script>window.bad = true</script>"; title.dispatchEvent(new f.dom.window.Event("input"));
  const concept = f.dom.window.document.querySelector<HTMLTextAreaElement>("label textarea")!;
  concept.value = "Catch falling stars"; concept.dispatchEvent(new f.dom.window.Event("input"));
  const engine = f.dom.window.document.querySelector<HTMLSelectElement>("select")!; engine.value = "web"; engine.dispatchEvent(new f.dom.window.Event("change"));
  await f.click("New idea");
  assert.equal(f.documents.get("idea-1")!.brief.concept, "Catch falling stars"); assert.equal(f.documents.get("idea-1")!.engine, "web");
  await f.click("<script>window.bad = true</script> · Web");
  assert.equal(f.dom.window.document.querySelector<HTMLTextAreaElement>("label textarea")!.value, "Catch falling stars");
  assert.equal(f.dom.window.document.querySelector("script"), null); f.view.dispose(); f.dom.window.close();
});

test("failed project creation immediately shows the retained folder and never claims readiness", async () => {
  const f = await mount(); await f.click("New idea"); f.fail(); await f.click("Make it a game");
  assert.match(f.dom.window.document.body.textContent!, /Project creation may be incomplete: \/games\/partial/);
  assert.match(f.dom.window.document.querySelector('[role="alert"]')!.textContent!, /folder was kept/);
  assert.equal([...f.dom.window.document.querySelectorAll("button")].some(row => row.textContent === "Open prepared game chat"), false);
  f.view.dispose(); f.dom.window.close();
});

test("opening an already prepared game chat does not re-save the frozen design", async () => {
  const f = await mount(); await f.click("New idea"); await f.click("Make it a game");
  const before = f.calls.filter(row => row.method === "ideas.save").length;
  await f.click("Open prepared game chat");
  assert.equal(f.calls.filter(row => row.method === "ideas.save").length, before); f.view.dispose(); f.dom.window.close();
});


test("a stale tab can reload independently and restore its own unsaved brief for explicit review", async () => {
  const f = await mount(); await f.click("New idea");
  const input = f.dom.window.document.querySelector<HTMLTextAreaElement>("label textarea")!;
  input.value = "My unsaved design"; input.dispatchEvent(new f.dom.window.Event("input"));
  f.documents.set("idea-1", { ...f.documents.get("idea-1")!, revision: 99, title: "Other window's title" });
  await f.click("New idea"); assert.match(f.dom.window.document.body.textContent!, /changed in another tab/);
  await f.click("Reload saved idea");
  assert.equal(f.dom.window.document.querySelector<HTMLInputElement>('[aria-label="Idea title"]')!.value, "Other window's title");
  await f.click("Restore my unsaved edits");
  assert.equal(f.dom.window.document.querySelector<HTMLTextAreaElement>("label textarea")!.value, "My unsaved design");
  assert.equal(f.documents.get("idea-1")!.title, "Other window's title");
  await f.click("Save brief"); assert.equal(f.documents.get("idea-1")!.brief.concept, "My unsaved design");
  f.view.dispose(); f.dom.window.close();
});

test("retrying a saved question preserves a different unsent composer draft", async () => {
  const f = await mount(); await f.click("New idea");
  const idea = f.documents.get("idea-1")!;
  Object.assign(idea, { messages: [{ id: "failed-question", role: "user", text: "My retained question" }], retryMessageId: "failed-question" });
  await f.click("New idea"); await f.click("Untitled idea · Godot");
  const input = f.dom.window.document.querySelector<HTMLTextAreaElement>('[aria-label="Idea message"]')!;
  input.value = "A different unsent thought"; input.dispatchEvent(new f.dom.window.Event("input"));
  await f.click("Retry idea reply");
  assert.equal(f.documents.get("idea-1")!.messages.length, 2);
  assert.equal(f.dom.window.document.querySelector<HTMLTextAreaElement>('[aria-label="Idea message"]')!.value, "A different unsent thought");
  f.view.dispose(); f.dom.window.close();
});

test("prior incomplete handover paths remain visible beside the latest attempt", async () => {
  const f = await mount(); await f.click("New idea");
  Object.assign(f.documents.get("idea-1")!, { handoverHistory: [{ status: "failed", path: "/games/older-partial" }], handover: { status: "failed", path: "/games/newer-partial" } });
  await f.click("New idea"); await f.click("Untitled idea · Godot");
  assert.match(f.dom.window.document.body.textContent!, /older-partial/); assert.match(f.dom.window.document.body.textContent!, /newer-partial/);
  f.view.dispose(); f.dom.window.close();
});

test("repeated reloads and another idea's recovery preserve the first retained brief", async () => {
  const f = await mount(); await f.click("New idea");
  const edit = (value: string) => { const input = f.dom.window.document.querySelector<HTMLTextAreaElement>("label textarea")!; input.value = value; input.dispatchEvent(new f.dom.window.Event("input")); };
  const conflict = () => { const idea = f.documents.get("idea-1")!; f.documents.set("idea-1", { ...idea, revision: idea.revision + 1 }); };
  edit("My original unsaved brief"); conflict(); await f.click("Save brief"); await f.click("Reload saved idea");
  conflict(); await f.click("Save brief"); await f.click("Reload saved idea");
  await f.click("New idea"); edit("My second unsaved brief");
  const second = f.documents.get("idea-2")!; f.documents.set("idea-2", { ...second, revision: second.revision + 1 });
  await f.click("Save brief"); await f.click("Reload saved idea");
  await f.click("Untitled idea · Godot"); await f.click("Restore my unsaved edits");
  assert.equal(f.dom.window.document.querySelector<HTMLTextAreaElement>("label textarea")!.value, "My original unsaved brief");
  f.view.dispose(); f.dom.window.close();
});
