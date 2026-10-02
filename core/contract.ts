/**
 * The shapes this frame reads, and the decisions it makes about them.
 *
 * # Why the types are declared here rather than imported
 *
 * A frame is a standalone document served from a plugin package; it imports the bridge runtime and
 * nothing else. Importing `@cadre/protocol` would pull the whole Zod barrel into a sandboxed iframe
 * to describe three objects, and — more to the point — it would let this frame read a shape the
 * *host* has not agreed to send. What a plugin may rely on is the data family's contract, and the
 * fields below are that contract's subset this panel uses.
 *
 * They are written out from the host's own readers rather than guessed, and the two that matter are
 * named where the divergence is:
 *
 * - `plugin.data.sessions.subagents` answers `PluginSubagent[]` — the host's projection, *not* the
 *   protocol's `SubagentData`. It carries `toolCalls` (not `toolUses`) and `activity` (a folded
 *   `summary ?? lastToolName`), and it drops the fields a frame has no use for.
 * - A `plan` reaches this frame as a **transcript event** — `{ kind: "plan", data: { entries } }` —
 *   because there is no plan member on `plugin.data.*`. See `model.ts` for what that costs.
 *
 * # The decision: a read that failed is drawn, and never drawn as an absence
 *
 * The family's members **reject** on failure; they do not resolve an envelope. A frame that expects
 * `{ ok, value }` therefore tests a field that never exists and reads *every* successful call as a
 * failure — which is what the first consumer of this API does (`cadre.git-panel`'s `read()` tests
 * `envelope?.ok === true` and draws its error copy over a read that worked). This panel takes the
 * rejection as the failure signal and treats a resolved value as the answer.
 *
 * The distinction is kept all the way to the DOM: "this session has no subagents" and "the subagent
 * read was refused" are different sentences, because they are different facts, and a panel that
 * collapses both into an empty list has told the reader something it does not know.
 */

/** One row of the host's `plugin.data.sessions.subagents` projection. */
export interface SubagentRow {
  readonly sessionId: string;
  readonly name: string;
  /** The session row's own state (`alive`/`dead`/…), which is not the agent's status. */
  readonly state?: string;
  /** `running` | `completed` | `failed` | `cancelled`, or a vendor string this build does not know. */
  readonly status: string;
  readonly agentType?: string;
  readonly description?: string;
  /** What it is doing now: its own model-written summary, else the tool it last called. */
  readonly activity?: string;
  readonly toolCalls?: number;
  readonly totalTokens?: number;
  readonly durationMs?: number;
  readonly depth?: number;
  readonly error?: string;
  /**
   * Whether the vendor says this agent can be stopped right now — `subagent.canStop`.
   *
   * **Not rendered, and carried because a reader of this file will look for it.** The built-in
   * Subagents section draws no controls either, and a button here would need a host method that does
   * not exist: every member of `plugin.data.*` is a read (`PLUGIN_DATA_EFFECTS` has no write in it),
   * so a frame that offered "stop" could not honour the click. Forwarded by the host since #1160
   * precisely so a *display* can decide what to offer — and what this display offers is nothing,
   * which is why the field is documented rather than drawn.
   */
  readonly canStop?: boolean;
  /** Whether the vendor says this agent can be moved to the background now. See {@link canStop}. */
  readonly canBackground?: boolean;
}

/** One entry of a `plan` event's payload, as the protocol writes it. */
export interface PlanEntry {
  readonly content: string;
  readonly status: string;
  readonly priority?: string;
}

/**
 * One event of a `plugin.data.sessions.events` page.
 *
 * Only the two fields this frame reads. A page is the daemon's own transcript page, whose events are
 * the *vendor's* records, and widening this type to describe one would be claiming knowledge of a
 * shape this panel has no business depending on.
 */
export interface HistoryEvent {
  readonly event?: { readonly kind?: string; readonly data?: unknown };
}

/**
 * Whether a row is one of the three states the built-in section draws.
 *
 * The host's `status` is an **open** enum: a vendor this build does not know sends a word the
 * protocol never named, and the honest rendering of an unknown status is neither "running" nor
 * "done" — it is a third thing that says so. Everything not running and not one of the two named
 * failures is grouped as **finished**, which is the conservative direction: a row that has stopped
 * moving must not be counted among the agents still working.
 */
export type SubagentGroup = "running" | "done" | "failed";

export function groupOf(status: string): SubagentGroup {
  if (status === "running") return "running";
  if (status === "failed" || status === "cancelled") return "failed";
  return "done";
}

/**
 * How many rows of each group the section draws before it folds the rest behind a count.
 *
 * **Five, matching the built-in section's own page** (`SUBAGENT_PAGE` in the card's model), because
 * this section and the built-in one are read side by side by anyone comparing them, and two
 * different fold points would read as one of them being wrong.
 */
