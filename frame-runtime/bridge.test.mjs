// The frame half of the host → frame theme and locale contract: `init` carries `tokens`, and the host
// pushes `cadre-plugin-bridge.tokens` / `cadre-plugin-bridge.locale.changed` on the port `init`
// handed over (gear-cadre `packages/client/src/workbench/pluginBridge.ts`, `PluginBridgeTokens` and
// `PluginBridgeLocale`). A real `MessageChannel` carries the pushes, because the port is the only
// path a push takes; `window` is the smallest stand-in `connect` reads (a listener and `parent`).
import { test } from "node:test";
import assert from "node:assert/strict";
import { MessageChannel } from "node:worker_threads";

const IDENTITY = { pluginId: "cadre.example", contributionId: "cadre.example.editor", instanceId: "instance-1", machineId: "machine-1" };
const TOKENS = {
  mode: "dark",
  colors: { background: "#0e0e12", foreground: "#ededf3", card: "#16161c", border: "#26262f", "color-ok": "#4fc07f" },
  shape: { radius: "7px", "control-h": "2.25rem" },
  fonts: { "font-body": "Inter, sans-serif" },
  type: { sm: { size: "0.875rem", lineHeight: "1.25rem" } },
  ringStyle: "solid",
};

const tick = () => new Promise((resolve) => setTimeout(resolve, 20));

test("native panel actions use the granted port and can be unsubscribed", async (t) => {
  const { bridge, host } = await connected(t);
  const seen = [];
  const unsubscribe = bridge.onPanelAction((id) => seen.push(id));
  host.postMessage({ type: "cadre-plugin-bridge.panel.action", id: "refresh" });
  await tick();
  assert.deepEqual(seen, ["refresh"]);
  unsubscribe();
  host.postMessage({ type: "cadre-plugin-bridge.panel.action", id: "commit:abc" });
  await tick();
  assert.deepEqual(seen, ["refresh"]);
});

function fakeWindow() {
  const listeners = new Map();
  const win = {
    addEventListener(type, fn) { if (!listeners.has(type)) listeners.set(type, new Set()); listeners.get(type).add(fn); },
    removeEventListener(type, fn) { listeners.get(type)?.delete(fn); },
    emit(type, event) { for (const fn of [...(listeners.get(type) ?? [])]) fn(event); },
    count(type) { return listeners.get(type)?.size ?? 0; },
  };
  win.parent = win;
  return win;
}

/** A connected bridge, the host's end of its port, and what the host saw come back down it. */
async function connected(t, init = {}) {
  const win = fakeWindow();
  globalThis.window = win;
  const { CadreBridge } = await import("./index.ts");
  const bridge = new CadreBridge({ label: "Example", callTimeoutMs: 1000 });
  const { port1: frame, port2: host } = new MessageChannel();
  const sent = [];
  host.on("message", (data) => sent.push(data));
  const ready = bridge.connect();
  win.emit("message", { source: win, data: { type: "cadre-plugin-bridge.init", ...IDENTITY, ...init }, ports: [frame] });
  await ready;
  t.after(() => { bridge.dispose(); host.close(); delete globalThis.window; });
  return { bridge, host, sent, win };
}

/** The slice of an element `applyFrameTokens` writes to: inline custom properties and `classList`. */
function fakeRoot() {
  const props = new Map();
  const classes = new Set();
  return {
    props, classes,
    style: {
      setProperty(name, value) { props.set(name, value); },
      removeProperty(name) { props.delete(name); },
      getPropertyValue(name) { return props.get(name) ?? ""; },
    },
    classList: { toggle(name, on) { if (on) classes.add(name); else classes.delete(name); return on; } },
  };
}

test("init carries the host's tokens and locale, and both are readable once connected", async (t) => {
  const { bridge } = await connected(t, { locale: "zh-CN", tokens: TOKENS });
  assert.deepEqual(bridge.tokens, TOKENS);
  assert.equal(bridge.locale, "zh-CN");
});

test("a host that predates the contract sends no tokens, and the frame sees none", async (t) => {
  const { bridge } = await connected(t, { locale: "en" });
  assert.equal(bridge.tokens, undefined);
  assert.equal(bridge.locale, "en");
});

