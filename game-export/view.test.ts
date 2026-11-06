import { test } from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { ExportView } from "./view.js";
const review = { id: "a", directory: "dist", rawBytes: 25, zipBytes: 125, sha256: "digest", included: [{ path: "index.html", bytes: 25, reason: "Included unchanged" }], excluded: [{ path: "references", bytes: null, reason: "contents not inspected" }, { path: "<script>bad()</script>", bytes: null, reason: "Hidden" }] };
const tick = () => new Promise(resolve => setTimeout(resolve, 0));
function mount(call: (method: string, params?: unknown) => Promise<unknown>) {
  const dom = new JSDOM("<body></body>");
  Object.assign(globalThis, { document: dom.window.document });
  const view = new ExportView(dom.window.document.body, { call });
  return { dom, view, button: (action: string) => dom.window.document.querySelector<HTMLButtonElement>(`[data-action=${action}]`)!, ack: dom.window.document.querySelector<HTMLInputElement>("input[name=acknowledge]")! };
}
test("reviews held-back names safely and requires explicit review acknowledgement before saving", async () => {
  const calls: string[] = [];
  const f = mount(async method => { calls.push(method); return { ok: true, value: method === "export.review" ? { review } : { saved: false } }; });
  f.button("review").click(); await tick();
  assert.match(f.dom.window.document.body.textContent!, /125 bytes/);
  assert.match(f.dom.window.document.body.textContent!, /size not inspected/);
  assert.equal(f.dom.window.document.querySelectorAll("script").length, 0);
  assert.equal(f.button("save").disabled, true);
  f.ack.checked = true; f.ack.dispatchEvent(new f.dom.window.Event("change"));
  f.button("save").click(); await tick();
  assert.match(f.dom.window.document.querySelector("[role=status]")!.textContent!, /Save cancelled/);
  assert.deepEqual(calls, ["export.review", "export.save"]);
  const input = f.dom.window.document.querySelector<HTMLInputElement>("input[name=directory]")!;
  input.value = "other"; input.dispatchEvent(new f.dom.window.Event("input"));
  assert.equal(f.button("save").disabled, true);assert.equal(calls.at(-1), "export.release");
  f.view.dispose();
});
test("names daemon refusal and releases a capture returned after the view closes", async () => {
  let resolve!: (value: unknown) => void;
  const calls: string[] = [];
  const f = mount(async method => { calls.push(method); if (method === "export.review") return new Promise(r => { resolve = r; }); return { ok: true, value: {} }; });
  f.button("review").click();f.view.dispose();resolve({ ok: true, value: { review } }); await tick();
  assert.deepEqual(calls, ["export.review", "export.release"]);
  const failed = mount(async () => ({ ok: false, error: { message: "Missing index.html" } }));
  failed.button("review").click();await tick();assert.match(failed.dom.window.document.body.textContent!, /Missing index.html/);assert.equal(failed.button("save").disabled, true);failed.view.dispose();
});
test("decodes the real binary host reply and keeps browser download confirmation honest", async () => {
  const f = mount(async method => ({ encoding: "json", bytes: new TextEncoder().encode(JSON.stringify({ ok: true, value: method === "export.review" ? { review } : { saved: true, confirmed: false } })).buffer }));
  f.button("review").click();await tick();assert.match(f.dom.window.document.body.textContent!, /125 bytes/);
  f.ack.checked = true;f.ack.dispatchEvent(new f.dom.window.Event("change"));f.button("save").click();await tick();
  assert.match(f.dom.window.document.querySelector("[role=status]")!.textContent!, /cannot confirm/);f.view.dispose();
});