export const SUBAGENT_PAGE = 5;

/**
 * How many pages of a session's history this panel walks looking for its newest `plan`.
 *
 * A plan is a *replacement* event, so the newest one is the whole plan and the walk only has to
 * find it. Five pages is the reference consumer's bound for the same reason (`MAX_EVENT_PAGES`),
 * and past it the panel says the history was not read to the start rather than implying there is
 * no plan.
 */
export const MAX_EVENT_PAGES = 5;

/**
 * One page of history, as this frame needs to read it.
 *
 * **Three outcomes rather than a value-or-nothing, and that is the whole point of the type.** The
 * host can answer a page that holds no plan, a page that holds one, or a page that says there is
 * more behind it — and, separately, it can answer something this build cannot read at all. Folding
 * the last case into the first is how a panel ends up stating "there is no plan" about a page it
 * never understood; an unreadable answer is not evidence of an absence.
 */
export type PageRead =
  | { readonly kind: "plan"; readonly entries: readonly PlanEntry[]; readonly clamped: boolean }
  | { readonly kind: "more"; readonly cursor: string; readonly clamped: boolean }
  | { readonly kind: "end"; readonly clamped: boolean }
  /**
   * A page that holds a plan, and **cannot be trusted to hold the newest one**.
   *
   * `clampHistoryPage` fits a page inside the frame's envelope by walking it from the *oldest* end
   * and keeping what fits, so an over-budget page keeps older events and drops newer ones — and it
   * reports only a *count* (`skipped`), never which ones went. A plan is a replacement, so a
   * superseded plan in that page reads exactly like the current one, and a panel that took it would
   * show a checklist the agent abandoned (issue #1162).
   *
   * The page is not useless: it is a page whose newest plan the frame cannot vouch for. So the
   * entries travel — an older plan is closer to the truth than no plan — and the frame says they may
   * be stale rather than presenting them as current.
   */
  | { readonly kind: "plan-stale"; readonly entries: readonly PlanEntry[]; readonly clamped: true };

/**
 * Read one page for a plan, or `undefined` when the page is not a shape this frame can read.
 *
 * **`entries` must be an array, and an event that is not is skipped rather than coerced.** The card
 * makes the same decision for the same reason: `PlanData` defines an empty `entries` as *the plan is
 * now empty*, so a malformed payload read as `[]` would clear a plan the agent never cleared. A
 * skipped event leaves the last good plan standing, which is the failure that reads as "nothing
 * changed" rather than as a state the daemon never reported.
 *
 * The newest plan in a page wins: a `plan` is a replacement event, so the last one is the whole
 * plan. Within a page the events are the file's own order, oldest first.
 */
export function planFromPage(page: unknown): PageRead | undefined {
  if (page === null || typeof page !== "object") return undefined;
  const events = (page as { events?: unknown }).events;
  if (!Array.isArray(events)) return undefined;
  let newest: readonly PlanEntry[] | undefined;
  for (const event of events) {
    const e = event as HistoryEvent | undefined;
    if (e?.event?.kind !== "plan") continue;
    const data = e.event.data as { entries?: unknown } | undefined;
    if (data === undefined || data === null || typeof data !== "object") continue;
    if (!Array.isArray(data.entries)) continue;
    const entries: PlanEntry[] = [];
    for (const raw of data.entries) {
      const entry = raw as { content?: unknown; status?: unknown; priority?: unknown } | undefined;
      if (entry === undefined || entry === null || typeof entry !== "object") continue;
      if (typeof entry.content !== "string") continue;
      entries.push({
        content: entry.content,
        status: typeof entry.status === "string" ? entry.status : "pending",
        ...(typeof entry.priority === "string" ? { priority: entry.priority } : {}),
      });
    }
    newest = entries;
  }
  /*
    **Whether the host clamped *this page*, computed once and attached to whichever outcome it is.**
    A clamp drops events from the tail, so its doubt does not belong only to a page that kept a plan:
    a page that kept none has dropped *more*, and a page that reached the start of the conversation
    after dropping some cannot honestly report an absence. Reporting it here is what lets the walk
    accumulate it — an earlier version computed it only inside the plan branch, so a clamped page
    with no plan lost the fact entirely (found in review).
  */
  const skipped = (page as { skipped?: unknown }).skipped;
  const clamped = typeof skipped === "number" && skipped > 0;

  if (newest !== undefined) {
    // `skipped` is the only signal, and it is honest about being incomplete: it counts events the
    // clamp passed over, and *any* of them may have been a newer plan.
    return clamped ? { kind: "plan-stale", entries: newest, clamped: true } : { kind: "plan", entries: newest, clamped: false };
  }
  const hasMore = (page as { hasMore?: unknown }).hasMore;
  const cursor = (page as { cursor?: unknown }).cursor;
  // **`hasMore` true without a usable cursor is a contradiction, and the walk must not read it as
  // the end.** It is a page that said there is more and then did not say how to reach it — so the
  // frame cannot tell whether a plan exists behind it, and says so rather than claiming none.
  if (hasMore === true) {
    return typeof cursor === "string" && cursor.length > 0 ? { kind: "more", cursor, clamped } : undefined;
  }
  // `hasMore` absent or false: the page is well-formed and it reached the start of the conversation,
  // which is the one case where "the session has no plan" is an earned claim — unless this page was
  // clamped, which the caller folds in.
  return hasMore === false || hasMore === undefined ? { kind: "end", clamped } : undefined;
}

