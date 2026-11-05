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
  const view = new LibraryView(dom.window.document.body, bridge); return { dom, calls, view };
}
const settle = () => new Promise(resolve => setTimeout(resolve, 0));
function button(dom: JSDOM, text: string): HTMLButtonElement { const button = [...dom.window.document.querySelectorAll("button")].find(button => button.textContent === text); assert.ok(button, text); return button as HTMLButtonElement; }
test("library exposes starters, default directory, search and non-destructive management", async () => { const f = fixture(); await f.view.start(); const body = f.dom.window.document.body; assert.match(body.textContent!, /Godot 4 · 2D/); assert.match(body.textContent!, /Web · 3D WebGL/); assert.match(body.textContent!, /Games directory: \/games/); assert.match(body.textContent!, /Files and chat history are retained/); assert.equal(body.querySelectorAll('input[type="search"]').length, 1); f.view.dispose(); });
test("opening chat displays exact roots, nested repositories and explicit unchecked trust", async () => { const f = fixture(); await f.view.start(); button(f.dom, "Open chat").click(); await settle(); const body = f.dom.window.document.body; assert.match(body.textContent!, /Game \/ build root/); assert.match(body.textContent!, /Registered repository root/); assert.match(body.textContent!, /\/games\/rain\/vendor/); assert.match(body.textContent!, /scan is incomplete/); assert.match(body.textContent!, /\/games\/\.claude/); assert.equal(button(f.dom, "Prepare game chat").disabled, true); assert.equal(f.calls.some(call => call.method === "gameLibrary.confirm"), false); f.view.dispose(); });
test("trust is sent only after explicit selection and preparation", async () => { const f = fixture(); await f.view.start(); button(f.dom, "Open chat").click(); await settle(); const checkbox = f.dom.window.document.querySelector<HTMLInputElement>('input[type="checkbox"]')!; checkbox.checked = true; checkbox.dispatchEvent(new f.dom.window.Event("change")); button(f.dom, "Prepare game chat").click(); await settle(); assert.deepEqual(f.calls.find(call => call.method === "gameLibrary.confirm")?.input, { token: "review", trust: true, revision: 1 }); f.view.dispose(); });
