/**
 * The reading rules, exercised without a DOM.
 *
 * These are the panel's whole opinion: which plan is the newest, what a refused read means, and
 * what the section refuses to claim. A rendering test would reach them through jsdom and assert
 * them one at a time; here they are stated directly.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { LOOP_IS_UNREACHABLE, READ_METHODS, readCore, type Callable } from "./model.ts";
import {
  groupOf,
  orderRows,
  planFromPage,
  subagentGroups,
  MAX_EVENT_PAGES,
  SUBAGENT_PAGE,
  type SubagentRow,
} from "./contract.ts";

type Answer = unknown | Error;

/**
 * A bridge that answers each method from a table, and records what was asked.
 *
 * An **array** value is a queue of successive answers for one method, so a paging test can give the
 * same method two different replies. That makes `[]` ambiguous — an empty page or an empty queue —
 * so a queue is written as `{ queue: [...] }` and a bare `[]` is always the answer itself. (The
 * first version read a bare `[]` as an empty queue and answered `undefined`, which made two tests
 * pass their setup and fail their assertion.)
 */
function fakeBridge(answers: Record<string, Answer | { queue: Answer[] }>) {
  const calls: { method: string; params: unknown }[] = [];
  const queue = new Map<string, Answer[]>();
  for (const [method, answer] of Object.entries(answers)) {
    queue.set(method, typeof answer === "object" && answer !== null && "queue" in answer ? [...(answer as { queue: Answer[] }).queue] : [answer]);
  }
  const bridge: Callable & { calls: typeof calls } = {
    calls,
    async call(method: string, params?: unknown) {
      calls.push({ method, params });
      const next = queue.get(method)?.shift();
      if (next instanceof Error) throw next;
      return next;
    },
  };
  return bridge;
}

const SESSION = "session-1";

function row(over: Partial<SubagentRow> = {}): SubagentRow {
  return { sessionId: "child-1", name: "child", status: "running", ...over };
}

test("reads exactly the three data methods, each with the session", async () => {
  // Literal names, not `READ_METHODS`: asserting the constant against itself passes whatever it
  // says, including a method the manifest does not declare.
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: { events: [], hasMore: false } });
  await readCore(bridge, SESSION);
  assert.deepEqual(
    [...new Set(bridge.calls.map((call) => call.method))].sort(),
    ["plugin.data.sessions.events", "plugin.data.sessions.plan", "plugin.data.sessions.subagents"],
  );
  for (const call of bridge.calls) assert.deepEqual(call.params, { sessionId: SESSION });
});

test("the manifest declares data:sessions, which is the family this reads", async () => {
  // The plugin's own manifest, read from disk -- so a permission removed here fails rather than
  // living on in a comment. `panel` carries no data reach of its own (#1129's rule).
  const { readFileSync } = await import("node:fs");
  const manifest = JSON.parse(readFileSync(new URL("./manifest.json", import.meta.url), "utf8"));
  assert.ok(manifest.permissions.includes("data:sessions"), "the two reads are refused without it");
  assert.ok(manifest.permissions.includes("panel"), "a panelSection is refused without it");
  assert.equal(manifest.permissions.includes("data:files"), false, "nothing here reads a file");
});

test("an unbound frame reads nothing at all", async () => {
  // A `panelSection` is session-scoped, so an undefined session is a frame the host has not bound
  // yet. Two calls would be two refusals to explain away; the honest answer is that nothing was read.
  const bridge = fakeBridge({});
  assert.equal(await readCore(bridge, undefined), undefined);
  assert.equal(bridge.calls.length, 0);
});

test("a refused read is a failure, not an empty list", async () => {
  // **The defect the reference consumer shipped.** `plugin.data.*` rejects on failure and resolves
  // the value bare, so it has no envelope to test -- and a frame that tests one reads every
  // *successful* call as a failure. Here the rejection is the signal and the resolved value is
  // the answer.
  const bridge = fakeBridge({ [READ_METHODS[0]]: new Error("refused"), [READ_METHODS[1]]: new Error("refused") });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.subagents.ok, false);
  assert.equal(data?.plan.ok, false);
});

test("an empty answer is a success, and says so differently from a refusal", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: { events: [], hasMore: false } });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.subagents.ok, true);
  assert.deepEqual(data?.subagents.ok === true ? data.subagents.value : undefined, []);
  assert.equal(data?.plan.ok, true);
});

test("a shape the frame cannot read is a failure rather than an empty list", async () => {
  // The host answers a bare array. A value that is not one is a shape this build does not
  // understand -- and drawing it as "no subagents" would state a fact nobody asserted.
  const bridge = fakeBridge({ [READ_METHODS[0]]: { rows: [] }, [READ_METHODS[1]]: { events: [], hasMore: false } });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.subagents.ok, false);
  assert.equal(data?.subagents.ok === false ? data.subagents.reason : undefined, "unreadable");
});

