/**
 * The Git section's frame document.
 *
 * # What this file is, and what it is not
 *
 * It is a **plain DOM builder**, not a component tree: a frame is a standalone document inside a
 * sandboxed iframe, so there is no React here and no host CSS — the host draws the section's card
 * and its chrome, and this owns only what is inside them (`PluginContributionPanelSection`). Every
 * class it sets is namespaced `git-panel-` for the same reason.
 *
 * # Reading is `plugin.data.*`, and nothing else
 *
 * Three calls, all over the bridge: `plugin.data.vcs.summary` for the branch and the changes,
 * `plugin.data.vcs.remote` for `gh`'s view, and `plugin.data.sessions.events` for the session's own
 * `pr` records. The host decides whether this frame may make each of them — the manifest declares
 * `data:sessions` and `data:git`, and a method outside the declaration is refused by the host rather
 * than by anything here. This file never sees a path, never runs a command, and never writes.
 *
 * # A refused read is drawn, not hidden
 *
 * Every one of the three can fail: `gh` is absent, a machine is unreachable, the session has no
 * checkout. Those are different facts and a single "could not load" would erase the difference —
 * so each section draws its own state, and the panel as a whole renders with whatever answered.
 */

import type { CadreBridge } from "@cadre/plugin-frame-runtime";
import { ghSilentWithSessionPrs, reconcilePrs, type GitAnswers } from "./model.js";
import type { RepoSummary, SessionPrEvent } from "./contract.js";

/** The three bridge methods this panel reads. Named as constants so a test can assert the set. */
export const READ_METHODS = ["plugin.data.vcs.summary", "plugin.data.vcs.remote", "plugin.data.sessions.events"] as const;

/**
 * One read's outcome: an answer, or a failure — **never collapsed into "nothing"**.
 *
 * An earlier version returned the value or `undefined`, and the view then drew a timed-out read as
 * "this session has no git information" and a refused one as "no pull requests": a failure
 * presented as a confirmed absence. The two are different facts about different things (the
 * machine, versus the repository), so they stay different until something draws them.
 */
type Read = { readonly ok: true; readonly value: unknown } | { readonly ok: false };

async function read(bridge: Pick<CadreBridge, "call">, method: string, params: unknown): Promise<Read> {
  try {
    const envelope = (await bridge.call(method, params)) as { ok?: boolean; value?: unknown } | undefined;
    return envelope?.ok === true ? { ok: true, value: envelope.value } : { ok: false };
  } catch {
    // A refusal, a timeout or an unreachable machine. The panel keeps drawing what *did* answer.
    return { ok: false };
  }
}

/** How many pages of a session's history this panel will walk for its `pr` records. */
export const MAX_EVENT_PAGES = 5;

/**
 * The `pr` events out of a page of the session's transcript.
 *
 * `sessions.events` answers with the daemon's own shape — a page of events plus a `next` — and the
 * `pr` ones among them are what this reads. Deliberately tolerant: a page whose shape is not what
 * this expects yields no PRs rather than an exception, because a panel that disappears on an
 * unexpected field is worse than one that shows fewer rows.
 */
function prEventsOf(page: unknown): SessionPrEvent[] {
  const events = (page as { events?: unknown })?.events;
  if (!Array.isArray(events)) return [];
  const out: SessionPrEvent[] = [];
  for (const event of events) {
    const e = event as { event?: { kind?: unknown; data?: unknown } } | undefined;
    if (e?.event?.kind !== "pr") continue;
    const data = e.event.data as SessionPrEvent | undefined;
    if (data === undefined || data === null || typeof data !== "object") continue;
    out.push(data);
  }
  return out;
}

/**
 * The section, drawn into `host`.
 *
 * Constructed once per frame and disposed on `pagehide`; the host re-creates the frame rather than
 * re-rendering it, so there is no incremental update path here and no diffing — `refresh()` redraws
 * the whole body, which is what a sandboxed document this small can afford.
 */
export class GitPanelView {
  readonly root: HTMLElement;
  private readonly bridge: Pick<CadreBridge, "call">;
  private readonly sessionId: string | undefined;
  private disposed = false;
  private loading = false;

  constructor(host: HTMLElement, bridge: Pick<CadreBridge, "call">, sessionId: string | undefined) {
    this.bridge = bridge;
    this.sessionId = sessionId;
    const document = host.ownerDocument;
    this.root = document.createElement("section");
    this.root.className = "git-panel";
    this.root.dataset.testid = "git-panel";
    host.append(this.root);
  }

