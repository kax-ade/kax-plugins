import { test } from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { LibraryView, type LibraryBridge } from "./view.js";
import type { Library, Review } from "./model.js";
function fixture() {
  const dom = new JSDOM("<!doctype html><body></body>"); Object.assign(globalThis, { document: dom.window.document, HTMLElement: dom.window.HTMLElement });
  const calls: { method: string; input: unknown }[] = [];
  const library: Library = { revision: 1, defaultDirectory: "/games", games: [{ id: "one", path: "/games/rain", title: "Rain garden", engine: "godot", pinned: true, unlisted: false }] };
  const review: Review = { token: "review", kind: "open", path: "/games/rain", title: "Rain garden", engine: "godot", writes: [], inspection: { path: "/games/rain", registrationRoot: "/games", vcs: "git", candidates: [{ path: "/games/rain", engine: "godot", markers: ["project.godot"] }], nestedRepositories: ["/games/rain/vendor"], configurationPaths: ["/games/.claude"], incomplete: true, warnings: [] } };
  const bridge: LibraryBridge = { connect: async () => {}, call: async (method, input) => { calls.push({ method, input }); return { ok: true, value: method === "gameLibrary.preview" ? review : library }; }, callBinary: async () => ({ ok: true, value: library }) };
  const view = new LibraryView(dom.window.document.body, bridge); return { dom, calls, view, library };
}
const settle = () => new Promise(resolve => setTimeout(resolve, 0));
test("display title drafts survive unrelated renders until explicitly discarded", async () => {
  const f = fixture(); await f.view.start();
  const field = () => [...f.dom.window.document.querySelectorAll("label")].find(label => label.textContent?.startsWith("Display title"))!.querySelector("input")!;
  field().value = "Unsaved local label"; field().dispatchEvent(new f.dom.window.Event("input"));
  button(f.dom, "Reload library").click(); await settle();
  assert.equal(field().value, "Unsaved local label");
  button(f.dom, "Discard display title draft").click(); await settle();
  assert.equal(field().value, "Rain garden"); f.view.dispose();
});
function button(dom: JSDOM, text: string): HTMLButtonElement { const button = [...dom.window.document.querySelectorAll("button")].find(button => button.textContent === text); assert.ok(button, text); return button as HTMLButtonElement; }
test("library exposes starters, default directory, search and non-destructive management", async () => { const f = fixture(); await f.view.start(); const body = f.dom.window.document.body; assert.match(body.textContent!, /Godot 4 · 2D/); assert.match(body.textContent!, /Web · 3D WebGL/); assert.match(body.textContent!, /Games directory: \/games/); assert.match(body.textContent!, /Files and chat history are retained/); assert.equal(body.querySelectorAll('input[type="search"]').length, 1); f.view.dispose(); });
test("opening chat displays exact roots, nested repositories and explicit unchecked trust", async () => { const f = fixture(); await f.view.start(); button(f.dom, "Open chat").click(); await settle(); const body = f.dom.window.document.body; assert.match(body.textContent!, /Game \/ build root/); assert.match(body.textContent!, /Registered repository root/); assert.match(body.textContent!, /\/games\/rain\/vendor/); assert.match(body.textContent!, /scan is incomplete/); assert.match(body.textContent!, /\/games\/\.claude/); assert.equal(button(f.dom, "Prepare game chat").disabled, true); assert.equal(f.calls.some(call => call.method === "gameLibrary.confirm"), false); f.view.dispose(); });
test("trust is sent only after explicit selection and preparation", async () => { const f = fixture(); await f.view.start(); button(f.dom, "Open chat").click(); await settle(); const checkbox = f.dom.window.document.querySelector<HTMLInputElement>('input[type="checkbox"]')!; checkbox.checked = true; checkbox.dispatchEvent(new f.dom.window.Event("change")); button(f.dom, "Prepare game chat").click(); await settle(); assert.deepEqual(f.calls.find(call => call.method === "gameLibrary.confirm")?.input, { token: "review", trust: true, revision: 1 }); f.view.dispose(); });

test("dismissing a recovery notice names its exact operation and keeps file retention explicit", async () => { const f = fixture(); f.library.operation = { id: "failed-operation", path: "/games/partial", status: "failed" }; await f.view.start(); assert.match(f.dom.window.document.body.textContent!, /\/games\/partial/); button(f.dom, "Dismiss notice and keep files").click(); await settle(); assert.deepEqual(f.calls.find(call => call.method === "gameLibrary.recovery.dismiss")?.input, { revision: 1, operationId: "failed-operation", path: "/games/partial" }); f.view.dispose(); });

test("move controls follow visible pin groups and send the current search", async () => {
  const f = fixture();
  f.library.games = [
    { id: "a", title: "Match A", path: "/a", engine: "web", pinned: true, unlisted: false },
    { id: "b", title: "Other", path: "/b", engine: "web", pinned: false, unlisted: false },
    { id: "c", title: "Match C", path: "/c", engine: "web", pinned: true, unlisted: false },
  ];
  await f.view.start();
  const search = f.dom.window.document.querySelector<HTMLInputElement>('input[type="search"]')!;
  search.value = "Match"; search.dispatchEvent(new f.dom.window.Event("input"));
  const cards = [...f.dom.window.document.querySelectorAll("article")];
  assert.equal(cards.length, 2);
  const control = (index: number, label: string) => [...cards[index]!.querySelectorAll("button")].find(button => button.textContent === label)!;
  assert.equal(control(0, "Move earlier").disabled, true);
  assert.equal(control(1, "Move later").disabled, true);
  control(1, "Move earlier").click(); await settle();
  assert.deepEqual(f.calls.find(call => call.method === "gameLibrary.edit")?.input, { revision: 1, id: "c", action: "up", query: "Match" });
  f.view.dispose();
});
