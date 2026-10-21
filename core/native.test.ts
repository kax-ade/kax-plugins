/**
 * The Core section as a native panel document: every state it can be in, each validated against the
 * host's own schema, and the fallback to drawing in the frame when the host refuses the document.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { PluginPanelDocument, type PluginPanelDocumentMsg, type PluginPanelSection } from "@cadre/protocol/plugin-panel";
import { coreDocument, REFRESH_ACTION } from "./native.ts";
import { CoreView } from "./view.ts";
import type { CoreData } from "./model.ts";
import type { PlanEntry, SubagentRow } from "./contract.ts";

const agent = (name: string, status: string, extra: Partial<SubagentRow> = {}): SubagentRow => ({ sessionId: `s-${name}`, name, status, ...extra });
const goal = (content: string, status: PlanEntry["status"]): PlanEntry => ({ content, status });

function data(overrides: Partial<CoreData> = {}): CoreData {
  return {
    subagents: { ok: true, value: [] },
    plan: { ok: true, value: undefined },
    planPartial: false,
    planStale: false,
    planReading: false,
    planTruncated: false,
    ...overrides,
  };
}

/** The document's sections, after checking it is one the host accepts. */
function sectionsOf(document: PluginPanelDocumentMsg): PluginPanelSection[] {
  const parsed = PluginPanelDocument.safeParse(document);
  assert.ok(parsed.success, JSON.stringify(parsed.success ? "" : parsed.error.issues));
  const [group] = document.blocks;
  assert.equal(group?.kind, "group");
  if (group?.kind !== "group") return [];
  assert.deepEqual(group.title, { message: "summary.core.groupTitle" });
  assert.deepEqual(group.refresh, { id: REFRESH_ACTION, label: { message: "summary.core.refresh" } });
  return group.sections;
}

test("subagents are drawn with the built-in section's marks, running first", () => {
  const [subagents] = sectionsOf(coreDocument({ kind: "data", data: data({
    subagents: { ok: true, value: [
      agent("done", "completed", { durationMs: 36_000 }),
      agent("busy", "running", { description: "Audit the transcript", activity: "Reading files", toolCalls: 3, durationMs: 93_000 }),
      agent("broke", "failed"),
    ] },
  }) }));
  assert.equal(subagents.id, "subagents");
  assert.deepEqual(subagents.title, { message: "summary.subagents.title" });
  const rows = subagents.rows!;
  assert.deepEqual(rows.map((row) => row.text), ["Audit the transcript", "done", "broke"]);
  assert.deepEqual(rows.map((row) => [row.icon, row.iconTone, row.emphasis]), [
    ["circle-dot", "positive", undefined],
    ["circle", undefined, "muted"],
    ["circle-x", "negative", "muted"],
  ]);
  assert.equal(rows[0].detail, "Reading files");
  assert.deepEqual(rows[0].suffix, [{ text: { message: "summary.core.toolCalls", values: { count: 3 } } }, { text: "1m 33s", mono: true }]);
  assert.deepEqual(rows[0].tooltip, { message: "summary.core.subagentRunning", values: { name: "Audit the transcript" } });
});

test("the plan is the Goals list: a count, finished entries struck, the current one highlighted", () => {
  const [plan] = sectionsOf(coreDocument({ kind: "data", data: data({
    plan: { ok: true, value: [goal("Read", "completed"), goal("Build", "in_progress"), goal("Also building", "in_progress"), goal("Ship", "pending")] },
  }) }));
  assert.equal(plan.id, "plan");
  assert.deepEqual(plan.badge, { message: "summary.plan.progress", values: { done: 1, total: 4 } });
  assert.deepEqual(plan.rows!.map((row) => [row.icon, row.emphasis]), [
    ["circle-check", "struck"],
    ["circle-dot", "highlight"],
    // Only the first in-progress entry is the current one, as the built-in card marks it.
    ["circle-dot", undefined],
    ["circle", undefined],
  ]);
  assert.equal(plan.notes, undefined);
});

