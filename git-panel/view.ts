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
import { gitPanelDocument, type NativeGitState } from "./native.js";
import { sessionPrEvidence } from "./history.js";
import { ghSilentWithSessionPrs, reconcilePrs, type GitAnswers } from "./model.js";
import { forgeAnswered, isNotRepo, searchWasExhaustive, summaryOf, type Commit, type RemoteInfo, type RepoSummary, type ReviewContribution, type SessionPrEvent } from "./contract.js";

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

/**
 * Read one `plugin.data.*` method.
 *
 * # The contract: the value resolves bare, a refusal rejects
 *
 * `bridge.call` resolves the reader's own value — no `{ok, value}` envelope, which no host path
 * produces — and **rejects** on a refusal (`cadre-plugin-bridge.error`) or a timeout. So the
 * `catch` is not a safety net around a decoding step: it is the *only* signal that a read failed,
 * and a resolved `undefined` is "the host answered with nothing", not "the read was refused". An
 * earlier version tested a resolved `envelope?.ok === true` here, which is `false` for every reply
 * the host sends — so every read was drawn as a failure (#1116).
 */
async function read(bridge: Pick<CadreBridge, "call">, method: string, params: unknown): Promise<Read> {
  try {
    return { ok: true, value: await bridge.call(method, params) };
  } catch {
    // A refusal, a timeout or an unreachable machine. The panel keeps drawing what *did* answer.
    return { ok: false };
  }
}

/**
 * The legacy `github` arm of `vcs.remote`, as a `RemoteInfo`, when no contribution supplied one.
 *
 * The base daemon still answers `vcs.remote` for github.com (a compatibility facade), so a machine
 * whose GitHub plugin is off or blocked keeps drawing pull requests and issue references from it.
 */
function remoteFromContributions(contributions: readonly ReviewContribution[]): RemoteInfo | undefined {
  for (const contribution of contributions) {
    if (contribution.forge === undefined) continue;
    // `!= null`, not `!== undefined`: the router's JSON spells an absent field `null`.
    const remote: RemoteInfo = {
      ...(contribution.issues?.issues == null ? {} : { issues: contribution.issues.issues }),
      ...(contribution.issues?.referencedNumbers == null ? {} : { referencedNumbers: contribution.issues.referencedNumbers }),
      ...(contribution.unavailable == null ? {} : { unavailable: contribution.unavailable }),
      ...(contribution.forge === "github" ? { github: { owner: "", repo: "" } } : {}),
    };
    return remote;
  }
  return undefined;
}

/** How many pages of a session's history this panel will walk for its `pr` records. */
export const MAX_EVENT_PAGES = 5;

/**
 * The section, drawn into `host`.
 *
 * Constructed once per frame and disposed on `pagehide`; the host re-creates the frame rather than
 * re-rendering it, so there is no incremental update path here and no diffing — `refresh()` redraws
 * the whole body, which is what a sandboxed document this small can afford.
 */
export class GitPanelView {
  readonly root: HTMLElement;
  private readonly bridge: Pick<CadreBridge, "call"> & Partial<Pick<CadreBridge, "extensions">>;
  private readonly sessionId: string | undefined;
  private disposed = false;
  private loading = false;
  private nativePainted = false;
  private nativeState?: NativeGitState;
  private readonly pathActions = new Map<string, string>();
  private readonly reviewTargets = new Map<string, string>();

