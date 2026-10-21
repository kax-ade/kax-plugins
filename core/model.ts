/**
 * Reading the harness's surfaces, and the one thing this section refuses to do: invent a fact.
 *
 * Kept apart from `view.ts` for the reason the reference consumer keeps its own model apart: what
 * the panel *knows* is a pure function of three answers, and what it *draws* is a document. Mixing
 * them would make "which plan is the newest" and "was that read refused" reachable only through a
 * jsdom render, which is the slowest and least precise way to test them.
 *
 * # Three reads, and each one can fail on its own
 *
 * - `plugin.data.sessions.subagents` — the session's subagents, live fold joined by the host.
 * - `plugin.data.sessions.events` — the session's transcript, paged, for the newest `plan`.
 * - nothing else. There is no third surface this build can reach; see `LOOP_IS_UNREACHABLE`.
 *
 * Every read is kept as an **outcome**, never collapsed into "empty". A machine that is away, a
 * plugin that was disabled mid-render and a session with no subagents are three different facts,
 * and the section draws three different sentences.
 */

import {
  MAX_EVENT_PAGES,
  orderRows,
  planFromPage,
  type PlanEntry,
  type SubagentRow,
} from "./contract.js";

/**
 * The three bridge methods this panel reads. Named as constants so a test can assert the set.
 *
 * Two, not three: the loop surface this plugin was asked to display has **no data path at all** —
 * see {@link LOOP_IS_UNREACHABLE}.
 */
export const READ_METHODS = [
  "plugin.data.sessions.subagents",
  "plugin.data.sessions.events",
  "plugin.data.sessions.plan",
] as const;

/**
 * How long the section waits before asking again while the host is still reading the session's
 * history. The host reads a page every quarter second or so, so this is a few pages' worth.
 */
export const PLAN_READING_RETRY_MS = 1500;

/** The minimal bridge this model needs: one method call, exactly as `CadreBridge` exposes it. */
export interface Callable {
  call(method: string, params?: unknown): Promise<unknown>;
}

/**
 * One read's outcome: an answer, or a failure — **never collapsed into "nothing"**.
 *
 * The family's members **reject** on failure rather than resolving an envelope, so the rejection is
 * the failure signal and a resolved value is the answer. An earlier consumer of this API tested
 * `envelope?.ok === true` and therefore read every *successful* call as a failure — the defect this
 * type exists to make unrepeatable.
 */
export type Read<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly reason: string };

/**
 * Why this build cannot display a loop, stated where the code would otherwise pretend to.
 *
 * The plugin was asked to render the harness's three surfaces: subagents, goals/plan, and loop
 * status. The first two are reachable. The third is not, and it is worth being exact about why,
 * because "dynamic loops are refused" is a *smaller* limitation than the one that actually holds:
 *
 * - A `loop` event is **CADRE-authored**. It is minted by the daemon's own state
 *   (`state.publish_loop`) and put on the session's in-memory numbered stream. Nothing writes it to
 *   the vendor's transcript file.
 * - `plugin.data.sessions.events` forwards to `session.history`, which reads **the vendor's
 *   transcript file**. It never reads the daemon's ring.
 * - There is **no `plugin.data.*` member** that reads automation, and the whole family is
 *   read-only — `PLUGIN_DATA_EFFECTS` has no write in it.
 *
 * So a loop is unreachable for *every* source, not only for the self-paced mode the alpha refuses
 * (`crates/cadre-daemon/src/automation_ops.rs`, #752). Drawing a loop section would mean drawing it
 * empty on every session, which is the capability-this-build-does-not-have that this plugin exists
 * to avoid claiming. The section is therefore **absent**, and this constant is what a reader finds
 * instead of a silently missing feature.
 */
export const LOOP_IS_UNREACHABLE =
  "no plugin.data method exposes a session's loop, and a loop event is never written to the transcript";

/** Everything the section draws, and every reason it might draw less. */
export interface CoreData {
  readonly subagents: Read<readonly SubagentRow[]>;
  readonly plan: Read<readonly PlanEntry[] | undefined>;
  /** The plan walk stopped at its page bound without reaching the start of the session. */
  readonly planPartial: boolean;
  /**
   * The plan was found on a page the host had to clamp, so it may be **superseded**.
   *
   * A separate flag from {@link planPartial} because the two are different doubts: `planPartial` is
   * about pages this panel did not read, and this is about events the *host* dropped from a page it
   * did read. See issue #1162 — a superseded plan reads exactly like the current one.
   */
  readonly planStale: boolean;
  /**
   * No plan yet, and the host is still reading this session's history in the background
   * (`plugin.data.sessions.plan` answered `history: "reading"`), so one may still turn up. The view
   * says so and asks again after {@link PLAN_READING_RETRY_MS}.
   */
  readonly planReading: boolean;
  /**
   * The host cut the plan to fit the bridge (`truncated` on `plugin.data.sessions.plan`): long
   * entries are shortened and entries past the budget left out, so the checklist and its count are
   * not the whole plan. Drawn as a note under it.
   */
  readonly planTruncated: boolean;
}

