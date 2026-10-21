/**
 * The Core section's frame document.
 *
 * # What this file is, and what it is not
 *
 * It is a **plain DOM builder**, not a component tree: a frame is a standalone document inside a
 * sandboxed iframe, so there is no React here and no host CSS — the host draws the section's card
 * and its chrome, and this owns only what is inside them. Every class it sets is namespaced
 * `core-` for the same reason.
 *
 * # It renders; it does not run
 *
 * The harness's three surfaces are *displayed* here and nothing else. No agent is spawned, no loop
 * is started, no goal is bound, and no method this panel calls has an effect — the whole
 * `plugin.data.*` family is read-only. A control that changed something would need a host method
 * that does not exist, and the section is shaped so it has nothing to press: the only interactive
 * element is a fold, which is local to this document.
 *
 * # A refused read is drawn, not hidden
 *
 * Each surface draws its own state, and the panel renders whatever answered. "No subagents" and
 * "the subagent read was refused" are different sentences because they are different facts.
 */

import type { CadreBridge } from "@cadre/plugin-frame-runtime";
import { LOOP_IS_UNREACHABLE, PLAN_READING_RETRY_MS, readCore, type CoreData } from "./model.js";
import { subagentGroups, groupOf, type PlanEntry, type SubagentRow, type SubagentsView } from "./contract.js";
import { coreDocument, formatElapsed, type NativeCoreState } from "./native.js";

/** The two locales this frame carries strings for, keyed by the BCP 47 tag the host pushes. */
type Locale = "en" | "zh-CN";

/**
 * This frame's own strings.
 *
 * **Bundled, not fetched, and that is the contract** — a frame is an opaque origin that can fetch
 * nothing. The host pushes a locale *tag* (`init.locale`, then `cadre-plugin-bridge.locale.changed`)
 * and never strings, so the catalogs travel inside this document. The rule the host states for a
 * plugin's translated data (`PluginSettingField.labels`) is the same rule here: a frame translates
 * itself.
 */
const STRINGS: Record<Locale, Record<string, string>> = {
  en: {
    subagents: "Subagents",
    plan: "Goals",
    loop: "Loop",
    planProgress: "{{done}}/{{total}}",
    moreRunning: "{{count}} more running agents",
    moreRunningOne: "{{count}} more running agent",
    moreDone: "{{count}} more completed agents",
    moreDoneOne: "{{count}} more completed agent",
    noSubagents: "This session has no subagents.",
    subagentsRefused: "The subagents of this session could not be read.",
    noPlan: "This session has no plan.",
    planRefused: "The plan of this session could not be read.",
    planPartial: "The session's history was not read to the start, so an older plan may exist.",
    planReading: "Reading this session's history for its plan…",
    planTruncated: "This plan was shortened to fit this section; the full plan is in the chat.",
    planStale: "This plan may have been superseded: the host dropped events from the page it was read from.",
    notBound: "This section is not bound to a session yet.",
    unreadable: "The host answered with a shape this section cannot read.",
    toolCalls: "{{count}} tools",
    tokens: "{{count}} tokens",
    statusRunning: "running",
    statusDone: "done",
    statusFailed: "failed",
  },
  "zh-CN": {
    subagents: "子代理",
    plan: "目标",
    loop: "循环",
    planProgress: "{{done}}/{{total}}",
    moreRunning: "还有 {{count}} 个运行中的子代理",
    moreRunningOne: "还有 {{count}} 个运行中的子代理",
    moreDone: "还有 {{count}} 个已完成的子代理",
    moreDoneOne: "还有 {{count}} 个已完成的子代理",
    noSubagents: "此会话没有子代理。",
    subagentsRefused: "无法读取此会话的子代理。",
    noPlan: "此会话没有计划。",
    planRefused: "无法读取此会话的计划。",
    planPartial: "未读取到此会话历史的最前面，可能还有更早的计划。",
    planReading: "正在读取此会话的历史以查找计划…",
    planTruncated: "此计划为适应本区块已被截短，完整计划见对话。",
    planStale: "此计划可能已被取代：宿主机在返回该页时丢弃了部分事件。",
    notBound: "此区块尚未绑定到会话。",
    unreadable: "宿主机返回了本区块无法读取的数据结构。",
    toolCalls: "{{count}} 次工具调用",
    tokens: "{{count}} 个令牌",
    statusRunning: "运行中",
    statusDone: "已完成",
    statusFailed: "已失败",
  },
};

/**
 * The locale to draw with, from a tag the host pushed.
 *
 * Exact tag first, then the primary subtag, which is the resolution the host itself applies to a
 * plugin's translated data. A tag this frame has no catalog for falls back to English rather than
 * to keys, so an unknown locale shows real words in the wrong language instead of identifiers.
 */