test("nothing to show hides both sections, as the built-ins are hidden, and says there is nothing yet", () => {
  const sections = sectionsOf(coreDocument({ kind: "data", data: data({ plan: { ok: true, value: [] } }) }));
  assert.deepEqual(sections.map((section) => [section.id, section.empty]), [["status", { message: "summary.core.empty" }]]);
});

test("a refused read is said in red, never drawn as an absence", () => {
  const sections = sectionsOf(coreDocument({ kind: "data", data: data({
    subagents: { ok: false, reason: "refused" },
    plan: { ok: false, reason: "unreadable" },
  }) }));
  assert.deepEqual(sections.map((section) => [section.id, section.empty, section.tone]), [
    ["subagents", { message: "summary.core.subagentsRefused" }, "negative"],
    ["plan", { message: "summary.core.unreadable" }, "negative"],
  ]);
});

test("only the doubts about a missing plan are said", () => {
  const partial = sectionsOf(coreDocument({ kind: "data", data: data({ planPartial: true }) }));
  assert.deepEqual(partial.map((section) => section.empty), [{ message: "summary.core.planPartial" }]);
  const stale = sectionsOf(coreDocument({ kind: "data", data: data({ plan: { ok: true, value: [] }, planStale: true }) }));
  assert.deepEqual(stale.map((section) => section.empty), [{ message: "summary.core.planStale" }]);
  const staleWithPlan = sectionsOf(coreDocument({ kind: "data", data: data({ plan: { ok: true, value: [goal("A", "pending")] }, planStale: true }) }));
  assert.deepEqual(staleWithPlan[0].notes, [{ message: "summary.core.planStale" }]);
});

test("a plan the host shortened carries a note saying so", () => {
  const [section] = sectionsOf(coreDocument({ kind: "data", data: data({ plan: { ok: true, value: [goal("A", "pending")] }, planTruncated: true }) }));
  assert.deepEqual(section.notes, [{ message: "summary.core.planTruncated" }]);
});

test("a plan still being read says so where the plan will be drawn", () => {
  const reading = sectionsOf(coreDocument({ kind: "data", data: data({ planReading: true, planPartial: true }) }));
  assert.deepEqual(reading.map((section) => section.empty), [{ message: "summary.core.planReading" }]);
  // A plan already found is drawn as a plan, whatever the reading state.
  const found = sectionsOf(coreDocument({ kind: "data", data: data({ planReading: true, plan: { ok: true, value: [goal("A", "pending")] } }) }));
  assert.equal(found[0].empty, undefined);
});

test("loading, unbound and failed are one hidden-heading line each", () => {
  for (const [kind, key, tone] of [["loading", "loading", undefined], ["notBound", "notBound", undefined], ["failed", "failed", "negative"]] as const) {
    const [section] = sectionsOf(coreDocument({ kind }));
    assert.equal(section.heading, "hidden", kind);
    assert.deepEqual(section.empty, { message: `summary.core.${key}` }, kind);
    assert.equal(section.tone, tone, kind);
  }
});

test("model output of any size stays inside the schema and the bridge's frame limit", () => {
  const huge = "x".repeat(10_000);
  const plan = Array.from({ length: 300 }, (_, index) => goal(`${huge}${index}`, "pending"));
  const document = coreDocument({ kind: "data", data: data({ plan: { ok: true, value: plan } }) });
  const [section] = sectionsOf(document);
  assert.ok(new TextEncoder().encode(JSON.stringify(document)).length <= 48 * 1024);
  assert.ok(section.rows!.length < 300);
  assert.deepEqual(section.notes?.at(-1), { message: "summary.core.rowsOmitted", values: { count: 300 - section.rows!.length } });
});

/** A bridge answering the two reads with one running agent and a two-entry plan. */
const bridge = {
  async call(method: string) {
    if (method.endsWith("sessions.subagents")) return { subagents: [agent("busy", "running")] };
    return { events: [{ event: { kind: "plan", data: { entries: [goal("A", "completed"), goal("B", "in_progress")] } } }], hasMore: false };
  },
  onLocale() { return () => undefined; },
};