/**
 * The rows a group draws, and how many are hidden behind the fold.
 *
 * A pure function of (rows, unfolded) so the three states are table-testable rather than read off a
 * render — the same split the card makes between its model and its component, and for the same
 * reason: "why is this row on screen" should be a test, not something a reader reconstructs from a
 * jsdom dump.
 *
 * **The count is always what is not currently shown**, recomputed from the rows rather than stored,
 * so an agent that finishes while the reader is looking at an unfolded list re-counts itself on
 * that render. Nothing here is cached.
 */
export interface GroupView {
  readonly rows: readonly SubagentRow[];
  /** How many are hidden; `undefined` when nothing is. */
  readonly more: number | undefined;
}

/**
 * The three states the reader can be in, matching the built-in section's own view.
 *
 * - `default` — at most {@link SUBAGENT_PAGE} running agents; the rest fold behind a count.
 * - `allRunning` — every running agent, completed ones still capped.
 * - `all` — every row of both groups, and nothing folded.
 */
export type SubagentsView = "default" | "allRunning" | "all";

/** Everything the section draws for its subagents, given the rows and the reader's view. */
export interface SubagentGroups {
  readonly running: GroupView;
  readonly done: GroupView;
  /** A control under the running group, whose label is "N more running agents". */
  readonly moreRunning: number | undefined;
  /** A control under the completed group, whose label is "N more completed agents". */
  readonly moreDone: number | undefined;
}

/**
 * The section's three states, as the rows to draw and the counts under them.
 *
 * **Matched to the built-in section step for step**, because the two are read side by side by
 * anyone comparing the plugin against what they are used to, and a different fold point or a
 * different grouping would read as one of them being wrong. The rules, and the reasons the card's
 * own model gives for them:
 *
 * - Running agents come first and are the only group that can fold the state onwards.
 * - While **more than a page is running**, the completed group is not drawn at all: showing a
 *   handful of them under a full running group would put two controls on one section and two
 *   answers to "what is this list".
 * - A view with nothing left to reveal falls back to `default` rather than being honoured — the
 *   honest answer is the one with the fewest rows hidden.
 */
export function subagentGroups(rows: readonly SubagentRow[], view: SubagentsView): SubagentGroups {
  const running = rows.filter((row) => groupOf(row.status) === "running");
  const done = rows.filter((row) => groupOf(row.status) !== "running");
  const effective: SubagentsView = view === "allRunning" && running.length <= SUBAGENT_PAGE ? "default" : view;

  if (effective === "all") {
    return { running: { rows: running, more: undefined }, done: { rows: done, more: undefined }, moreRunning: undefined, moreDone: undefined };
  }
  if (effective === "allRunning") {
    const more = done.length - SUBAGENT_PAGE;
    return {
      running: { rows: running, more: undefined },
      done: { rows: done.slice(0, SUBAGENT_PAGE), more: more > 0 ? more : undefined },
      moreRunning: undefined,
      moreDone: more > 0 ? more : undefined,
    };
  }
  if (running.length > SUBAGENT_PAGE) {
    return {
      running: { rows: running.slice(0, SUBAGENT_PAGE), more: running.length - SUBAGENT_PAGE },
      done: { rows: [], more: undefined },
      moreRunning: running.length - SUBAGENT_PAGE,
      moreDone: undefined,
    };
  }
  const more = done.length - SUBAGENT_PAGE;
  return {
    running: { rows: running, more: undefined },
    done: { rows: done.slice(0, SUBAGENT_PAGE), more: more > 0 ? more : undefined },
    moreRunning: undefined,
    moreDone: more > 0 ? more : undefined,
  };
}

/**
 * The section's rows, running first then finished, each group in the host's own order.
 *
 * The order the host's `subagentsOf` returns (oldest first by `startedAt`, ties by id), which this
 * frame cannot re-derive — it receives the projection already ordered, and only has to keep the two
 * groups apart. What is happening now must never be the part that folds away.
 */
export function orderRows(rows: readonly SubagentRow[]): readonly SubagentRow[] {
  const rank = (row: SubagentRow): number => (groupOf(row.status) === "running" ? 0 : 1);
  return [...rows].sort((a, b) => rank(a) - rank(b));
}
