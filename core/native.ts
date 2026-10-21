/**
 * The Core section as a **native panel document**: data only, drawn by the host with the same
 * components as the built-in Subagents and Goals sections, the way `cadre.git-panel` draws Git.
 *
 * The host owns the layout, fonts, theme, folds and overflow; this owns what is said. Titles and
 * counts are the host's own `summary.subagents.*` and `summary.plan.*` strings, so the plugin and
 * the built-in sections say the same words in every language. The sentences only a plugin reading
 * the data API needs are `summary.core.*`.
 */

import type { PluginPanelDocumentMsg, PluginPanelRow, PluginPanelSection } from "@cadre/plugin-frame-runtime";
import { groupOf, orderRows, type PlanEntry, type SubagentRow } from "./contract.js";
import type { CoreData } from "./model.js";

/** What the section is showing: still reading, never bound, failed outright, or the data it read. */
export type NativeCoreState =
  | { readonly kind: "loading" }
  | { readonly kind: "notBound" }
  | { readonly kind: "failed" }
  | { readonly kind: "data"; readonly data: CoreData };

type Text = PluginPanelRow["text"];
const label = (message: string, values?: Record<string, string | number | boolean>): Text =>
  values === undefined ? { message } : { message, values };
const core = (key: string, values?: Record<string, string | number | boolean>) => label(`summary.core.${key}`, values);

/** The id of the group's refresh control, which `browser.ts` answers. */
export const REFRESH_ACTION = "refresh";

/** The section's document for `state`. */
export function coreDocument(state: NativeCoreState): PluginPanelDocumentMsg {
  const message = (key: string, tone?: "negative"): PluginPanelSection => ({
    kind: "section", id: "status", title: core("groupTitle"), heading: "hidden", empty: core(key), ...(tone === undefined ? {} : { tone }),
  });
  let sections: PluginPanelSection[];
  if (state.kind === "loading") sections = [message("loading")];
  else if (state.kind === "notBound") sections = [message("notBound")];
  else if (state.kind === "failed") sections = [message("failed", "negative")];
  else {
    sections = [subagentsSection(state.data), planSection(state.data)].filter((section): section is PluginPanelSection => section !== undefined);
    // Both empty: the built-in sections would be hidden, but a plugin section that drew nothing at
    // all would read as broken, so it says there is nothing yet.
    if (sections.length === 0) sections = [message("empty")];
  }
  return bounded({
    // **Always `2`, even for a document with no new field in it.** Every one names `summary.core.*`
    // keys, which only a version-2 host has: an older host must refuse the very first document --
    // the loading line -- so the frame falls back at once, rather than accept it and show raw keys.
    version: 2,
    blocks: [{ kind: "group", id: "core", title: core("groupTitle"), layout: "flat", refresh: { id: REFRESH_ACTION, label: core("refresh") }, sections }],
  });
}

/**
 * The subagents, running first, each with the built-in section's mark: a green dot while running, a
 * red cross when it failed, a hollow circle once it is done. Hidden when there are none, as the
 * built-in section is; a refused read is said, because a failure is not an absence.
 */
function subagentsSection(data: CoreData): PluginPanelSection | undefined {
  const title = label("summary.subagents.title");
  if (!data.subagents.ok) {
    return { kind: "section", id: "subagents", title, empty: core(data.subagents.reason === "unreadable" ? "unreadable" : "subagentsRefused"), tone: "negative" };
  }
  if (data.subagents.value.length === 0) return undefined;
  return { kind: "section", id: "subagents", title, rows: orderRows(data.subagents.value).map(subagentRow) };
}

function subagentRow(row: SubagentRow, index: number): PluginPanelRow {
  const group = groupOf(row.status);
  const name = row.description ?? row.name;
  const suffix: NonNullable<PluginPanelRow["suffix"]> = [];
  if (row.toolCalls !== undefined) suffix.push({ text: core("toolCalls", { count: row.toolCalls }) });
  if (row.durationMs !== undefined) suffix.push({ text: formatElapsed(row.durationMs), mono: true });
  return {
    id: `subagent-${index}`,
    text: name,
    icon: group === "running" ? "circle-dot" : group === "failed" ? "circle-x" : "circle",
    ...(group === "running" ? { iconTone: "positive" as const } : group === "failed" ? { iconTone: "negative" as const } : {}),
    ...(row.activity === undefined || row.activity === "" ? {} : { detail: row.activity }),
    tooltip: core(group === "running" ? "subagentRunning" : group === "failed" ? "subagentFailed" : "subagentDone", { name }),
    // The mark says it visually; this says it to a screen reader, as the frame's status word did.
    status: core(group === "running" ? "statusRunning" : group === "failed" ? "statusFailed" : "statusDone"),
    ...(suffix.length === 0 ? {} : { suffix }),
    // A finished agent is the background of the list, as the built-in section mutes it.
    ...(group === "running" ? {} : { emphasis: "muted" as const }),
  };
}

/**
 * The plan as the built-in Goals list draws it: `done/total` beside the title, finished entries
 * struck through, the current one highlighted. Three kinds of "no plan" are kept apart -- the agent
 * reported an empty plan, the session has none, the history was not read far enough to know -- and
 * only the doubts are said; a plain absence hides the section.
 */