function localeFor(tag: string | undefined): Locale {
  if (tag === undefined) return "en";
  if (tag === "zh-CN" || tag === "zh") return "zh-CN";
  if (tag.startsWith("zh")) return "zh-CN";
  return "en";
}

/** Fill `{{name}}` placeholders. Deliberately not `Intl`/i18next: a frame has neither. */
function format(template: string, vars: Record<string, string | number> = {}): string {
  return template.replace(/\{\{(\w+)\}\}/g, (whole, name: string) => (name in vars ? String(vars[name]) : whole));
}

/**
 * The section, drawn into `host`.
 *
 * Constructed once per frame and disposed on `pagehide`; the host re-creates the frame rather than
 * re-rendering it, so `refresh()` redraws the whole body, which is what a sandboxed document this
 * small can afford.
 */
export class CoreView {
  readonly root: HTMLElement;
  private readonly bridge: Pick<CadreBridge, "call" | "onLocale">;
  private readonly sessionId: string | undefined;
  private locale: Locale;
  private data: CoreData | undefined;
  /** The frame could not start. Held as state so a redraw — a locale push, say — does not clear it. */
  private failed = false;
  /** Which of the section's three states the reader is in. Local to the document; nothing reaches the host. */
  private view: SubagentsView = "default";
  private disposed = false;
  private loading = false;

  /**
   * `publish` hands the host a native panel document (`bridge.renderPanel`), which it draws with the
   * built-in sections' own components -- the way `cadre.git-panel` is drawn. When the host refuses
   * one (an app older than the fields this document uses), the section falls back to drawing itself
   * in this frame, for good: the fallback is what kept the older app showing anything at all.
   */
  constructor(
    host: HTMLElement,
    bridge: Pick<CadreBridge, "call" | "onLocale">,
    sessionId: string | undefined,
    locale: string | undefined,
    private publish?: CadreBridge["renderPanel"],
  ) {
    this.bridge = bridge;
    this.sessionId = sessionId;
    this.locale = localeFor(locale);
    const document = host.ownerDocument;
    this.root = document.createElement("section");
    this.root.className = "core";
    this.root.dataset.testid = "core";
    host.append(this.root);
    // A language change is redrawn in place rather than left to the host's reopen: the frame is
    // already mounted, and the push is the whole reason it does not have to be reopened.
    this.unsubscribe = bridge.onLocale((tag) => {
      const next = localeFor(tag);
      if (next === this.locale) return;
      this.locale = next;
      this.render();
    });
  }

  private readonly unsubscribe: () => void;

  /** Read everything and draw it. Safe to call again; a second call while one is in flight is a no-op. */
  async refresh(): Promise<void> {
    if (this.disposed || this.loading) return;
    if (this.sessionId === undefined) {
      // **No session, no reads.** A `panelSection` is session-scoped, so this is a frame that opened
      // before the host bound it. Saying so beats two failed calls and a blank box.
      this.data = undefined;
      this.render();
      return;
    }
    this.loading = true;
    // Native: say it is reading while it reads, as Git's section does -- unless there is already
    // data on screen, which a refresh keeps rather than blanking.
    if (this.publish !== undefined && this.data === undefined) this.paintNative({ kind: "loading" });
    try {
      // The frame's own liveness, so a walk in flight stops when the section is torn down.
      const data = await readCore(this.bridge, this.sessionId, { stopped: () => this.disposed });
      if (this.disposed) return;
      this.data = data;
      this.render();
      // The host is still reading this session's history: ask again shortly rather than leaving the
      // "reading" line up until somebody presses refresh. One timer at a time, cleared on dispose.
      if (data?.planReading === true && this.retry === undefined) {
        this.retry = setTimeout(() => {
          this.retry = undefined;
          void this.refresh().catch(() => this.showFailure());
        }, PLAN_READING_RETRY_MS);
      }
    } finally {
      this.loading = false;
    }
  }

  /** The pending re-read while the host is still reading history. See {@link refresh}. */
  private retry: ReturnType<typeof setTimeout> | undefined;

  private t(key: string, vars?: Record<string, string | number>): string {
    return format(STRINGS[this.locale][key] ?? STRINGS.en[key] ?? key, vars);
  }

  /** The state the native document shows, or `undefined` while there is nothing to say yet. */
  private nativeState(): NativeCoreState | undefined {
    if (this.failed) return { kind: "failed" };
    if (this.data === undefined) return this.sessionId === undefined ? { kind: "notBound" } : undefined;
    return { kind: "data", data: this.data };
  }

  /**
   * Hand the host `state` as a native document. A refusal is the host saying it cannot draw this
   * shape: the frame stops publishing, clears what it published, and draws itself instead.
   */
  private paintNative(state: NativeCoreState): void {
    const publish = this.publish;
    if (publish === undefined) return;
    void publish(coreDocument(state)).catch(() => {
      if (this.disposed || this.publish !== publish) return;
      this.publish = undefined;
      void publish(null).catch(() => undefined);
      this.render();
    });
  }