  constructor(
    host: HTMLElement,
    bridge: Pick<CadreBridge, "call"> & Partial<Pick<CadreBridge, "extensions">>,
    sessionId: string | undefined,
    private publish?: CadreBridge["renderPanel"],
  ) {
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
    if (this.publish !== undefined && !this.nativePainted) {
      this.nativePainted = true;
      void this.publish(gitPanelDocument({ loading: true, prs: [], ghSilent: false })).catch(() => { this.publish = undefined; });
    }
    try {
      // The review-request point first: when the host brokers it, forge data comes only from the
      // forge plugins, and the base daemon's GitHub reader (`vcs.remote`) is not asked at all -- a
      // forge that is off then contributes nothing, which is what turning it off means. An older
      // host that cannot broker falls back to that reader.
      const contributionsRead = this.reviewContributions();
      const [summary, remote, history, contributions] = await Promise.all([
        read(this.bridge, READ_METHODS[0], { sessionId }).then((summary) => {
          if (this.publish !== undefined && !this.disposed && this.nativeState === undefined) this.render([], summary, false, undefined, false);
          return summary;
        }),
        contributionsRead.then((answer) => answer.brokered ? { ok: false } as Read : read(this.bridge, READ_METHODS[1], { sessionId })),
        this.sessionPrs(sessionId),
        contributionsRead,
      ]);
      if (this.disposed) return;
      const answers: GitAnswers = {
        remote: remote.ok ? (remote.value as GitAnswers["remote"]) : undefined,
        sessionPrs: history.prs,
        contributions: contributions.contributions,
      };
      // **The forge answering, not the bridge resolving.** A resolved `vcs.remote` call only means
      // the daemon replied — which it does just as readily when it is saying `gh` is not installed.
      // Passing `remote.ok` here made "No pull requests." a confirmed absence for a forge that was
      // never reached, and it was only ever unreachable before because the envelope bug drew every
      // read as a failure (#1116).
      const answered = remote.ok && forgeAnswered(remote.value);
      // `gh` failing to answer at all is the same uncertainty as `gh` reporting itself unavailable:
      // a session-only row cannot then be read as closed, so the hedge covers both.
      const forgeUnavailable = contributions.failed || contributions.contributions.some((contribution) => contribution.unavailable != null);
      // Brokered, the forge "answered" when every contributor that applies listed its requests.
      const remoteOk = contributions.brokered ? !forgeUnavailable : answered;
      const ghSilent = contributions.brokered
        ? forgeUnavailable && history.prs.length > 0
        : ghSilentWithSessionPrs(answers) || (!answered && history.prs.length > 0);
      const remoteInfo = answers.remote ?? remoteFromContributions(contributions.contributions);
      this.render(reconcilePrs(answers), summary, remoteOk, history, ghSilent, remoteInfo, contributions.contributions, forgeUnavailable);
    } finally {
      this.loading = false;
    }
  }