function planSection(data: CoreData): PluginPanelSection | undefined {
  const title = label("summary.plan.title");
  if (!data.plan.ok) {
    return { kind: "section", id: "plan", title, empty: core(data.plan.reason === "unreadable" ? "unreadable" : "planRefused"), tone: "negative" };
  }
  const entries = data.plan.value;
  if (entries === undefined || entries.length === 0) {
    // An empty or absent plan is nothing to draw -- unless the reason to doubt it is.
    if (data.planStale) return { kind: "section", id: "plan", title, empty: core("planStale") };
    // Still being read: say so where the plan will be drawn, rather than hiding the section and
    // having it appear a moment later.
    if (entries === undefined && data.planReading) return { kind: "section", id: "plan", title, empty: core("planReading") };
    if (entries === undefined && data.planPartial) return { kind: "section", id: "plan", title, empty: core("planPartial") };
    return undefined;
  }
  const done = entries.filter((entry) => entry.status === "completed").length;
  // The first in-progress entry is the current one, and only one is highlighted even if the agent
  // marked several: the built-in card's rule, so the two agree on where to look.
  const current = entries.findIndex((entry) => entry.status === "in_progress");
  return {
    kind: "section", id: "plan", title,
    badge: label("summary.plan.progress", { done, total: entries.length }),
    rows: entries.map((entry, index) => planRow(entry, index, index === current)),
    ...(data.planStale || data.planTruncated
      ? { notes: [...(data.planStale ? [core("planStale")] : []), ...(data.planTruncated ? [core("planTruncated")] : [])] }
      : {}),
  };
}

function planRow(entry: PlanEntry, index: number, isCurrent: boolean): PluginPanelRow {
  const completed = entry.status === "completed";
  return {
    id: `goal-${index}`,
    // Model output, carried as a literal: the host draws it as text, never as markup.
    text: entry.content,
    icon: completed ? "circle-check" : isCurrent || entry.status === "in_progress" ? "circle-dot" : "circle",
    ...(completed ? { emphasis: "struck" as const } : isCurrent ? { emphasis: "highlight" as const } : {}),
    // The built-in Goals list's own words for a screen reader (`planStatusWord`).
    status: label(completed ? "session.agent.planTaskDone" : entry.status === "in_progress" ? "session.agent.planTaskRunning" : entry.status === "pending" ? "session.agent.planTaskPending" : "session.agent.planTaskUnknown"),
  };
}

/** The schema's per-list cap, and how far under the bridge's frame limit a document must stay. */
const MAX_ROWS = 256;
const MAX_TEXT = 2048;
const MAX_BYTES = 48 * 1024;

/**
 * Keep the document inside the schema's and the bridge's limits, saying what was left out rather
 * than failing the render: a plan or an agent description is model output and can be any length.
 */
export function bounded(document: PluginPanelDocumentMsg): PluginPanelDocumentMsg {
  const sections = document.blocks.flatMap((block) => (block.kind === "group" ? block.sections : [block]));
  const omitted = new Map<PluginPanelSection, number>();
  const clip = (text: Text): Text => (typeof text === "string" && text.length > MAX_TEXT ? `${text.slice(0, MAX_TEXT - 1)}…` : text);
  for (const section of sections) {
    if (section.rows === undefined) continue;
    for (const row of section.rows) {
      row.text = clip(row.text);
      if (row.detail !== undefined) row.detail = clip(row.detail);
    }
    if (section.rows.length > MAX_ROWS) {
      omitted.set(section, section.rows.length - MAX_ROWS);
      section.rows.splice(MAX_ROWS);
    }
  }
  // The omission notes count toward the size too, so they are written before each measurement: a
  // note added after the loop could push a document that just fit back over the limit.
  const own = new Map(sections.map((section) => [section, section.notes]));
  const writeNotes = () => {
    for (const [section, count] of omitted) section.notes = [...(own.get(section) ?? []), core("rowsOmitted", { count })];
  };
  const size = () => new TextEncoder().encode(JSON.stringify(document)).length;
  writeNotes();
  while (size() > MAX_BYTES) {
    const largest = sections
      .filter((section) => (section.rows?.length ?? 0) > 0)
      .sort((a, b) => JSON.stringify(b.rows).length - JSON.stringify(a.rows).length)[0];
    if (largest === undefined) break;
    largest.rows!.pop();
    omitted.set(largest, (omitted.get(largest) ?? 0) + 1);
    writeNotes();
  }
  return document;
}

/**
 * `1m 20s`, `45s`, `2h 5m` -- the host's own units, reimplemented because a frame has no access to
 * the host's formatters. Floors rather than rounds, and drops a zero component above seconds.
 */
export function formatElapsed(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  if (hours > 0) return minutes === 0 ? `${hours}h` : `${hours}h ${minutes}m`;
  if (minutes > 0) return seconds === 0 ? `${minutes}m` : `${minutes}m ${seconds}s`;
  return `${seconds}s`;
}
