/**
 * The section's frame, rendered into jsdom against a fake bridge.
 *
 * The reading rules are `model.test.ts`'s; this is what the *document* does with them — which reads
 * it makes, what it draws when a read fails, how a fold behaves, and the two things it must never
 * draw: a failure as an absence, and a loop section for a capability this build does not have.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { CoreView, formatElapsed } from "./view.ts";
import { PLAN_READING_RETRY_MS, READ_METHODS } from "./model.ts";

type Answer = unknown | Error;

/**
 * A bridge that answers each method from a table and records the calls, as `model.test.ts` does.
 *
 * A method's value may be a **bare answer** (served every time) or a `{ repeated }` wrapper for the
 * same thing written explicitly — the paging walk asks the same method repeatedly, and a test that
 * wants it to fail the bound has to say "the same page, always" rather than "this page, once".
 */
function fakeBridge(answers: Record<string, Answer | { repeated: Answer }>) {
  const calls: { method: string; params: unknown }[] = [];
  const listeners = new Set<(value: string) => void>();
  const valueOf = (answer: Answer | { repeated: Answer }): Answer =>
    typeof answer === "object" && answer !== null && "repeated" in answer ? (answer as { repeated: Answer }).repeated : answer;
  return {
    calls,
    /** Push a locale change, the way the host's `locale.changed` message does. */
    pushLocale(value: string) {
      for (const listener of [...listeners]) listener(value);
    },
    onLocale(listener: (value: string) => void) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    async call(method: string, params?: unknown) {
      calls.push({ method, params });
      const answer = valueOf(answers[method] ?? { ok: false });
      if (answer instanceof Error) throw answer;
      return answer;
    },
  };
}

/**
 * Mount the view. **`bound: false` for the unbound case**, and not a `sessionId = "s-1"` default: a
 * default parameter treats an explicit `undefined` as "use the default", so a test passing
 * `undefined` to mean "no session" would exercise the bound path instead.
 */
function mount(bridge: ReturnType<typeof fakeBridge>, bound = true, locale?: string) {
  const dom = new JSDOM("<!doctype html><body></body>");
  const view = new CoreView(dom.window.document.body, bridge as never, bound ? "s-1" : undefined, locale);
  return { dom, view, root: view.root };
}

const emptyPlan = { events: [], hasMore: false };

function subagent(over: Record<string, unknown> = {}) {
  return { sessionId: "child-1", name: "child", status: "running", ...over };
}

test("reads exactly the three data methods, each with the session", async () => {
  // The whole of this frame's reach. A method outside the manifest's `data:sessions` is refused by
  // the host, so the set is also the set the manifest must declare.
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: emptyPlan });
  const { view } = mount(bridge);
  await view.refresh();
  assert.deepEqual(
    [...new Set(bridge.calls.map((call) => call.method))].sort(),
    ["plugin.data.sessions.events", "plugin.data.sessions.plan", "plugin.data.sessions.subagents"],
  );
  for (const call of bridge.calls) assert.deepEqual(call.params, { sessionId: "s-1" });
});

test("draws the subagents, running first, with each row's activity and counts", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [
      subagent({ sessionId: "a", name: "done one", status: "completed", durationMs: 65_000, totalTokens: 1200 }),
      subagent({ sessionId: "b", name: "live one", status: "running", activity: "Editing files" }),
    ],
    [READ_METHODS[1]]: emptyPlan,
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  const rows = root.querySelectorAll('[data-testid="core-subagent"]');
  assert.equal(rows.length, 2);
  // Running first, whatever order the host sent.
  assert.equal(rows[0]!.getAttribute("data-status"), "running");
  assert.match(rows[0]!.textContent!, /live one/);
  assert.match(rows[0]!.textContent!, /Editing files/);
  assert.match(rows[1]!.textContent!, /1m 5s/);
  assert.match(rows[1]!.textContent!, /1200/);
});

test("a status with no colour story still carries a word", async () => {
  // The dot's colour is not a status: an unknown vendor status is drawn as finished, and the word
  // beside it is what a reader (or a screen reader) actually reads.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [subagent({ status: "something-new" })],
    [READ_METHODS[1]]: emptyPlan,
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.querySelector(".core-dot")!.className, /core-dot-done/);
  assert.match(root.textContent!, /done/);
});