/**
 * Read everything the section needs, for the session the host bound this frame to.
 *
 * `sessionId === undefined` is the ordinary case for a frame that opened before the host finished
 * binding it, and it is **not** reported as a failure: nothing was read, so nothing is claimed. The
 * body says the section is not bound yet.
 */
export async function readCore(
  bridge: Callable,
  sessionId: string | undefined,
  options: { stopped?: () => boolean } = {},
): Promise<CoreData | undefined> {
  if (sessionId === undefined) return undefined;
  const stopped = options.stopped ?? (() => false);
  const [subagents, plan] = await Promise.all([readSubagents(bridge, sessionId), readPlan(bridge, sessionId, stopped)]);
  return { subagents, plan: plan.plan, planPartial: plan.partial, planStale: plan.stale, planReading: plan.reading === true, planTruncated: plan.truncated === true };
}

async function call(bridge: Callable, method: string, params: unknown): Promise<Read<unknown>> {
  try {
    const value = await bridge.call(method, params);
    return { ok: true, value };
  } catch (error) {
    // Never the error's own text: it may carry a machine path or a stack frame, and it is the
    // host's sentence rather than this panel's. The panel writes its own.
    void error;
    return { ok: false, reason: "refused" };
  }
}

/**
 * The session's subagents.
 *
 * The host answers with a bare array (`PluginSubagent[]`), so a value that is not an array is a
 * shape this frame does not understand rather than an empty list — reported as a failure, because
 * "the host sent something I cannot read" and "there are none" are different sentences and only one
 * of them is true.
 */
async function readSubagents(bridge: Callable, sessionId: string): Promise<Read<readonly SubagentRow[]>> {
  const answer = await call(bridge, READ_METHODS[0], { sessionId });
  if (!answer.ok) return answer;
  if (!Array.isArray(answer.value)) return { ok: false, reason: "unreadable" };
  const rows: SubagentRow[] = [];
  for (const raw of answer.value) {
    const row = raw as SubagentRow | undefined;
    if (row === undefined || row === null || typeof row !== "object") continue;
    if (typeof row.sessionId !== "string" || typeof row.name !== "string") continue;
    rows.push({ ...row, status: typeof row.status === "string" ? row.status : "done" });
  }
  return { ok: true, value: orderRows(rows) };
}

/**
 * The session's newest plan, walked back through its history.
 *
 * **A plan is a replacement event, so the newest one is the whole plan.** Pages come back
 * newest-region-first (`session.history`'s cursor pages *further back*), so the first page that
 * holds a `plan` holds the newest one — an older page cannot hold a newer plan, and the walk stops
 * there. Within a page the events are the file's own order (oldest first), so the **last** `plan` in
 * the page is the newest in it.
 *
 * "Found" is therefore definitive and "not found" is not, which is the whole of `partial`:
 *
 * - **a plan on any page** — it is the newest, whether it took one page or five. Not partial.
 * - **the start of the conversation reached with no plan** — there is none. Not partial.
 * - **the page bound exhausted with no plan** — there may be one further back. Partial, and the
 *   panel says the history was not read to the start rather than stating there is no plan.
 * - **a page refused** — a fact about the machine, reported as a failure rather than as an answer.
 */
async function readPlan(
  bridge: Callable,
  sessionId: string,
  stopped: () => boolean,
): Promise<{ plan: Read<readonly PlanEntry[] | undefined>; partial: boolean; stale: boolean; reading?: boolean; truncated?: boolean }> {
  /*
    **The host's own answer first.** `plugin.data.sessions.plan` reads the plan from what the host
    holds — the live stream and the history its background reader pages in — and says how much of the
    history that is. That is the same plan the built-in Goals list draws, and it is not bounded by
    this panel's page walk. Only when the host cannot answer (a build that predates the member, or a
    session nothing is reading) does the panel walk the transcript itself.
  */
  const hosted = await call(bridge, READ_METHODS[2], { sessionId });
  if (hosted.ok) {
    const answer = hostedPlan(hosted.value);
    if (answer !== undefined) return answer;
  }
  return walkPlan(bridge, sessionId, stopped);
}