test("the frame publishes a native document and draws nothing itself", async () => {
  const dom = new JSDOM("<!doctype html><body></body>");
  const published: (PluginPanelDocumentMsg | null)[] = [];
  const view = new CoreView(dom.window.document.body, bridge as never, "s-1", "en", async (document) => { published.push(document); });
  await view.refresh();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.equal(view.root.childElementCount, 0, "the host draws the section");
  const last = published.at(-1);
  assert.ok(last !== null && last !== undefined);
  assert.deepEqual(sectionsOf(last).map((section) => section.id), ["subagents", "plan"]);
  view.dispose();
  dom.window.close();
});

/**
 * A host older than version 2 -- its schema has `version: z.literal(1)` -- refuses the **first**
 * document, the loading line, even though that line uses no new field: it names `summary.core.*`
 * keys an old host would show raw. So the frame falls back before anything untranslated is drawn.
 */
test("a host that only knows version 1 refuses Core at the first document, before any raw key shows", async () => {
  const dom = new JSDOM("<!doctype html><body></body>");
  const accepted: PluginPanelDocumentMsg[] = [];
  const view = new CoreView(dom.window.document.body, bridge as never, "s-1", "en", async (document) => {
    if (document === null) return;
    if (document.version !== 1) throw new Error("Invalid literal value, expected 1");
    accepted.push(document);
  });
  await view.refresh();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.deepEqual(accepted, [], "the old host drew nothing Core published");
  assert.equal(view.root.querySelectorAll("[data-testid='core-plan-item']").length, 2, "the frame drew instead");
  for (const state of [{ kind: "loading" }, { kind: "notBound" }, { kind: "failed" }, { kind: "data", data: data() }] as const) {
    assert.equal(coreDocument(state).version, 2, state.kind);
  }
  view.dispose();
  dom.window.close();
});

test("every row says its state to a screen reader", () => {
  const [subagents, plan] = sectionsOf(coreDocument({ kind: "data", data: data({
    subagents: { ok: true, value: [agent("a", "running"), agent("b", "failed"), agent("c", "completed")] },
    plan: { ok: true, value: [goal("x", "completed"), goal("y", "in_progress"), goal("z", "pending")] },
  }) }));
  assert.deepEqual(subagents.rows!.map((row) => row.status), [
    { message: "summary.core.statusRunning" }, { message: "summary.core.statusFailed" }, { message: "summary.core.statusDone" },
  ]);
  assert.deepEqual(plan.rows!.map((row) => row.status), [
    { message: "session.agent.planTaskDone" }, { message: "session.agent.planTaskRunning" }, { message: "session.agent.planTaskPending" },
  ]);
});

/**
 * The omission note is part of the document, so it is measured: rows sized to land just under the
 * limit **without** the note must still fit once it is added.
 */
test("the omission note is counted toward the size limit", () => {
  for (let length = 100; length <= 400; length += 7) {
    const plan = Array.from({ length: 300 }, (_, index) => goal(`${"y".repeat(length)}${index}`, "pending"));
    const document = coreDocument({ kind: "data", data: data({ plan: { ok: true, value: plan } }) });
    sectionsOf(document);
    assert.ok(new TextEncoder().encode(JSON.stringify(document)).length <= 48 * 1024, `rows of ${length}`);
  }
});

test("a host that refuses the document gets the frame's own drawing back", async () => {
  const dom = new JSDOM("<!doctype html><body></body>");
  const published: (PluginPanelDocumentMsg | null)[] = [];
  const view = new CoreView(dom.window.document.body, bridge as never, "s-1", "en", async (document) => {
    published.push(document);
    if (document !== null) throw new Error("this app cannot draw that document");
  });
  await view.refresh();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(published.includes(null), "what was published is cleared");
  assert.match(view.root.textContent ?? "", /Subagents/);
  assert.equal(view.root.querySelectorAll("[data-testid='core-plan-item']").length, 2);
  view.dispose();
  dom.window.close();
});