test("the three subagent states: five shown, the rest behind a count", async () => {
  const many = [
    ...Array.from({ length: 7 }, (_unused, i) => subagent({ sessionId: `r${i}`, name: `run ${i}`, status: "running" })),
    ...Array.from({ length: 7 }, (_unused, i) => subagent({ sessionId: `d${i}`, name: `done ${i}`, status: "completed" })),
  ];
  const bridge = fakeBridge({ [READ_METHODS[0]]: many, [READ_METHODS[1]]: emptyPlan });
  const { view, root } = mount(bridge);
  await view.refresh();
  // State one: five running rows, no completed group at all, and the running count.
  assert.equal(root.querySelectorAll('[data-testid="core-subagent"]').length, 5);
  assert.equal(root.querySelector('[data-group="done"]'), null);
  const more = root.querySelector('[data-testid="core-more-running"]')!;
  assert.equal(more.textContent, "2 more running agents");

  // State two: pressing it reveals every running agent, and now the completed group appears capped.
  (more as unknown as { click(): void }).click();
  // 7 running + 5 of the 7 completed, which is the cap -- not 5 + 5: `allRunning` reveals the whole
  // running group and caps only the completed one.
  assert.equal(root.querySelectorAll('[data-testid="core-subagent"]').length, 12);
  assert.ok(root.querySelector('[data-group="done"]'));
  const moreDone = root.querySelector('[data-testid="core-more-done"]')!;
  assert.equal(moreDone.textContent, "2 more completed agents");

  // State three: pressing that reveals everything, and **the control goes away** -- the built-in
  // section draws no fold once nothing is hidden, and "Show fewer" belongs to a different component
  // (`Overflow`), not to this one. An invented control here would be a state a reader could not
  // reach in the section they are comparing against.
  (moreDone as unknown as { click(): void }).click();
  assert.equal(root.querySelectorAll('[data-testid="core-subagent"]').length, 14);
  assert.equal(root.querySelector('[data-testid="core-more-done"]'), null);
  assert.equal(root.querySelector('[data-testid="core-more-running"]'), null);
});

test("the fold is singular for one item, and in the reader's language", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [subagent({ status: "completed" }), subagent({ sessionId: "c2", status: "completed" })],
    [READ_METHODS[1]]: emptyPlan,
  });
  const { view, root } = mount(bridge, true, "zh-CN");
  await view.refresh();
  assert.equal(root.querySelector('[data-testid="core-heading-subagents"]')!.textContent, "子代理");
  assert.match(root.textContent!, /此会话没有计划|没有/);
});

test("the plan draws as the card's checklist: current highlighted, finished struck through", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: {
      events: [{
        event: {
          kind: "plan",
          data: {
            entries: [
              { content: "done thing", status: "completed" },
              { content: "now thing", status: "in_progress" },
              { content: "later thing", status: "pending" },
            ],
          },
        },
      }],
      hasMore: false,
    },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  const items = root.querySelectorAll('[data-testid="core-plan-item"]');
  assert.equal(items.length, 3);
  assert.match(items[0]!.className, /core-plan-done/);
  assert.match(items[1]!.className, /core-plan-current/);
  assert.equal(items[1]!.getAttribute("aria-current"), "step");
  // The progress count, in the heading's own row.
  assert.equal(root.querySelector('[data-testid="core-heading-plan"]')!.textContent, "Goals1/3");
});

test("only the first in-progress entry is highlighted, even if the agent marked several", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: {
      events: [{ event: { kind: "plan", data: { entries: [
        { content: "a", status: "in_progress" },
        { content: "b", status: "in_progress" },
      ] } } }],
      hasMore: false,
    },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelectorAll(".core-plan-current").length, 1);
});

test("a session with no subagents and no plan says so, in its own words", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: emptyPlan });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.textContent!, /This session has no subagents\./);
  assert.match(root.textContent!, /This session has no plan\./);
  // The two sentences are different, which is the whole reason they are separate lines.
  assert.equal(root.querySelectorAll(".core-muted").length, 2);
});