  private render(): void {
    if (this.publish !== undefined) {
      // The host draws the section; this frame draws nothing, and a locale push needs no redraw
      // because the host translates the document's keys itself.
      this.root.replaceChildren();
      const state = this.nativeState();
      if (state !== undefined) this.paintNative(state);
      return;
    }
    const document = this.root.ownerDocument;
    // The fold state survives a redraw: an unfold is a reader's decision about the section, not
    // about the data that happened to be on screen when they made it.
    this.root.replaceChildren();
    // **Terminal, and drawn through the same path as everything else.** Setting it as state rather
    // than writing the DOM once matters because `render()` runs again on a locale push: a failure
    // painted directly would be wiped by the next redraw, leaving a blank section for a frame that
    // never started.
    if (this.failed) {
      this.root.append(this.line(document, "core-error", this.t("planRefused")));
      return;
    }
    if (this.data === undefined && this.sessionId === undefined) {
      this.root.append(this.line(document, "core-muted", this.t("notBound")));
      return;
    }
    if (this.data === undefined) return;
    this.renderSubagents(document, this.data);
    this.renderPlan(document, this.data);
  }

  private renderSubagents(document: Document, data: CoreData): void {
    this.root.append(this.heading(document, "subagents", this.t("subagents")));
    if (!data.subagents.ok) {
      this.root.append(this.line(document, "core-error", this.t(data.subagents.reason === "unreadable" ? "unreadable" : "subagentsRefused")));
      return;
    }
    const rows = data.subagents.value;
    if (rows.length === 0) {
      this.root.append(this.line(document, "core-muted", this.t("noSubagents")));
      return;
    }
    const groups = subagentGroups(rows, this.view);
    this.appendGroup(document, groups.running.rows, "running");
    this.appendGroup(document, groups.done.rows, "done");
    /*
      **Two controls, and at most one of them is ever drawn.** With more than a page running, the
      completed group is not drawn at all and the running control is the only one — a reader that
      presses it moves to `allRunning`, which shows every running agent and caps the completed ones.
      From there the completed control appears, and pressing it reaches `all`, where **nothing is
      folded and no control is drawn at all**.
    */
    if (groups.moreRunning !== undefined) {
      this.appendMore(document, "running", groups.moreRunning, "allRunning");
    } else if (groups.moreDone !== undefined) {
      this.appendMore(document, "done", groups.moreDone, "all");
    }
  }

  private appendGroup(document: Document, rows: readonly SubagentRow[], group: string): void {
    if (rows.length === 0) return;
    const list = document.createElement("ul");
    list.className = "core-rows";
    list.dataset.group = group;
    for (const row of rows) list.append(this.subagentRow(document, row));
    this.root.append(list);
  }

  private appendMore(document: Document, group: string, count: number, next: SubagentsView): void {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "core-more";
    button.dataset.testid = `core-more-${group}`;
    const key = group === "running" ? (count === 1 ? "moreRunningOne" : "moreRunning") : count === 1 ? "moreDoneOne" : "moreDone";
    button.textContent = this.t(key, { count });
    button.addEventListener("click", () => {
      this.view = next;
      this.render();
    });
    this.root.append(button);
  }

  private subagentRow(document: Document, row: SubagentRow): HTMLElement {
    const li = document.createElement("li");
    const group = groupOf(row.status);
    li.className = "core-row";
    li.dataset.status = row.status;
    li.dataset.testid = "core-subagent";
    const dot = document.createElement("span");
    dot.className = `core-dot core-dot-${group}`;
    dot.setAttribute("aria-hidden", "true");
    const name = document.createElement("span");
    name.className = "core-row-name";
    name.textContent = row.description ?? row.name;
    li.append(dot, name);
    // The status word, for a reader who gets neither the dot's colour nor its meaning.
    const word = document.createElement("span");
    word.className = "core-sr";
    word.textContent = group === "running" ? this.t("statusRunning") : group === "failed" ? this.t("statusFailed") : this.t("statusDone");
    li.append(word);
    /*
      **The live columns, in the card's own order.** `toolCalls`, `durationMs` and `totalTokens` all
      come off the host's join with the live `subagent` fold (#1160), so they are current rather
      than a snapshot — which is what makes them worth drawing at all.
    */
    const meta = [
      row.activity,
      row.toolCalls === undefined ? undefined : this.t("toolCalls", { count: row.toolCalls }),
      row.durationMs === undefined ? undefined : formatElapsed(row.durationMs),
      row.totalTokens === undefined ? undefined : this.t("tokens", { count: row.totalTokens }),
    ].filter((part): part is string => part !== undefined && part !== "");
    if (meta.length > 0) {
      const aside = document.createElement("span");
      aside.className = "core-row-meta";
      aside.textContent = meta.join(" · ");
      li.append(aside);
    }
    return li;
  }