test("a malformed subagent row is skipped, and the rest are kept", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [row({ sessionId: "a" }), { name: "no id" }, row({ sessionId: "b", status: "completed" })],
    [READ_METHODS[1]]: { events: [], hasMore: false },
  });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.subagents.ok === true ? data.subagents.value.length : 0, 2);
});

test("the newest plan in a page wins, and an empty plan is a plan", async () => {
  // A `plan` is a replacement, so the newest event is the whole plan. An empty `entries` is the
  // protocol's "the plan is now empty" -- a state, not an absence.
  const page = {
    events: [
      { event: { kind: "plan", data: { entries: [{ content: "old", status: "pending" }] } } },
      { event: { kind: "plan", data: { entries: [] } } },
    ],
  };
  assert.deepEqual(planFromPage(page), { kind: "plan", entries: [], clamped: false });
});

test("a clamped page's plan is marked stale rather than presented as current", async () => {
  // **Issue #1162.** `clampHistoryPage` fills from the *oldest* end, so an over-budget page keeps
  // older events and drops newer ones -- and reports only a count. A plan is a replacement, so the
  // one in that page may be superseded, and the entries travel with the doubt attached rather than
  // being silently trusted.
  const page = {
    events: [{ event: { kind: "plan", data: { entries: [{ content: "superseded", status: "pending" }] } } }],
    skipped: 3,
  };
  assert.deepEqual(planFromPage(page), {
    kind: "plan-stale",
    entries: [{ content: "superseded", status: "pending" }],
    clamped: true,
  });
});

test("an unreadable page is refused, not read as the end of the conversation", async () => {
  // A page that is not a shape this build understands is not evidence that no plan exists. Without
  // this the walk states the absence with total confidence about a page it never read.
  assert.equal(planFromPage(null), undefined);
  assert.equal(planFromPage({ events: "not an array" }), undefined);
  // `hasMore` true with no usable cursor says there is more and not how to reach it.
  assert.equal(planFromPage({ events: [], hasMore: true }), undefined);
  assert.equal(planFromPage({ events: [], hasMore: "yes" }), undefined);
});

test("a well-formed page with no plan reports the end of the conversation", async () => {
  assert.deepEqual(planFromPage({ events: [], hasMore: false }), { kind: "end", clamped: false });
  assert.deepEqual(planFromPage({ events: [] }), { kind: "end", clamped: false });
  assert.deepEqual(planFromPage({ events: [], hasMore: true, cursor: "c1" }), { kind: "more", cursor: "c1", clamped: false });
  // And a clamped page reports it on every outcome, not only where a plan survived -- which is what
  // lets the walk accumulate the doubt across pages.
  assert.deepEqual(planFromPage({ events: [], hasMore: false, skipped: 2 }), { kind: "end", clamped: true });
});

test("a plan whose entries are not an array is skipped, leaving the last good plan standing", async () => {
  // Coercing it to `[]` would clear a plan the agent never cleared -- a state the daemon never
  // reported, which is worse than "nothing changed".
  const page = {
    events: [
      { event: { kind: "plan", data: { entries: [{ content: "kept", status: "pending" }] } } },
      { event: { kind: "plan", data: { entries: "not an array" } } },
    ],
  };
  const read = planFromPage(page);
  assert.equal(read?.kind, "plan");
  const entries = read?.kind === "plan" ? read.entries : [];
  assert.equal(entries.length, 1);
  assert.equal(entries[0]?.content, "kept");
});

test("a plan entry with no content is dropped, and its own status defaulted", async () => {
  const read = planFromPage({
    events: [{ event: { kind: "plan", data: { entries: [{ content: "a", status: "completed" }, { no: "content" }] } } }],
  });
  assert.equal(read?.kind, "plan");
  const entries = read?.kind === "plan" ? read.entries : [];
  assert.equal(entries.length, 1);
  assert.equal(entries[0]?.status, "completed");
});

test("a page with no plan is paged back until one is found", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: { queue: [
      { events: [{ event: { kind: "assistant_text", data: {} } }], hasMore: true, cursor: "c1" },
      { events: [{ event: { kind: "plan", data: { entries: [{ content: "found", status: "pending" }] } } }], hasMore: true, cursor: "c2" },
    ] },
  });
  const data = await readCore(bridge, SESSION);
  assert.deepEqual(data?.plan.ok === true ? data.plan.value : undefined, [{ content: "found", status: "pending" }]);
  // **Not partial.** Pages come back newest-region-first, so the first page holding a plan holds the
  // newest one -- finding it on page two says nothing about completeness.
  assert.equal(data?.planPartial, false);
  const cursors = bridge.calls.filter((call) => call.method === READ_METHODS[1]).map((call) => call.params);
  assert.deepEqual(cursors, [{ sessionId: SESSION }, { sessionId: SESSION, cursor: "c1" }]);
});