test("a theme push on the granted port reaches onTokens and replaces the getter's value", async (t) => {
  const { bridge, host, win } = await connected(t, { tokens: TOKENS });
  const seen = [];
  bridge.onTokens((tokens) => seen.push({ tokens, getter: bridge.tokens }));
  const light = { ...TOKENS, mode: "light", colors: { ...TOKENS.colors, background: "#ffffff" } };
  host.postMessage({ type: "cadre-plugin-bridge.tokens", tokens: light });
  await tick();
  assert.equal(seen.length, 1);
  assert.deepEqual(seen[0].tokens, light);
  assert.deepEqual(seen[0].getter, light, "the getter has moved before a listener runs");
  assert.deepEqual(bridge.tokens, light);
  assert.equal(win.count("message"), 0, "the push rode the port: nothing is listening for another init");
});

test("a locale push reaches onLocale and the getter, so a pane need not be reopened", async (t) => {
  const { bridge, host } = await connected(t, { locale: "en" });
  const seen = [];
  bridge.onLocale((locale) => seen.push([locale, bridge.locale]));
  host.postMessage({ type: "cadre-plugin-bridge.locale.changed", locale: "zh-CN" });
  await tick();
  assert.deepEqual(seen, [["zh-CN", "zh-CN"]]);
  assert.equal(bridge.locale, "zh-CN");
});

test("unsubscribing stops delivery, and one throwing listener does not starve the next", async (t) => {
  const { bridge, host } = await connected(t, { locale: "en" });
  const seen = [];
  const original = console.error;
  console.error = () => {};
  t.after(() => { console.error = original; });
  bridge.onLocale(() => { throw new Error("listener bug"); });
  const stop = bridge.onLocale((locale) => seen.push(locale));
  host.postMessage({ type: "cadre-plugin-bridge.locale.changed", locale: "zh-CN" });
  await tick();
  stop();
  host.postMessage({ type: "cadre-plugin-bridge.locale.changed", locale: "en" });
  await tick();
  assert.deepEqual(seen, ["zh-CN"]);
  assert.equal(bridge.locale, "en", "the getter still follows the host after the listener left");
});

test("a malformed push is dropped and cannot settle a pending call", async (t) => {
  const { bridge, host, sent } = await connected(t, { locale: "en", tokens: TOKENS });
  const answer = bridge.call("echo", { x: 1 });
  await tick();
  const nonce = sent[0].nonce;
  // A push shape carrying the pending call's nonce must still be read as a push, never as its reply.
  host.postMessage({ type: "cadre-plugin-bridge.tokens", nonce, tokens: { mode: "sepia" } });
  host.postMessage({ type: "cadre-plugin-bridge.locale.changed", nonce, locale: "" });
  await tick();
  assert.deepEqual(bridge.tokens, TOKENS);
  assert.equal(bridge.locale, "en");
  host.postMessage({ type: "cadre-plugin-bridge.result", nonce, ...IDENTITY, result: "the real reply" });
  assert.equal(await answer, "the real reply");
});

test("a call envelope carries the identity, not the palette or the locale", async (t) => {
  const { bridge, host, sent } = await connected(t, { locale: "zh-CN", tokens: TOKENS, futureInitField: { big: "x".repeat(1000) } });
  const answer = bridge.call("ping");
  await tick();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].type, "cadre-plugin-bridge.call");
  for (const [key, value] of Object.entries(IDENTITY)) assert.equal(sent[0][key], value, key);
  for (const key of ["tokens", "locale", "futureInitField"]) assert.equal(key in sent[0], false, `${key} rode along on a call`);
  assert.deepEqual(bridge.identity, IDENTITY);
  host.postMessage({ type: "cadre-plugin-bridge.result", nonce: sent[0].nonce, ...IDENTITY, result: null });
  await answer;
});

test("connect called twice shares one handshake", async () => {
  const win = fakeWindow();
  globalThis.window = win;
  try {
    const { CadreBridge } = await import("./index.ts");
    const bridge = new CadreBridge({ label: "Example" });
    const first = bridge.connect(), second = bridge.connect();
    assert.equal(first, second);
    assert.equal(win.count("message"), 1, "one listener for the init, not one per caller");
    const { port1, port2 } = new MessageChannel();
    win.emit("message", { source: win, data: { type: "cadre-plugin-bridge.init", ...IDENTITY }, ports: [port1] });
    await Promise.all([first, second]);
    assert.equal(win.count("message"), 0);
    bridge.dispose(); port2.close();
  } finally { delete globalThis.window; }
});

