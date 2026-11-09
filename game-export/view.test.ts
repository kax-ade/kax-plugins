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
test("slim selection reaches native review, reports actual savings and changing it invalidates captured consent", async () => {
  const calls: { method: string; params?: unknown }[]=[];
  const f=mount(async (method,params)=>{calls.push({method,params});return {ok:true,value:{review:{...review,slim:true,capturedBytes:2000,rawBytes:1000,optimizations:[{path:"model.glb",beforeBytes:1000,afterBytes:500,reason:"Pictures reduced"}],warnings:["Opaque packs retain media."]}}};});
  const slim=f.dom.window.document.querySelector<HTMLInputElement>('input[name=slim]');assert.ok(slim,"slim choice must be offered");
  assert.equal(slim.checked,false);slim.checked=true;slim.dispatchEvent(new f.dom.window.Event("change"));
  f.button("review").click();await tick();assert.deepEqual(calls[0],{method:"export.review",params:{directory:"dist",slim:true}});
  assert.match(f.dom.window.document.body.textContent!,/Captured: 2,000 bytes/);assert.match(f.dom.window.document.body.textContent!,/1,000 bytes saved/);
  assert.match(f.dom.window.document.body.textContent!,/model.glb.*1,000.*500/);assert.match(f.dom.window.document.body.textContent!,/Opaque packs retain media/);
  f.ack.checked=true;f.ack.dispatchEvent(new f.dom.window.Event("change"));assert.equal(f.button("save").disabled,false);
  slim.checked=false;slim.dispatchEvent(new f.dom.window.Event("change"));assert.equal(f.button("save").disabled,true);assert.equal(calls.at(-1)?.method,"export.release");
  f.view.dispose();
});

test("transformed unslimmed files are never labelled unchanged and net runtime growth is disclosed", async () => {
  for (const slim of [false,true]) {
    const f=mount(async()=>({ok:true,value:{review:{...review,slim,capturedBytes:10,rawBytes:25,included:[{path:"index.html",bytes:10,reason:"HTML with reviewed declarative touch controls"},{path:"cadre-touch-controls.js",bytes:15,reason:"Generated declarative keyboard-to-touch runtime"}]}}}));
    f.button("review").click();await tick();
    assert.ok(f.dom.window.document.querySelector('ul[aria-label="Included files"]'));
    assert.equal(f.dom.window.document.querySelector('ul[aria-label="Included unchanged"]'),null);
    assert.match(f.dom.window.document.body.textContent!,/Generated declarative keyboard-to-touch runtime/);
    assert.match(f.dom.window.document.body.textContent!,/except declarative touch adaptation/);
    assert.doesNotMatch(f.dom.window.document.body.textContent!,/Without slimming, runtime files are preserved unchanged/);
    if(slim) assert.match(f.dom.window.document.body.textContent!,/15 bytes added/);
    f.view.dispose();f.dom.window.close();
  }
});
