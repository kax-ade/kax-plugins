import { test } from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { BuildView } from "./view.js";
import { BUILTIN, emptyLibrary, type Library } from "./model.js";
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