test("the page bound is reported rather than read as 'there is no plan'", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    // One page per admitted page, each saying there is more behind it. A bare array here would be a
    // *single* answer rather than a queue now, so the eight pages are stated as a queue explicitly.
    [READ_METHODS[1]]: { queue: Array.from({ length: MAX_EVENT_PAGES }, (_unused, index) => ({ events: [], hasMore: true, cursor: `c${index}` })) },
  });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.plan.ok, true);
  assert.equal(data?.plan.ok === true ? data.plan.value : "unset", undefined);
  // A session long enough to hit the bound is exactly where "no plan" and "not read to the start"
  // differ, so the flag has to survive.
  assert.equal(data?.planPartial, true);
});

test("reaching the start of the conversation with no plan is an earned 'there is none'", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: { events: [], hasMore: false } });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.planPartial, false);
  assert.equal(data?.plan.ok === true ? data.plan.value : "unset", undefined);
});

test("a page refused after a page that answered does not become an invented plan", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: { queue: [{ events: [], hasMore: true, cursor: "c1" }, new Error("refused")] },
  });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.plan.ok, false);
});

test("the loop surface is documented as unreachable rather than drawn empty", () => {
  // The plugin was asked to display three surfaces. Two are here; the third has no data path in
  // this build, and the constant is what a reader finds instead of a silently missing feature.
  assert.match(LOOP_IS_UNREACHABLE, /no plugin\.data method/);
  assert.match(LOOP_IS_UNREACHABLE, /never written to the transcript/);
});

// ---------------------------------------------------------------------------------------------
// Grouping -- the built-in section's three states, table-tested
// ---------------------------------------------------------------------------------------------

function rowsOf(running: number, done: number): SubagentRow[] {
  return [
    ...Array.from({ length: running }, (_unused, i) => row({ sessionId: `r${i}`, status: "running" })),
    ...Array.from({ length: done }, (_unused, i) => row({ sessionId: `d${i}`, status: "completed" })),
  ];
}

test("default: at most five running agents, and the completed group is capped", () => {
  const groups = subagentGroups(rowsOf(3, 7), "default");
  assert.equal(groups.running.rows.length, 3);
  assert.equal(groups.done.rows.length, SUBAGENT_PAGE);
  assert.equal(groups.moreDone, 2);
  assert.equal(groups.moreRunning, undefined);
});

test("default with more than five running: the completed group is not drawn at all", () => {
  // Showing five completed agents under a full running group would put two controls on one section
  // and two answers to "what is this list".
  const groups = subagentGroups(rowsOf(7, 3), "default");
  assert.equal(groups.running.rows.length, SUBAGENT_PAGE);
  assert.equal(groups.running.more, 2);
  assert.equal(groups.done.rows.length, 0);
  assert.equal(groups.moreRunning, 2);
  assert.equal(groups.moreDone, undefined);
});

test("allRunning reveals every running agent and still caps the completed ones", () => {
  const groups = subagentGroups(rowsOf(7, 7), "allRunning");
  assert.equal(groups.running.rows.length, 7);
  assert.equal(groups.running.more, undefined);
  assert.equal(groups.done.rows.length, SUBAGENT_PAGE);
  assert.equal(groups.moreDone, 2);
});

test("all reveals everything and folds nothing", () => {
  const groups = subagentGroups(rowsOf(7, 7), "all");
  assert.equal(groups.running.rows.length, 7);
  assert.equal(groups.done.rows.length, 7);
  assert.equal(groups.moreRunning, undefined);
  assert.equal(groups.moreDone, undefined);
});

test("a view with nothing left to reveal falls back rather than being honoured", () => {
  // An agent that finished while the reader was in `allRunning` leaves that state meaningless, and
  // the honest answer is the one with the fewest rows hidden.
  const groups = subagentGroups(rowsOf(2, 1), "allRunning");
  assert.equal(groups.running.rows.length, 2);
  assert.equal(groups.done.rows.length, 1);
});

test("the counts are always what is not shown, recomputed rather than stored", () => {
  // Nothing is cached, so an agent that finishes re-counts itself on the next render.
  assert.equal(subagentGroups(rowsOf(3, 7), "default").moreDone, 2);
  assert.equal(subagentGroups(rowsOf(3, 8), "default").moreDone, 3);
});