/**
 * Read a `plugin.data.sessions.plan` answer, or `undefined` when it does not settle the question —
 * an unreadable shape, or a session the host is not reading (`history: "unread"`), where the walk
 * is the better answer.
 */
export function hostedPlan(value: unknown): { plan: Read<readonly PlanEntry[] | undefined>; partial: boolean; stale: boolean; reading?: boolean; truncated?: boolean } | undefined {
  if (value === null || typeof value !== "object") return undefined;
  const answer = value as { entries?: unknown; history?: unknown; truncated?: unknown };
  if (answer.entries !== undefined) {
    // A plan the host holds is the newest the session has, whatever the history coverage.
    const entries = planFromPage({ events: [{ event: { kind: "plan", data: { entries: answer.entries } } }], hasMore: false });
    if (entries?.kind !== "plan") return undefined;
    return { plan: { ok: true, value: entries.entries }, partial: false, stale: false, ...(answer.truncated === true ? { truncated: true } : {}) };
  }
  switch (answer.history) {
    case "complete":
      return { plan: { ok: true, value: undefined }, partial: false, stale: false };
    case "reading":
      return { plan: { ok: true, value: undefined }, partial: false, stale: false, reading: true };
    case "partial":
      return { plan: { ok: true, value: undefined }, partial: true, stale: false };
    default:
      return undefined;
  }
}

/** The page walk: the newest plan in at most {@link MAX_EVENT_PAGES} pages of the transcript. */
async function walkPlan(
  bridge: Callable,
  sessionId: string,
  stopped: () => boolean,
): Promise<{ plan: Read<readonly PlanEntry[] | undefined>; partial: boolean; stale: boolean }> {
  let cursor: string | undefined;
  /*
    **The clamp's doubt accumulates across the walk, and that is the whole of `clamped`.**

    A page the host had to clamp may have dropped a *newer* plan than anything it kept — and the
    doubt does not stay on that page. Reading further back cannot answer it, because the pages behind
    it are older still: a plan found on page 2 is not the newest if page 1 dropped one. So a walk
    that has seen any clamped page reports staleness for whatever it eventually returns, and a walk
    that reaches the start of the conversation after a clamped page has **not** earned the right to
    say "there is no plan" — the dropped events may have held one.
  */
  let clamped = false;
  for (let page = 0; page < MAX_EVENT_PAGES; page += 1) {
    // **The frame is gone, so the walk stops.** Nothing will draw the answer, and the request would
    // cross the bridge for a document that has been torn down. Checked before every page rather than
    // once around the loop: the interesting moment is *between* two pages, which is exactly when a
    // reader closes the card.
    if (stopped()) return { plan: { ok: true, value: undefined }, partial: false, stale: false };
    const answer = await call(bridge, READ_METHODS[1], cursor === undefined ? { sessionId } : { sessionId, cursor });
    if (!answer.ok) return { plan: answer as Read<never>, partial: false, stale: clamped };
    const read = planFromPage(answer.value);
    // **An unreadable page is not an absence.** It reaches the panel as a failure, because "this
    // build cannot read the answer" and "the session has no plan" are different claims and only one
    // of them is true. Without this the walk would treat a page it did not understand as the start
    // of the conversation and state the absence with total confidence.
    if (read === undefined) return { plan: { ok: false, reason: "unreadable" }, partial: false, stale: clamped };
    // **The page's own clamp, whatever the page turned out to be.** Not only where a plan survived:
    // a page that kept no plan dropped more, and one that reached the start after dropping events
    // cannot support an absence either.
    if (read.clamped) clamped = true;
    if (read.kind === "plan" || read.kind === "plan-stale") {
      return { plan: { ok: true, value: read.entries }, partial: false, stale: clamped };
    }
    // `end` is the start of the conversation. It is the one case where "the session has no plan" is
    // earned — **unless** a page on the way here was clamped, in which case the events that went may
    // have held one, and the honest answer is uncertainty rather than absence.
    if (read.kind === "end") return { plan: { ok: true, value: undefined }, partial: false, stale: clamped };
    cursor = read.cursor;
  }
  // Out of pages with no plan found: there may be one further back, and the panel says so.
  return { plan: { ok: true, value: undefined }, partial: true, stale: clamped };
}