  /** Read everything and draw it. Safe to call again; a second call while one is in flight is a no-op. */
  async refresh(): Promise<void> {
    if (this.disposed || this.loading) return;
    const sessionId = this.sessionId;
    if (sessionId === undefined) {
      // **No session, no reads.** A `panelSection` is session-scoped, so this is a frame that opened
      // before the host bound it to one. Saying so is better than three failed calls and a blank box.
      this.render([], undefined, false, undefined, false);
      return;
    }
    this.loading = true;
    try {
      const [summary, remote, history] = await Promise.all([
        read(this.bridge, READ_METHODS[0], { sessionId }),
        read(this.bridge, READ_METHODS[1], { sessionId }),
        this.sessionPrs(sessionId),
      ]);
      if (this.disposed) return;
      const answers: GitAnswers = {
        remote: remote.ok ? (remote.value as GitAnswers["remote"]) : undefined,
        sessionPrs: history.prs,
      };
      // `gh` failing to answer at all is the same uncertainty as `gh` reporting itself unavailable:
      // a session-only row cannot then be read as closed, so the hedge covers both.
      const ghSilent = ghSilentWithSessionPrs(answers) || (!remote.ok && history.prs.length > 0);
      this.render(reconcilePrs(answers), summary, remote.ok, history, ghSilent);
    } finally {
      this.loading = false;
    }
  }

  /**
   * The session's `pr` records, walking back through its history by the daemon's opaque cursor.
   *
   * **Every page, up to {@link MAX_EVENT_PAGES}.** One page was read before, so a PR outside it —
   * exactly the merged one `gh` no longer lists — vanished, and with nothing else to draw the panel
   * said "No pull requests". Walking is bounded because a page is byte-clamped for the bridge and a
   * long session has many; past the bound the panel says the history was not read to the start
   * rather than implying it was.
   */
  private async sessionPrs(sessionId: string): Promise<{ prs: SessionPrEvent[]; ok: boolean; complete: boolean }> {
    const prs: SessionPrEvent[] = [];
    let cursor: string | undefined;
    for (let page = 0; page < MAX_EVENT_PAGES; page++) {
      const answer = await read(this.bridge, READ_METHODS[2], cursor === undefined ? { sessionId } : { sessionId, cursor });
      if (this.disposed) return { prs, ok: true, complete: false };
      if (!answer.ok) return { prs, ok: page > 0, complete: false };
      prs.push(...prEventsOf(answer.value));
      const value = answer.value as { hasMore?: unknown; cursor?: unknown } | undefined;
      if (value?.hasMore !== true || typeof value.cursor !== "string") return { prs, ok: true, complete: true };
      cursor = value.cursor;
    }
    return { prs, ok: true, complete: false };
  }