test("statuses group the way the built-in section groups them", () => {
  // An unknown status is neither running nor a named failure, and grouping it as finished is the
  // conservative direction: a row that has stopped moving is not counted among the working ones.
  assert.equal(groupOf("running"), "running");
  assert.equal(groupOf("completed"), "done");
  assert.equal(groupOf("failed"), "failed");
  assert.equal(groupOf("cancelled"), "failed");
  assert.equal(groupOf("something-new"), "done");
});

test("running rows come first, and ordering is stable for the rest", () => {
  const ordered = orderRows([
    row({ sessionId: "a", status: "completed" }),
    row({ sessionId: "b", status: "running" }),
    row({ sessionId: "c", status: "completed" }),
  ]);
  assert.deepEqual(ordered.map((r) => r.sessionId), ["b", "a", "c"]);
});

test("clamp doubt carries across pages, so an older page's plan is not called current", () => {
  // **The cross-page case, and the reason the flag is accumulated rather than per-page.** Page one
  // was clamped and kept no plan, so the host dropped events — and any of them may have been a newer
  // plan than the one page two holds. Reading further back cannot answer that: pages behind are
  // older still. A walk that has seen a clamp reports staleness for whatever it returns.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: { queue: [
      { events: [{ event: { kind: "tool_call", data: {} } }], hasMore: true, cursor: "c1", skipped: 1 },
      { events: [{ event: { kind: "plan", data: { entries: [{ content: "older", status: "pending" }] } } }], hasMore: false },
    ] },
  });
  return readCore(bridge, SESSION).then((data) => {
    assert.equal(data?.plan.ok, true);
    // Drawn — an older plan beats none — and labelled, because it may have been superseded.
    assert.equal(data?.planStale, true);
  });
});

test("a clamp on the way to the start of the conversation prevents a claimed absence", () => {
  // Reaching `end` is normally the one case where "this session has no plan" is earned. It is not
  // earned after a clamped page: the dropped events may have held one, so the panel reports
  // uncertainty (partial) rather than an absence it cannot support.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[1]]: { queue: [
      { events: [], hasMore: true, cursor: "c1", skipped: 2 },
      { events: [], hasMore: false },
    ] },
  });
  return readCore(bridge, SESSION).then((data) => {
    assert.equal(data?.plan.ok, true);
    assert.equal(data?.planStale, true, "the dropped events may have held a plan");
  });
});

test("an unclamped walk still earns a clean absence", () => {
  // The other side, so the flag cannot be true unconditionally.
  const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[1]]: { events: [], hasMore: false } });
  return readCore(bridge, SESSION).then((data) => {
    assert.equal(data?.planStale, false);
    assert.equal(data?.planPartial, false);
  });
});

test("takes the host's plan when the host holds one, without walking the transcript", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[2]]: { sessionId: SESSION, entries: [{ content: "ship it", status: "in_progress" }], history: "reading" },
  });
  const data = await readCore(bridge, SESSION);
  assert.deepEqual(data?.plan, { ok: true, value: [{ content: "ship it", status: "in_progress" }] });
  assert.equal(data?.planReading, false);
  assert.equal(bridge.calls.some((call) => call.method === READ_METHODS[1]), false);
});

for (const [history, expected] of [
  ["complete", { planPartial: false, planReading: false }],
  ["reading", { planPartial: false, planReading: true }],
  ["partial", { planPartial: true, planReading: false }],
] as const) {
  test(`a host with no plan and history "${history}" settles it without a walk`, async () => {
    const bridge = fakeBridge({ [READ_METHODS[0]]: [], [READ_METHODS[2]]: { sessionId: SESSION, history } });
    const data = await readCore(bridge, SESSION);
    assert.deepEqual(data?.plan, { ok: true, value: undefined });
    assert.equal(data?.planPartial, expected.planPartial);
    assert.equal(data?.planReading, expected.planReading);
    assert.equal(bridge.calls.some((call) => call.method === READ_METHODS[1]), false);
  });
}

test("a plan the host shortened is reported as truncated", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[2]]: { sessionId: SESSION, entries: [{ content: "a", status: "pending" }], history: "complete", truncated: true },
  });
  const data = await readCore(bridge, SESSION);
  assert.equal(data?.planTruncated, true);
});

test("a session the host is not reading is walked as before", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: [],
    [READ_METHODS[2]]: { sessionId: SESSION, history: "unread" },
    [READ_METHODS[1]]: { events: [], hasMore: false },
  });
  const data = await readCore(bridge, SESSION);
  assert.deepEqual(data?.plan, { ok: true, value: undefined });
  assert.equal(bridge.calls.some((call) => call.method === READ_METHODS[1]), true);
});
