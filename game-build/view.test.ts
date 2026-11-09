import { test } from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { BuildView } from "./view.js";
import { BUILTIN, emptyLibrary, type Library } from "./model.js";
function editorFixture() {
  const dom = new JSDOM("<!doctype html><body></body>");
  Object.assign(globalThis, { document: dom.window.document, HTMLTextAreaElement: dom.window.HTMLTextAreaElement });
  const library = emptyLibrary();
  library.entries.push({ id: "lesson", kind: "lesson", title: "Saved lesson", body: "Saved content", enabled: true },
    { id: "flow", kind: "flow", title: "Saved flow", body: "Flow instructions", enabled: true, category: "build", focuses: { "puzzle\nhard": "First line\nSecond | line" } });
  let saved: unknown;
  const calls: string[] = [];
  const view = new BuildView(dom.window.document.body, { connect: async () => {}, call: async method => { calls.push(method); return { ok: true, value: method === "build.load" ? { library: structuredClone(library) } : method === "build.packaged" ? [] : structuredClone(library) }; },
    callBinary: async (_method, bytes) => { saved = JSON.parse(new TextDecoder().decode(bytes)); return { ok: true, value: structuredClone(library) }; } });
  const click = async (label: string) => {
    const button = [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === label);
    assert.ok(button, label); button.click(); await new Promise(resolve => setTimeout(resolve, 0));
  };
  const field = (label: string) => {
    const wrapper = [...dom.window.document.querySelectorAll("label")].find(node => node.firstChild?.textContent === label);
    assert.ok(wrapper, label); return wrapper.querySelector("input,textarea") as HTMLInputElement | HTMLTextAreaElement;
  };
  const fill = (label: string, value: string) => { const input = field(label); input.value = value; input.dispatchEvent(new dom.window.Event("input")); };
  return { dom, view, click, field, fill, library, saved: () => saved, calls };
}
test("recovered edits of a removed item can be saved as a new item", async () => {
  const f = editorFixture(); await f.view.start(); await f.click("Flows"); await f.click("Saved flow · Enabled");
  f.fill("Instructions", "Recovered flow instructions");
  f.library.entries = f.library.entries.filter(row => row.id !== "flow");
  await f.click("Reload library"); await f.click("Restore my unsaved edits for review"); await f.click("Save item");
  const entry = (f.saved() as { entry: Record<string, unknown> }).entry;
  assert.equal(entry.id, undefined); assert.equal(entry.body, "Recovered flow instructions");
  assert.deepEqual(entry.focuses, { "puzzle\nhard": "First line\nSecond | line" });
  f.view.dispose(); f.dom.window.close();
});
test("deletion confirms inside the frame without blocked native modal dialogs", async () => {
  const f = editorFixture(); await f.view.start(); await f.click("Lessons"); await f.click("Saved lesson · Enabled");
  await f.click("Delete item"); assert.ok(!f.calls.includes("build.remove")); await f.click("Keep item");
  await f.click("Delete item"); await f.click("Confirm item deletion"); assert.equal(f.calls.filter(method => method === "build.remove").length, 1);
  f.view.dispose(); f.dom.window.close();
});
test("switching editors retains an unsaved lesson for explicit recovery", async () => {
  const f = editorFixture(); await f.view.start(); await f.click("Lessons"); await f.click("New lesson");
  f.fill("Title", "My draft"); f.fill("Instructions", "Keep unsaved work"); await f.click("Saved lesson · Enabled");
  await f.click("Restore my unsaved edits for review"); assert.equal(f.field("Instructions").value, "Keep unsaved work");
  f.view.dispose(); f.dom.window.close();
});
test("a second reload cannot overwrite the retained unsaved editor", async () => {
  const f = editorFixture(); await f.view.start(); await f.click("Lessons"); await f.click("Saved lesson · Enabled");
  f.fill("Instructions", "Keep my modified lesson"); await f.click("Reload library"); await f.click("Reload library");
  await f.click("Restore my unsaved edits for review"); assert.equal(f.field("Instructions").value, "Keep my modified lesson");
  f.view.dispose(); f.dom.window.close();
});
test("new skills retain description-only edits when another editor opens", async () => {
  const f = editorFixture(); await f.view.start(); await f.click("Skills"); await f.click("New skill");
  f.fill("When to use", "Keep metadata-only work"); await f.click("New skill");
  await f.click("Restore my unsaved edits for review"); assert.equal(f.field("When to use").value, "Keep metadata-only work");
  f.view.dispose(); f.dom.window.close();
});
test("focus names and multiline instructions round-trip as separate editable values", async () => {
  const f = editorFixture(); await f.view.start(); await f.click("Flows"); await f.click("Saved flow · Enabled");
  assert.equal(f.field("Focus name").value, "puzzle\nhard");
  f.fill("Focus instructions", "First line\nSecond | line\nExtra line"); await f.click("Save item");
  assert.deepEqual((f.saved() as { entry: { focuses: Record<string, string> } }).entry.focuses, { "puzzle\nhard": "First line\nSecond | line\nExtra line" });
  f.view.dispose(); f.dom.window.close();
});
test("the skills browser reads packaged content and routes its real toggle separately from user skills", async () => {
  const dom = new JSDOM("<!doctype html><body></body>");
  Object.assign(globalThis, { document: dom.window.document, HTMLTextAreaElement: dom.window.HTMLTextAreaElement });
  const calls: { method: string; params: unknown }[] = [], library: Library = emptyLibrary();
  const view = new BuildView(dom.window.document.body, { connect: async () => {}, callBinary: async () => ({}), call: async (method, params) => {
    calls.push({ method, params });
    return { ok: true, value: method === "build.load" ? { library, builtin: BUILTIN } : method === "build.packaged.read" ? "READ PACKAGED BODY" : [{ pluginId: "acme.camera", pluginName: "Camera", version: "1.0.0", name: "framing", enabled: true, available: true }] };
  } });
  await view.start();
  const click = async (name: string) => {
    const button = [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === name); assert.ok(button, name); button.click();
    await new Promise(resolve => setTimeout(resolve, 0));
  };
  await click("Skills"); assert.match(dom.window.document.body.textContent!, /frozen instructions only/);
  await click("Read framing"); assert.match(dom.window.document.body.textContent!, /READ PACKAGED BODY/);
  await click("Disable framing for future chats"); assert.ok(calls.some(call => call.method === "build.packaged.toggle" && (call.params as { enabled: boolean }).enabled === false));
  assert.equal(library.entries.length, 0); view.dispose(); dom.window.close();
});
test("every authored skill engine can be selected and forwarded to snapshot preparation", async () => {
  const dom = new JSDOM("<!doctype html><body></body>");
  Object.assign(globalThis, { document: dom.window.document, HTMLTextAreaElement: dom.window.HTMLTextAreaElement });
  const library = emptyLibrary();
  library.entries.push({ id: "custom", kind: "skill", title: "Custom engine", description: "Engine work", body: "Keep this instruction", enabled: true, engines: ["unity", "custom-engine"] });
  let prepared: { engine?: string } | undefined;
  const view = new BuildView(dom.window.document.body, { connect: async () => {}, call: async method => ({ ok: true, value: method === "build.load" ? { library } : "/games/custom" }), callBinary: async (_method, bytes) => {
    prepared = JSON.parse(new TextDecoder().decode(bytes)); return { ok: true, value: library };
  } });
  await view.start();
  const select = [...dom.window.document.querySelectorAll("label")].find(node => node.textContent?.startsWith("Engine for user skills"))!.querySelector("select")!;
  assert.ok([...select.options].some(option => option.value === "custom-engine"));
  assert.ok([...select.options].some(option => option.value === "unity"));
  select.value = "custom-engine"; select.dispatchEvent(new dom.window.Event("change"));
  const click = async (name: string) => { [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === name)!.click(); await new Promise(resolve => setTimeout(resolve, 0)); };
  await click("Choose project");
  const task = [...dom.window.document.querySelectorAll("label")].find(node => node.textContent === "Work request")!.querySelector("textarea")!;
  task.value = "Improve custom input"; task.dispatchEvent(new dom.window.Event("input"));
  await click("Freeze prepared snapshot"); assert.equal(prepared?.engine, "custom-engine");
  view.dispose(); dom.window.close();
});
test("typing a failure enables retrieval and changing it clears the previous results", async () => {
  const dom = new JSDOM("<!doctype html><body></body>");
  Object.assign(globalThis, { document: dom.window.document, HTMLTextAreaElement: dom.window.HTMLTextAreaElement });
  const view = new BuildView(dom.window.document.body, { connect: async () => {}, callBinary: async () => ({}), call: async method => ({ ok: true, value: method === "build.load" ? { library: emptyLibrary() } : [{ id: "recipe", kind: "recipe", title: "Contact", body: "Previous matched technique", enabled: true }] }) });
  await view.start();
  const find = () => [...dom.window.document.querySelectorAll("button")].find(node => node.textContent === "Find recipes")!;
  const defect = () => [...dom.window.document.querySelectorAll("label")].find(node => node.textContent === "Reported defect")!.querySelector("textarea")!;
  const fill = (value: string) => { defect().value = value; defect().dispatchEvent(new dom.window.Event("input")); };
  assert.equal(find().disabled, true); fill("ground contact"); assert.equal(find().disabled, false);
  find().click(); await new Promise(resolve => setTimeout(resolve, 0)); assert.match(dom.window.document.body.textContent!, /Previous matched technique/);
  fill("camera visibility"); assert.doesNotMatch(dom.window.document.body.textContent!, /Previous matched technique/);
  fill(""); assert.equal(find().disabled, true); view.dispose(); dom.window.close();
});