  private renderPlan(document: Document, data: CoreData): void {
    this.root.append(this.heading(document, "plan", this.t("plan")));
    if (!data.plan.ok) {
      // "The host answered with a shape I cannot read" and "the machine refused" are different
      // failures, and the README promises the first one says so.
      this.root.append(this.line(document, "core-error", this.t(data.plan.reason === "unreadable" ? "unreadable" : "planRefused")));
      return;
    }
    const entries = data.plan.value;
    /*
      **Three outcomes, and they say three different things.** The host's page can hold a plan, hold
      an empty plan, or hold neither — and `planPartial` separates the last into "the session has
      none" from "this panel did not read far enough to know".
    */
    if (entries !== undefined && entries.length === 0) {
      // `entries: []` is the protocol's *the plan is now empty* — a state the agent reported, not an
      // absence to explain. The built-in section draws nothing for it, and a heading over an empty
      // list would be chrome saying nothing.
      this.root.querySelector('[data-testid="core-heading-plan"]')?.remove();
      // **Unless the page was clamped.** Then "empty" may be an artefact of the host dropping the
      // events that held a newer plan, and hiding it silently would present a guess as a fact. The
      // caveat stays, and it is the whole of what is drawn.
      if (data.planStale) this.root.append(this.line(document, "core-note", this.t("planStale")));
      return;
    }
    if (entries === undefined) {
      /*
        **No plan, and the two reasons are not the same claim.** Past the page bound the panel does
        not know whether one exists, so it must not say "there is no plan" — an earlier version drew
        both sentences together, which reads as certainty and hedge at once.
      */
      this.root.append(this.line(document, "core-muted", this.t(data.planReading ? "planReading" : data.planPartial ? "planPartial" : "noPlan")));
      return;
    }
    const done = entries.filter((entry) => entry.status === "completed").length;
    const count = document.createElement("span");
    count.className = "core-count";
    count.textContent = this.t("planProgress", { done, total: entries.length });
    this.root.querySelector('[data-testid="core-heading-plan"]')?.append(count);
    const list = document.createElement("ol");
    list.className = "core-rows core-plan";
    list.dataset.testid = "core-plan";
    // The first in-progress entry is the current one, and only one is highlighted even if the agent
    // marked several: the same rule the built-in card applies, so the two agree on where to look.
    const current = entries.findIndex((entry) => entry.status === "in_progress");
    entries.forEach((entry, index) => list.append(this.planRow(document, entry, index === current)));
    this.root.append(list);
    if (data.planStale) this.root.append(this.line(document, "core-note", this.t("planStale")));
    if (data.planTruncated) this.root.append(this.line(document, "core-note", this.t("planTruncated")));
  }

  private planRow(document: Document, entry: PlanEntry, isCurrent: boolean): HTMLElement {
    const li = document.createElement("li");
    li.className = "core-row core-plan-item";
    li.dataset.status = entry.status;
    li.dataset.testid = "core-plan-item";
    if (isCurrent) {
      li.classList.add("core-plan-current");
      li.setAttribute("aria-current", "step");
    }
    if (entry.status === "completed") li.classList.add("core-plan-done");
    const mark = document.createElement("span");
    mark.className = "core-mark";
    mark.setAttribute("aria-hidden", "true");
    mark.textContent = entry.status === "completed" ? "✓" : isCurrent ? "◉" : "○";
    const text = document.createElement("span");
    // Model output: text only, never markup.
    text.textContent = entry.content;
    li.append(mark, text);
    return li;
  }

  private heading(document: Document, testId: string, text: string): HTMLElement {
    const el = document.createElement("h4");
    el.className = "core-heading";
    el.dataset.testid = `core-heading-${testId}`;
    el.textContent = text;
    return el;
  }

  private line(document: Document, className: string, text: string): HTMLElement {
    const el = document.createElement("p");
    el.className = className;
    el.textContent = text;
    return el;
  }

  /**
   * The frame could not start at all: the handshake never landed, or a read threw where this panel
   * promised it would not. Drawn rather than left to the console, because a blank section is the one
   * outcome a reader cannot tell from "there is nothing to show".
   */
  showFailure(): void {
    if (this.disposed) return;
    this.failed = true;
    this.render();
  }

  dispose(): void {
    this.disposed = true;
    if (this.retry !== undefined) clearTimeout(this.retry);
    this.retry = undefined;
    this.unsubscribe();
    this.root.remove();
  }
}

/** Re-exported so a test can assert the boundary this panel documents rather than restating it. */
export { LOOP_IS_UNREACHABLE, formatElapsed };