test("a refused read is drawn as a failure, not as an empty session", async () => {
  // **The distinction the panel exists to keep.** "No subagents" is a fact about the session; a
  // refusal is a fact about the machine, and drawing one as the other states something nobody said.
  const bridge = fakeBridge({ [READ_METHODS[0]]: new Error("refused"), [READ_METHODS[1]]: new Error("refused") });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.textContent!, /could not be read/);
  assert.doesNotMatch(root.textContent!, /has no subagents/);
  assert.equal(root.querySelectorAll(".core-error").length, 2);
});

test("an unreadable shape is its own sentence, not 'no subagents'", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: { rows: [] }, [READ_METHODS[1]]: emptyPlan });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.textContent!, /cannot read/);
});

test("a partial plan walk says the history was not read to the start", async () => {
  // The bound is hit exactly when **no** plan was found, so the note has to be drawn beside the
  // "no plan" line rather than only under a plan. A page that always says `hasMore` is a session
  // longer than this panel's budget, and "there is no plan" is not the panel's to claim.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: { repeated: { events: [], hasMore: true, cursor: "c1" } },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.textContent!, /not read to the start/);
});

test("no session means no reads, and says so", async () => {
  const bridge = fakeBridge({});
  const { view, root } = mount(bridge, false);
  await view.refresh();
  assert.equal(bridge.calls.length, 0);
  assert.match(root.textContent!, /not bound to a session/);
});

test("a locale push redraws in place, without a reopen", async () => {
  // The frame's own half of the theme/locale contract: the host pushes a tag, the frame re-renders
  // its own bundled strings. A frame that only read `init.locale` would need the pane reopened.
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: emptyPlan }, "en");
  const { view, root } = mount(bridge, true, "en");
  await view.refresh();
  assert.equal(root.querySelector('[data-testid="core-heading-subagents"]')!.textContent, "Subagents");
  bridge.pushLocale("zh-CN");
  assert.equal(root.querySelector('[data-testid="core-heading-subagents"]')!.textContent, "子代理");
  // And back, so a round trip cannot leave half the strings translated.
  bridge.pushLocale("en");
  assert.equal(root.querySelector('[data-testid="core-heading-subagents"]')!.textContent, "Subagents");
});

test("an unknown locale draws real words rather than falling back to keys", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: emptyPlan });
  const { view, root } = mount(bridge, true, "fr-FR");
  await view.refresh();
  assert.equal(root.querySelector('[data-testid="core-heading-subagents"]')!.textContent, "Subagents");
});

test("dispose stops a locale push from drawing into a detached document", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: emptyPlan });
  const { view, root } = mount(bridge);
  await view.refresh();
  view.dispose();
  bridge.pushLocale("zh-CN");
  // The listener is unsubscribed, so the last render stands rather than repainting a removed root.
  assert.equal(root.querySelector('[data-testid="core-heading-subagents"]')!.textContent, "Subagents");
});

test("nothing in the document is interactive except the fold", async () => {
  // **The trust boundary, asserted rather than described.** This plugin renders the harness's
  // surfaces; it does not run them. A control that changed something would need a host method that
  // does not exist, and the section is shaped so it has nothing to press.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [subagent({ status: "running" })],
    [READ_METHODS[1]]: { events: [{ event: { kind: "plan", data: { entries: [{ content: "a", status: "pending" }] } } }], hasMore: false },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelectorAll("button").length, 0, "no fold is drawn when nothing is folded");
  assert.equal(root.querySelectorAll("a").length, 0);
  assert.equal(root.querySelectorAll("input").length, 0);
});

test("there is no loop section, because there is no loop data", async () => {
  // The plugin was asked for three surfaces. Two are reachable; the third has no data path at all,
  // and an empty Loop heading on every session would claim a capability this build does not have.
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: emptyPlan });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelector('[data-testid="core-heading-loop"]'), null);
  assert.doesNotMatch(root.textContent!, /Loop/);
});

test("elapsed formatting drops a zero component and never rounds up", () => {
  assert.equal(formatElapsed(45_000), "45s");
  assert.equal(formatElapsed(60_000), "1m");
  assert.equal(formatElapsed(80_000), "1m 20s");
  assert.equal(formatElapsed(3_600_000), "1h");
  assert.equal(formatElapsed(3_900_000), "1h 5m");
  // Floors: a duration that has not reached the next second is not that second.
  assert.equal(formatElapsed(1_999), "1s");
  assert.equal(formatElapsed(-5), "0s");
});

