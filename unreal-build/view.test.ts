import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { POLL_ACTIVE_MS, POLL_IDLE_MS, UnrealBuildView, type StatusValue } from "./view.js";

const ok = (value: unknown) => ({ ok: true, value });
const refuse = (code: string, message: string) => ({ ok: false, error: { code, message } });
const tick = () => new Promise((resolve) => setTimeout(resolve, 0));

function setup(t: { after: (fn: () => void) => void }, handlers: Record<string, (params: Record<string, unknown>) => unknown>) {
  const dom = new JSDOM("<!doctype html><html><body></body></html>");
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  const timers: number[] = [];
  const win = dom.window as unknown as Window & typeof globalThis;
  // Record the polling delays instead of waiting for them.
  win.setTimeout = ((fn: () => void, ms: number) => { timers.push(ms); return timers.length; }) as typeof setTimeout;
  win.clearTimeout = (() => {}) as typeof clearTimeout;
  const bridge = {
    async call(method: string, params: Record<string, unknown> = {}) {
      calls.push({ method, params });
      assert.equal(Object.hasOwn(params, "workspace"), false, "a frame never names the workspace");
      const handler = handlers[method];
      assert.ok(handler, `unexpected ${method}`);
      return handler(params);
    },
  };
  const view = new UnrealBuildView(dom.window.document.body, bridge, "en");
  t.after(() => { view.dispose(); dom.window.close(); });
  const $ = (selector: string) => dom.window.document.querySelector(selector) as HTMLElement | null;
  return { view, calls, timers, $ };
}

const running: StatusValue = {
  run: { id: "run-a1b2c3-11112222", kind: "build", label: "Build GameEditor Win64 Development", state: "running", elapsedSeconds: 75 },
  errors: 2, warnings: 1,
  progress: { done: 3, total: 10, action: "Compile [x64] Actor.cpp" },
};

test("a running build: state, progress, counts, its first errors, and a fast poll", async (t) => {
  const { view, timers, $, calls } = setup(t, {
    status: () => ok({ projectId: "Game/Game.uproject" }),
    "run.status": () => ok(running),
    "run.errors": () => ok({ diagnostics: [{ severity: "error", kind: "compile", relativeFile: "Game/Source/Game/A.cpp", line: 10, column: 17, code: "C2065", message: "'X': undeclared identifier", count: 3 }] }),
  });
  await view.refresh();
  assert.equal($(".ue-state")?.textContent, "running");
  assert.equal($(".ue-progress")?.getAttribute("aria-valuenow"), "3");
  assert.match($(".ue-run")?.textContent ?? "", /\[3\/10\] Compile \[x64\] Actor\.cpp/);
  assert.match($(".ue-run")?.textContent ?? "", /1m 15s/);
  assert.equal($(".ue-diag-where")?.textContent, "Game/A.cpp:10:17 C2065");
  assert.equal($(".ue-diag-where")?.title, "Game/Source/Game/A.cpp");
  assert.match($(".ue-diag-msg")?.textContent ?? "", /undeclared identifier \(×3\)/);
  assert.match($(".ue-build")?.textContent ?? "", /1 more/);
  assert.equal(($("[data-action=build]") as HTMLButtonElement).disabled, true, "no second build while one runs");
  assert.ok($("[data-action=cancel]"));
  assert.equal(timers.at(-1), POLL_ACTIVE_MS);
  assert.deepEqual(calls.find((c) => c.method === "run.status")?.params, { projectId: "Game/Game.uproject", tail: 0 });
});

test("a finished build polls slowly and offers to build again", async (t) => {
  const { view, timers, $ } = setup(t, {
    status: () => ok({ projectId: "Game/Game.uproject" }),
    "run.status": () => ok({ ...running, run: { ...running.run, state: "failed" }, errors: 0, result: { outcome: "Failed", reason: "RulesError" } }),
  });
  await view.refresh();
  assert.equal($(".ue-state")?.dataset.state, "failed");
  assert.equal($(".ue-progress"), null);
  assert.match($(".ue-run")?.textContent ?? "", /RulesError/);
  assert.equal(($("[data-action=build]") as HTMLButtonElement).disabled, false);
  assert.equal($("[data-action=cancel]"), null);
  assert.equal(timers.at(-1), POLL_IDLE_MS);
});

test("no runs yet, and the build button starts one for this project", async (t) => {
  let started = false;
  const { view, $, calls } = setup(t, {
    status: () => ok({ projectId: "Game/Game.uproject" }),
    "run.status": () => (started ? ok(running) : refuse("NO_RUNS", "none")),
    "build.start": () => { started = true; return ok({ run: running.run }); },
    "run.errors": () => ok({ diagnostics: [] }),
  });
  await view.refresh();
  assert.match($(".ue-build")?.textContent ?? "", /No build has run here yet/);
  $("[data-action=build]")?.click();
  for (let i = 0; i < 5; i += 1) await tick();
  assert.deepEqual(calls.find((c) => c.method === "build.start")?.params, { projectId: "Game/Game.uproject" });
  assert.equal($(".ue-state")?.textContent, "running");
});

test("a refused action is shown, not swallowed; cancel names the run", async (t) => {
  const { view, $, calls } = setup(t, {
    status: () => ok({ projectId: "Game/Game.uproject" }),
    "run.status": () => ok(running),
    "run.errors": () => ok({ diagnostics: [] }),
    "run.cancel": () => refuse("FORBIDDEN", "Cancelling a run needs write access to this workspace."),
  });
  await view.refresh();
  $("[data-action=cancel]")?.click();
  for (let i = 0; i < 5; i += 1) await tick();
  assert.deepEqual(calls.find((c) => c.method === "run.cancel")?.params, { runId: running.run.id });
  assert.match($(".ue-build")?.textContent ?? "", /needs write access/);
});

test("Chinese strings follow the host's locale", async (t) => {
  const { view, $ } = setup(t, { status: () => ok({ projectId: "G.uproject" }), "run.status": () => refuse("NO_RUNS", "none") });
  view.setLocale("zh-CN");
  await view.refresh();
  assert.match($(".ue-build")?.textContent ?? "", /还没有运行过构建/);
});


test("an active run shows sleep-prevention failure without changing the build's outcome", async t => {
  const { view, $, calls } = setup(t, {
    status: () => ok({projectId:"Game/Game.uproject"}),
    "run.status": () => ok({...running,errors:0,run:{...running.run,sleepPrevention:{state:"unavailable",warning:"Sleep prevention is unavailable. Work continues; this machine may sleep."}}}),
  });
  await view.refresh();
  assert.match($("[data-sleep-prevention]")?.textContent??"",/machine may sleep/);
  assert.equal($(".ue-state")?.textContent,"running");
  assert.equal(calls.some(call=>call.method==="build.start"),false);
});
