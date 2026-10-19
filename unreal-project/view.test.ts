import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { UnrealProjectView, type ProjectSummary } from "./view.js";

const ok = (value: unknown) => ({ ok: true, value });
const summary = (name: string): ProjectSummary => ({
  project: { id: `${name}/${name}.uproject`, name, engineAssociation: "5.7" },
  engine: { version: "5.7.4", via: "EngineAssociation 5.7" },
  targets: [{ name, type: "Game" }, { name: `${name}Editor`, type: "Editor" }],
  modules: [{ name, owner: "project" }],
  plugins: { project: ["Tools"], enabled: ["EnhancedInput", "Missing"], disabled: [], missing: ["Missing"] },
});

function setup(t: { after: (fn: () => void) => void }, handlers: Record<string, (params: Record<string, unknown>) => unknown>) {
  const dom = new JSDOM("<!doctype html><html><body></body></html>");
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  const bridge = {
    async call(method: string, params: Record<string, unknown> = {}) {
      calls.push({ method, params });
      return handlers[method](params);
    },
  };
  const view = new UnrealProjectView(dom.window.document.body, bridge, "en");
  t.after(() => { view.dispose(); dom.window.close(); });
  return { view, calls, doc: dom.window.document };
}

test("one project: its engine, targets, modules, and a plugin that would break the build", async (t) => {
  const { view, doc } = setup(t, {
    "project.list": () => ok({ projects: [{ id: "Game/Game.uproject", name: "Game" }] }),
    "project.summary": () => ok(summary("Game")),
  });
  await view.refresh();
  const text = doc.body.textContent ?? "";
  assert.match(text, /5\.7\.4 · EngineAssociation 5\.7/);
  assert.match(text, /Game \(Game\), GameEditor \(Editor\)/);
  assert.match(text, /1 in project · 2 enabled/);
  assert.match(doc.querySelector(".ue-error")?.textContent ?? "", /Enabled but not installed: Missing/);
  assert.equal(doc.querySelector("select"), null);
});

test("several projects: a picker, and choosing one reads that one", async (t) => {
  const { view, doc, calls } = setup(t, {
    "project.list": () => ok({ projects: [{ id: "A/A.uproject", name: "A" }, { id: "B/B.uproject", name: "B" }] }),
    "project.summary": (params) => ok(summary(String(params.projectId).split("/")[0])),
  });
  await view.refresh();
  const select = doc.querySelector("select") as HTMLSelectElement;
  assert.equal(select.options.length, 2);
  select.value = "B/B.uproject";
  select.dispatchEvent(new doc.defaultView!.Event("change"));
  await new Promise((r) => setTimeout(r, 0));
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(calls.filter((c) => c.method === "project.summary").map((c) => c.params.projectId), ["A/A.uproject", "B/B.uproject"]);
});

test("no project, and a refusal, are each said plainly", async (t) => {
  const empty = setup(t, { "project.list": () => ok({ projects: [] }) });
  await empty.view.refresh();
  assert.match(empty.doc.body.textContent ?? "", /No Unreal project/);
  const refused = setup(t, { "project.list": () => ({ ok: false, error: { code: "NO_WORKSPACE", message: "This call has no workspace." } }) });
  await refused.view.refresh();
  assert.match(refused.doc.querySelector(".ue-error")?.textContent ?? "", /This call has no workspace/);
});

test("an engine that is not installed is an error line, not an empty one", async (t) => {
  const { view, doc } = setup(t, {
    "project.list": () => ok({ projects: [{ id: "Game/Game.uproject", name: "Game" }] }),
    "project.summary": () => ok({ ...summary("Game"), engine: { error: "Game is associated with engine \"5.9\", which is not installed here." } }),
  });
  await view.refresh();
  assert.match(doc.querySelector(".ue-row.ue-error")?.textContent ?? "", /not installed here/);
});