  /**
   * Every contribution to the Git panel's `reviewRequests` point, from the host's broker.
   *
   * The host calls each enabled, unblocked contributor's read handler on its own service, with this
   * viewer's connection, and settles each alone -- so one forge that cannot answer costs its own
   * rows and not another's. A host that cannot broker (an older one) answers with an empty list and
   * the panel falls back to whatever the base daemon already gave it.
   */
  private async reviewContributions(): Promise<{ contributions: ReviewContribution[]; brokered: boolean; failed: boolean }> {
    if (this.bridge.extensions === undefined) return { contributions: [], brokered: false, failed: false };
    try {
      const outcomes = await this.bridge.extensions("cadre.git-panel.reviewRequests");
      const contributions: ReviewContribution[] = [];
      let failed = false;
      for (const outcome of outcomes) {
        // A contributor that errored is a forge that could not be asked; one reported unavailable
        // (blocked, incompatible) is not running here at all and claims nothing either way.
        if (outcome.status === "error") { failed = true; continue; }
        if (outcome.status !== "ready") continue;
        const value = outcome.value as ReviewContribution | null;
        if (value !== null && typeof value === "object" && value.applies === true) contributions.push(value);
      }
      return { contributions, brokered: true, failed };
    } catch {
      return { contributions: [], brokered: false, failed: false };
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
    const pages: unknown[][] = [];
    const result = (ok: boolean, complete: boolean) => {
      const evidence = sessionPrEvidence([...pages].reverse().flat());
      return { prs: evidence.prs, ok, complete: complete && evidence.complete };
    };
    let cursor: string | undefined;
    let complete = true;
    for (let page = 0; page < MAX_EVENT_PAGES; page++) {
      const answer = await read(this.bridge, READ_METHODS[2], cursor === undefined ? { sessionId } : { sessionId, cursor });
      if (this.disposed) return result(true, false);
      if (!answer.ok) return result(page > 0, false);
      const value = answer.value as { hasMore?: unknown; cursor?: unknown; error?: unknown; skipped?: unknown } | undefined;
      /*
        **A page that carries an `error` is a failure, not an empty page.** `session.history`'s reply
        has `error` for "the daemon could not read this window", and its `events` is empty then — so
        without this the read would look like a clean "no PRs here" and the walk would stop on it.
        The pages already read are kept, because they are real.
      */
      if (typeof value?.error === "string" && value.error.length > 0) return result(page > 0, false);
      const events = (answer.value as { events?: unknown } | undefined)?.events;
      if (Array.isArray(events)) pages.push(events);
      /*
        **A clamped page is not the end of the history.** The bridge drops events that do not fit the
        envelope and reports how many in `skipped`; those events are never handed to any caller, so a
        `hasMore: false` beside a `skipped` means the page *looked* complete while events were lost.
        Saying so is the point — the count is honest, and reading it as "no more PRs" would turn a
        dropped page into a confirmed absence.
      */
      if (typeof value?.skipped === "number" && value.skipped > 0) complete = false;
      if (value?.hasMore !== true) return result(true, complete);
      if (typeof value.cursor !== "string" || value.cursor === cursor) return result(true, false);
      cursor = value.cursor;
    }
    return result(true, false);
  }

  private render(
    prs: ReturnType<typeof reconcilePrs>,
    summaryRead: Read | undefined,
    remoteOk: boolean,
    history: { ok: boolean; complete: boolean } | undefined,
    ghSilent: boolean,
    remote?: NativeGitState["remote"],
    contributions: readonly ReviewContribution[] = [],
    forgeUnavailable = false,
  ): void {
    // **`repo`, one level down.** `vcs.summary` answers with the daemon's `VcsSummaryResult`, whose
    // repository is nested under `repo` — reading `branch`/`changes`/`commits` off the answer
    // itself yields `undefined` for all of them, which is what the first version of this frame did.
    const summary = summaryRead?.ok === true ? summaryOf(summaryRead.value) : undefined;
    if (this.publish !== undefined) {
      const state: NativeGitState = history === undefined && summary !== undefined && this.nativeState !== undefined && this.nativeState.repo?.branch === summary.branch
        ? { ...this.nativeState, repo: summary }
        : { repo: summary, prs, remote, history, ghSilent, remoteOk, contributions, forgeUnavailable };
      if (summary === undefined && (summaryRead === undefined || !summaryRead.ok || !isNotRepo(summaryRead.value))) {
        state.error = "Could not read this session's git information.";
      }
      this.nativeState = state;
      const publish = this.publish;
      void publish(this.nativeDocument(state)).catch(() => {
        if (this.disposed) return;
        this.publish = undefined;
        void publish(null).catch(() => undefined);
        this.render(prs, summaryRead, remoteOk, history, ghSilent, remote, contributions, forgeUnavailable);
      });
      return;
    }
    const document = this.root.ownerDocument;
    this.root.replaceChildren();

    // The branch and what is uncommitted, when a repository answered at all.
    if (summaryRead === undefined) {
      this.root.append(this.line(document, "git-panel-muted", "This section is not bound to a session yet."));
    } else if (!summaryRead.ok) {
      this.root.append(this.line(document, "git-panel-error", "Could not read this session's git information."));
    } else if (summary === undefined) {
      // **Three ways to have no repository, and only one of them is an absence.** `notRepo` is the
      // daemon saying `git rev-parse` answered no — a fact about the session. An `error` is `git`
      // running *and failing*, which is a fact about the machine. An answer that is neither and
      // carries no `repo` is the daemon having nothing to say. Drawing all three as "not a git
      // repository" would report a broken `git` as a confirmed absence, which is the same class of
      // mistake the envelope bug made at the other end.
      this.root.append(this.line(document, isNotRepo(summaryRead.value) ? "git-panel-muted" : "git-panel-error",
        isNotRepo(summaryRead.value)
          ? "This session is not in a git repository."
          : "Could not read this session's git information."));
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

    // The commits this chat made, and the branch's history behind it (#1157 bug 2). Drawn whenever
    // the daemon could say which are the chat's, which is a question about the transcript rather
    // than about `gh`.
    this.commits(document, summary);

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
    /*
      **The history's own state, said whether or not `gh` gave rows.** The empty-list sentence above
      covers only the case where there are no rows at all; a session whose history could not be read
      still shows `gh`'s open pull requests, and without this it would say nothing about the ones it
      could not reach — so a merged PR this session opened would simply be missing, silently.
    */
    if (history !== undefined && !(history.ok && history.complete)) {
      this.root.append(this.line(
        document,
        "git-panel-note",
        history.ok
          ? "Only this session's recent history was read for pull requests."
          : "This session's own pull requests could not be read, so some may be missing.",
      ));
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

  /** Indexed native actions keep arbitrarily long paths out of bridge IDs. */
  reviewTarget(id: string): string | undefined {
    if (id.startsWith("commit:")) return id;
    return this.reviewTargets.get(id);
  }

  private nativeDocument(state: NativeGitState) {
    return gitPanelDocument(state, (path) => {
      let id = this.pathActions.get(path);
      if (id === undefined) {
        id = `change:${this.pathActions.size}`;
        this.pathActions.set(path, id);
        this.reviewTargets.set(id, `worktree:${path}`);
      }
      return id;
    });
  }

  actionFailed(reason: string): void {
    if (this.disposed || this.publish === undefined || this.nativeState === undefined) return;
    this.nativeState = { ...this.nativeState, actionError: reason };
    void this.publish(this.nativeDocument(this.nativeState)).catch(() => undefined);
  }

  /**
   * The commits this chat made, and the branch's history behind it — the built-in's section, in the
   * frame's own DOM (#1157 bug 2).
   *
   * # Three states, and each says what it is
   *
   * - **The daemon read the transcript** (`sessionCommits` present): the heading is "Commits by this
   *   chat" and the rows are exactly those — possibly none, which is said **in words** rather than
   *   by quietly showing the branch instead.
   * - **It could not** (an older daemon, a vendor without a transcript): the heading is titled for
   *   what it then shows — the branch's history — so nothing on screen claims those are this chat's.
   * - Either way the branch's own history follows, behind a `<details>` disclosure.
   *
   * # "Has not committed" is a claim the search has to have earned
   *
   * An empty list means "the chat made no commit here" **only** when `sessionCommitsComplete` says
   * the search was exhaustive — the transcript read to its start *and* the branch walked to its end.
   * With the flag false an empty list means only that nothing was *found*, and saying otherwise is
   * the confident wrong answer this section exists to avoid. The two sentences are different on
   * screen (`noSessionCommitsFound` vs `noSessionCommits`), and a partial search says so even when
   * it did find commits — the list may be short, not just absent.
   *
   * # A `<details>` rather than the host's disclosure button
   *
   * The built-in folds the branch history with a React-controlled button; a frame is a plain
   * document with no component tree, and `<details>` is the element the platform already gives for
   * this. It is keyboard-operable and accessible with no script, which is what a sandboxed frame
   * wants.
   */
  private commits(document: Document, summary: RepoSummary | undefined): void {
    if (summary === undefined) return;
    const mine = summary.sessionCommits;
    if (mine === undefined) {
      // The daemon could not say which are this chat's, so the heading names whose they are.
      const branch = summary.commits ?? [];
      this.root.append(this.heading(document, "Commits"));
      if (branch.length === 0) {
        this.root.append(this.line(document, "git-panel-muted", "No commits yet."));
        return;
      }
      this.root.append(this.commitList(document, branch, "git-panel-commit"));
      return;
    }

    this.root.append(this.heading(document, "Commits by this chat"));
    if (mine.length === 0) {
      // The two sentences, and the flag that picks between them. See this method's doc comment.
      this.root.append(this.line(
        document,
        "git-panel-muted",
        searchWasExhaustive(summary)
          ? "This chat has not committed on this branch."
          : "No commits by this chat were found.",
      ));
    } else {
      this.root.append(this.commitList(document, mine, "git-panel-session-commit"));
    }
    // **Drawn for a short list as well as an empty one**, and worded to claim no cause: the search
    // may have missed a commit because the transcript was not read to its start, because a sha fell
    // outside the daemon's branch window, or because the list hit its cap. The panel cannot tell
    // which, and the sentence says none of them.
    if (!searchWasExhaustive(summary)) {
      this.root.append(this.line(
        document,
        "git-panel-note",
        "The search was not exhaustive, so a commit by this chat may be missing. A merge it ran is not counted either.",
      ));
    }

    const branch = summary.commits ?? [];
    if (branch.length === 0) return;
    // A count in the summary, and the rows themselves behind it — the built-in's "Branch history
    // (N commits)", whose truncation has its own wording so the two caps are never conflated.
    const details = document.createElement("details");
    details.className = "git-panel-branch-history";
    const summaryEl = document.createElement("summary");
    summaryEl.className = "git-panel-branch-history-toggle";
    summaryEl.textContent = summary.commitsTruncated === true
      ? `Branch history (latest ${branch.length})`
      : `Branch history (${branch.length} commit${branch.length === 1 ? "" : "s"})`;
    details.append(summaryEl, this.commitList(document, branch, "git-panel-commit"));
    this.root.append(details);
  }

  /** One row per commit: its subject, and its abbreviated sha. */
  private commitList(document: Document, commits: readonly Commit[], rowClass: string): HTMLElement {
    const list = document.createElement("div");
    list.className = "git-panel-commits";
    for (const commit of commits) {
      const row = document.createElement("div");
      row.className = `git-panel-commit-row ${rowClass}`;
      const subject = document.createElement("span");
      subject.className = "git-panel-commit-subject";
      subject.textContent = commit.subject;
      // The full subject as a tooltip, because the row truncates it: a commit subject is a sentence
      // and the row is one line.
      subject.title = commit.subject;
      const sha = document.createElement("span");
      sha.className = "git-panel-commit-sha";
      sha.textContent = commit.shortSha;
      row.append(subject, sha);
      list.append(row);
    }
    return list;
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