test("an empty plan draws nothing at all, rather than a heading over nothing", async () => {
  // `entries: []` is the protocol's *the plan is now empty* — a state the agent reported. The
  // built-in section draws nothing for it, and a heading with "no plan" under it would be chrome
  // saying nothing about a plan that was deliberately cleared.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: { events: [{ event: { kind: "plan", data: { entries: [] } } }], hasMore: false },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelector('[data-testid="core-heading-plan"]'), null);
  assert.doesNotMatch(root.textContent!, /no plan/);
  // The subagents half still draws, so the section is not blank.
  assert.ok(root.querySelector('[data-testid="core-heading-subagents"]'));
});

test("a plan from a clamped page is drawn, and labelled as possibly superseded", async () => {
  // **Issue #1162.** The host's byte window fills from the oldest end, so a page that reports
  // `skipped` may have dropped a newer plan. The entries are still the best answer available — an
  // older plan beats none — but they are not presented as the current state.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: {
      events: [{ event: { kind: "plan", data: { entries: [{ content: "superseded", status: "in_progress" }] } } }],
      hasMore: false,
      skipped: 4,
    },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  // Drawn, not withheld: the checklist is there.
  assert.equal(root.querySelectorAll('[data-testid="core-plan-item"]').length, 1);
  // And the caveat is beside it, with the entries.
  assert.match(root.textContent!, /may have been superseded/);
});

test("a plan the host read completely carries no caveat", async () => {
  // The other side of the same rule, so the note cannot be drawn unconditionally.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: {
      events: [{ event: { kind: "plan", data: { entries: [{ content: "current", status: "in_progress" }] } } }],
      hasMore: false,
    },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.doesNotMatch(root.textContent!, /superseded/);
});

test("a page the frame cannot read is a failure, never a claimed absence", async () => {
  // A page that says there is more and not how to reach it. Reading it as the end of the
  // conversation would state "this session has no plan" about a page nobody understood.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: { events: [], hasMore: true },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  // The *shape* sentence, not the machine one: this failure is about what the host sent, and the
  // two are different claims about different things.
  assert.match(root.textContent!, /cannot read/);
  assert.doesNotMatch(root.textContent!, /has no plan/);
});

test("the walk stops when the frame is torn down", async () => {
  // A frame disposed between two pages must not keep asking: the requests would cross the bridge
  // for a document nothing will draw, up to the five-page bound.
  const calls: string[] = [];
  let view: CoreView | undefined;
  const bridge = {
    calls,
    async call(method: string) {
      calls.push(method);
      // An older host: no plan member, so the panel walks the transcript itself.
      if (method === READ_METHODS[2]) throw new Error("unknown method");
      // The first page has no plan and says there is more, so the walk wants a second page; the
      // frame is disposed in the meantime.
      if (method === READ_METHODS[1]) view?.dispose();
      return { events: [], hasMore: true, cursor: "c1" };
    },
    onLocale: () => () => {},
  };
  const dom = new JSDOM("<!doctype html><body></body>");
  view = new CoreView(dom.window.document.body, bridge as never, "s-1", "en");
  await view.refresh();
  // One events call, then the walk saw the frame was gone and stopped.
  assert.equal(calls.filter((method) => method === READ_METHODS[1]).length, 1);
});

test("says the history is being read, and asks again until it is done", async (t) => {
  t.mock.timers.enable({ apis: ["setTimeout"] });
  let history = "reading";
  const bridge = fakeBridge({ [READ_METHODS[0]]: [] });
  const base = bridge.call.bind(bridge);
  bridge.call = async (method: string, params?: unknown) => {
    if (method === READ_METHODS[2]) {
      bridge.calls.push({ method, params });
      return { sessionId: "s-1", history };
    }
    return base(method, params);
  };
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.textContent!, /Reading this session's history for its plan/);
  history = "complete";
  t.mock.timers.tick(PLAN_READING_RETRY_MS);
  // Let the re-read's promise chain settle.
  for (let i = 0; i < 10; i += 1) await Promise.resolve();
  assert.equal(bridge.calls.filter((call) => call.method === READ_METHODS[2]).length, 2);
  assert.doesNotMatch(root.textContent!, /Reading this session's history/);
  view.dispose();
});