  private render(
    prs: ReturnType<typeof reconcilePrs>,
    summaryRead: Read | undefined,
    remoteOk: boolean,
    history: { ok: boolean; complete: boolean } | undefined,
    ghSilent: boolean,
  ): void {
    const summary = summaryRead?.ok === true ? (summaryRead.value as RepoSummary | undefined) : undefined;
    const document = this.root.ownerDocument;
    this.root.replaceChildren();

    // The branch and what is uncommitted, when a repository answered at all.
    if (summaryRead === undefined) {
      this.root.append(this.line(document, "git-panel-muted", "This section is not bound to a session yet."));
    } else if (!summaryRead.ok) {
      this.root.append(this.line(document, "git-panel-error", "Could not read this session's git information."));
    } else if (summary === undefined || (summary as { notRepo?: unknown }).notRepo === true) {
      this.root.append(this.line(document, "git-panel-muted", "This session is not in a git repository."));
    } else {
      const head = summary.detachedSha !== undefined
        ? `detached at ${summary.detachedSha}`
        : (summary.branch ?? "");
      const parts = [head, summary.isWorktree === true ? "worktree" : "", aheadBehind(summary)].filter((part) => part !== "");
      if (parts.length > 0) this.root.append(this.line(document, "git-panel-ref", parts.join(" · ")));

      const changes = summary.changes ?? [];
      if (changes.length > 0) {
        this.root.append(this.line(
          document,
          "git-panel-changes",
          `${changes.length} changed${summary.changesTruncated === true ? "+" : ""}`,
        ));
      }
    }

    // The pull requests, each row marked with the source that asserted it.
    this.root.append(this.heading(document, "Pull requests"));
    if (prs.length === 0) {
      const certain = remoteOk && history?.ok === true && history.complete;
      this.root.append(this.line(
        document,
        "git-panel-muted",
        certain ? "No pull requests." : "No pull requests found, but not every source could be read.",
      ));
    }
    for (const pr of prs) {
      const row = document.createElement("div");
      row.className = "git-panel-pr";
      row.dataset.sources = [...pr.sources].sort().join("+");
      // **A link only for an `http`/`https` URL, checked here rather than trusted.** The two sources
      // are not validated alike: a session's `pr` event is parsed by `PrData`, which pins the scheme,
      // but `vcs.remote`'s `prs[].url` is a bare `z.string()` straight from `gh` — and a remote is
      // configured by whoever cloned the repository. A `javascript:` URL arriving there would become
      // a clickable surface in a document the user trusts, so the scheme is checked on the one path
      // that reaches an `href`, whichever source the row came from.
      // **Text, not a link — and that is a limit of the API, not a choice.** The frame's sandbox is
      // `allow-scripts` with no `allow-popups`, so an `<a target="_blank">` cannot open anything,
      // and the bridge offers no host method to open an external URL on a frame's behalf. A link
      // that does nothing when clicked is worse than an honest one that is not offered. The URL is
      // shown in full instead — checked by `safeHttpUrl`, since `gh`'s is an unvalidated string —
      // so a person can copy it. Reported upstream as a gap: see this package's README.
      const label = document.createElement("span");
      label.className = "git-panel-pr-label";
      label.textContent = pr.label;
      row.append(label);
      const safeUrl = safeHttpUrl(pr.url);
      if (safeUrl !== undefined) row.append(this.line(document, "git-panel-pr-url", safeUrl));
      if (pr.title !== undefined) row.append(this.line(document, "git-panel-pr-title", pr.title));
      // **Which source said so, in words.** `session` alone cannot be read as "closed" — see
      // `ghSilent` below — so the text names the source rather than implying a state.
      row.append(this.line(document, "git-panel-pr-source", sourceText(pr.sources)));
      this.root.append(row);
    }
    if (history !== undefined && history.ok && !history.complete) {
      this.root.append(this.line(document, "git-panel-note", "Only this session's recent history was read for pull requests."));
    }
    if (ghSilent) {
      // The hedge, and the reason the two sources are marked rather than merged: with `gh` silent, a
      // session-only row means "closed" *or* "nobody asked", and this panel cannot tell them apart.
      this.root.append(this.line(
        document,
        "git-panel-note",
        `The forge could not be asked, so a pull request from this session may be open or closed.`,
      ));
    }
  }

  private heading(document: Document, text: string): HTMLElement {
    const el = document.createElement("h4");
    el.className = "git-panel-heading";
    el.textContent = text;
    return el;
  }

  private line(document: Document, className: string, text: string): HTMLElement {
    const el = document.createElement("p");
    el.className = className;
    el.textContent = text;
    return el;
  }

  dispose(): void {
    this.disposed = true;
    this.root.remove();
  }
}

/**
 * `url` when it is an absolute `http:` or `https:` URL, else `undefined`.
 *
 * Parsed with `URL` rather than matched with a prefix regex: a prefix check passes
 * `https:javascript:…`-shaped strings a parser would read differently, and the only question worth
 * answering here is what the *browser* will do with the `href`. `protocol` is what it will do.
 */
export function safeHttpUrl(url: string | undefined): string | undefined {
  if (url === undefined) return undefined;
  try {
    const parsed = new URL(url);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? parsed.href : undefined;
  } catch {
    return undefined;
  }
}

/** `ahead 2 · behind 1`, or `""` when the branch tracks nothing. */
function aheadBehind(summary: RepoSummary): string {
  const parts: string[] = [];
  if (summary.ahead !== undefined) parts.push(`${summary.ahead} ahead`);
  if (summary.behind !== undefined) parts.push(`${summary.behind} behind`);
  return parts.join(", ");
}

/** The sentence a row carries about where it came from. */
export function sourceText(sources: ReadonlySet<"session" | "gh">): string {
  const both = sources.has("session") && sources.has("gh");
  if (both) return "Opened by this session, open now";
  if (sources.has("gh")) return "Open on this branch";
  return "Opened by this session";
}