test("a bridge disposed before the host answers is not brought back by a late init", async () => {
  const win = fakeWindow();
  globalThis.window = win;
  try {
    const { CadreBridge } = await import("./index.ts");
    const bridge = new CadreBridge({ label: "Example" });
    void bridge.connect();
    bridge.dispose();
    assert.equal(win.count("message"), 0, "dispose takes back the init listener");
    const { port1, port2 } = new MessageChannel();
    win.emit("message", { source: win, data: { type: "cadre-plugin-bridge.init", ...IDENTITY, tokens: TOKENS }, ports: [port1] });
    assert.equal(bridge.identity, undefined);
    assert.equal(bridge.tokens, undefined);
    assert.equal(win.count("pagehide"), 0);
    await assert.rejects(bridge.call("ping"), /unavailable/);
    port1.close(); port2.close();
  } finally { delete globalThis.window; }
});

test("applyFrameTokens writes the tokens as the host's custom properties and keys the mode", async () => {
  const { applyFrameTokens } = await import("./index.ts");
  const root = fakeRoot();
  applyFrameTokens(TOKENS, root);
  assert.equal(root.props.get("--background"), "#0e0e12");
  assert.equal(root.props.get("--color-ok"), "#4fc07f");
  assert.equal(root.props.get("--radius"), "7px");
  assert.equal(root.props.get("--control-h"), "2.25rem");
  assert.equal(root.props.get("--font-body"), "Inter, sans-serif");
  assert.equal(root.props.get("--text-sm"), "0.875rem");
  assert.equal(root.props.get("--text-sm--line-height"), "1.25rem", "Tailwind v4's name for a step's line height");
  assert.equal(root.props.get("--ring-style"), "solid");
  assert.equal(root.props.get("color-scheme"), "dark");
  assert.equal(root.classes.has("dark"), true);
});

test("applyFrameTokens takes back a token the next theme drops, and refuses a name the host cannot send", async () => {
  const { applyFrameTokens } = await import("./index.ts");
  const root = fakeRoot();
  applyFrameTokens(TOKENS, root);
  applyFrameTokens({ mode: "light", colors: { background: "#ffffff", "x; color: red": "1", "--double": "2", Upper: "3" } }, root);
  assert.equal(root.props.get("--background"), "#ffffff");
  assert.equal(root.props.has("--card"), false, "a dropped token falls back to the stylesheet, not the old theme");
  assert.equal(root.props.has("--radius"), false);
  assert.equal(root.props.get("color-scheme"), "light");
  assert.equal(root.classes.has("dark"), false);
  assert.deepEqual([...root.props.keys()].filter((name) => !/^--[a-z0-9]+(?:-[a-z0-9]+)*$/.test(name) && name !== "color-scheme"), []);
});

test("applyFrameTokens reads names only off plain objects", async () => {
  const { applyFrameTokens } = await import("./index.ts");
  const root = fakeRoot();
  applyFrameTokens({ mode: "light", colors: "abc", shape: ["7px"], type: "sm", fonts: { "font-body": "Inter" } }, root);
  assert.deepEqual([...root.props.keys()].sort(), ["--font-body", "color-scheme"]);
});

test("followHostTheme paints the init tokens, then every push, until unsubscribed", async (t) => {
  const { bridge, host } = await connected(t, { tokens: TOKENS });
  const { followHostTheme } = await import("./index.ts");
  const root = fakeRoot();
  const stop = followHostTheme(bridge, root);
  assert.equal(root.props.get("--background"), "#0e0e12");
  host.postMessage({ type: "cadre-plugin-bridge.tokens", tokens: { ...TOKENS, mode: "light", colors: { background: "#fafafa" } } });
  await tick();
  assert.equal(root.props.get("--background"), "#fafafa");
  assert.equal(root.classes.has("dark"), false);
  stop();
  host.postMessage({ type: "cadre-plugin-bridge.tokens", tokens: { ...TOKENS, colors: { background: "#000000" } } });
  await tick();
  assert.equal(root.props.get("--background"), "#fafafa");
});

test("followHostTheme leaves the frame's own styling alone when the host sends no tokens", async (t) => {
  const { bridge } = await connected(t, { locale: "en" });
  const { followHostTheme } = await import("./index.ts");
  const root = fakeRoot();
  followHostTheme(bridge, root)();
  assert.equal(root.props.size, 0);
  assert.equal(root.classes.size, 0);
});
