/**
 * The shapes this frame reads, and the one decision it makes about them.
 *
 * # Why the types are declared here rather than imported
 *
 * A frame is a standalone document served from a plugin package; it imports the bridge runtime and
 * nothing else. Importing `@cadre/protocol` would pull the whole Zod barrel into a sandboxed iframe
 * to describe four objects, and — more to the point — it would let this frame read a shape the
 * *host* has not agreed to send. What a plugin may rely on is the data family's contract, and the
 * fields below are that contract's subset this panel uses.
 *
 * # The decision: two PR sources, one row each, marked
 *
 * The same pull request can be reported by two places, and they are **not** two views of one thing:
 *
 * - `vcs.remote.prs` is the `gh` CLI's answer for the session's branch — *open now*, needing `gh`
 *   installed **and** authenticated, and reporting `unavailable` when it cannot answer at all. It
 *   carries a `title`.
 * - the session's own `pr` events are what **this session opened**, read from the vendor's
 *   transcript. No network, no credential, no tooling — and it stays true after the PR is closed,
 *   which is exactly what `gh`'s list stops saying.
 *
 * So a PR can legitimately appear in one and not the other: one that was opened earlier and has
 * since been merged is in the events and not in `gh`'s list; one opened by hand outside this session
 * is in `gh`'s list and not in the events. Merging the two would lose that, so each row records
 * **which sources asserted it** and the frame says so — a user can tell "this is closed" from "`gh`
 * is not installed", which is the difference between a fact and an absence.
 */

/**
 * What a `plugin.data.*` call resolves to: **the reader's value, bare.**
 *
 * # Why there is no envelope here, and what an earlier version got wrong
 *
 * This file used to declare a `DataEnvelope { ok, value?, error? }` and `view.ts` unwrapped it. No
 * host path produces one, so every read resolved to something that failed `envelope?.ok === true`
 * and the panel drew its failure copy — "Could not read this session's git information" — for reads
 * that had succeeded. The frame was shipped reading nothing (#1116).
 *
 * The contract the host actually implements, asserted across the real `MessageChannel` by
 * gear-cadre's `workbench/pluginDataSeam.test.ts`:
 *
 * - **A call resolves to the reader's value**, with no wrapper, no `ok` and no `value` field. The
 *   wire frame is a `type`-discriminated `PluginBridgeCallResult`, and the runtime resolves its
 *   `result` directly (`frame-runtime/index.ts`).
 * - **A refusal rejects.** It is a `cadre-plugin-bridge.error`, which the runtime rejects the
 *   promise with, so a frame tells "answered" from "refused" by whether its `await` threw — never by
 *   inspecting a resolved object. There is no status field to choose.
 *
 * Both facts are load-bearing, and the first is the one that shipped broken: a wrapper added on the
 * host side instead would have been a breaking change to `desktop-pet`, `3d-previewer` and
 * `ui-studio`, which all read their answers bare.
 */

/** One commit, as the daemon reports it (`VcsCommit`). */
export interface Commit {
  readonly sha: string;
  readonly shortSha: string;
  readonly subject: string;
  readonly author: string;
  /** The committer date, ISO-8601. */
  readonly at?: string;
}

/**
 * The subset of `plugin.data.vcs.summary`'s **inner repository object** this panel draws.
 *
 * # It is `repo`, one level down — and that was the second defect
 *
 * The read resolves to the daemon's `VcsSummaryResult`, whose shape is
 * `{ type, requestId, sessionId, repo?, notRepo?, error? }` — the repository is **nested under
 * `repo`**, not spread across the answer. An earlier version of this file read `branch`, `changes`
 * and `commits` straight off the answer, so even with the envelope gone every one of them would have
 * been `undefined`: the branch line would have drawn empty and the change count would have been
 * absent. `RepoSummary` is that inner object, and {@link summaryOf} is the one place the nesting is
 * undone.
 */
export interface RepoSummary {
  readonly repoName?: string;
  /** `""` when `HEAD` is detached; see `detachedSha`. */
  readonly branch?: string;
  readonly detachedSha?: string;
  readonly isWorktree?: boolean;
  readonly mainRoot?: string;
  /** The full upstream ref (`origin/main`) when the branch tracks one. */
  readonly upstream?: string;
  readonly ahead?: number;
  readonly behind?: number;
  /** Newest first, capped by the daemon. */
  readonly commits?: readonly Commit[];
  readonly commitsTruncated?: boolean;
  /**
   * The commits on this branch that **this chat made**, newest first (#1134).
   *
   * Absent when the transcript could not be read at all — an older daemon, a vendor without one —
   * and the panel then falls back to {@link commits} and titles the section for it. **Empty is an
   * answer**: the session's record was read and it made no commits here.
   */
  readonly sessionCommits?: readonly Commit[];
  /**
   * The search for {@link sessionCommits} was exhaustive: the transcript was read to its start
   * *and* the branch's history was walked to its end.
   *
   * False means "a commit by this chat may be missing", and a consumer **must not** read an empty
   * {@link sessionCommits} as proof the chat made none unless this is true. Optional on the wire, so
   * an older daemon's absent flag is `false` and never `true`; see {@link searchWasExhaustive}.
   */
  readonly sessionCommitsComplete?: boolean;
  readonly changes?: readonly { readonly path: string; readonly status: string; readonly added?: number; readonly removed?: number; readonly binary?: boolean }[];
  readonly changesTruncated?: boolean;
}

/**
 * The daemon's `vcs.summary` reply.
 *
 * `notRepo` is an **answer, not a failure**: the daemon ran `git rev-parse --is-inside-work-tree`
 * and it said no. `error` is the other thing — `git` ran *and failed*.
 */
export interface SummaryAnswer {
  readonly repo?: RepoSummary;
  readonly notRepo?: boolean;
  readonly error?: string;
}

/**
 * The repository object out of a `vcs.summary` answer, or `undefined` when there is not one.
 *
 * **The only place the nesting is undone**, so a shape change is one edit rather than a hunt through
 * the view. A non-object `repo`, or an answer that is not an object at all, yields `undefined`
 * rather than throwing: a panel that disappears on an unexpected field is worse than one that says
 * it could not read this session's git.
 */
export function summaryOf(answer: unknown): RepoSummary | undefined {
  if (answer === null || typeof answer !== "object") return undefined;
  const repo = (answer as { repo?: unknown }).repo;
  return repo !== null && typeof repo === "object" ? (repo as RepoSummary) : undefined;
}

/**
 * Whether `vcs.summary` answered "this session is not in a git repository".
 *
 * Read off the answer's own `notRepo` rather than inferred from an absent `repo`: the field is the
 * daemon saying it asked and was told no, which is a fact about the session, while an absent `repo`
 * is also how a reply carrying only an `error` looks. Conflating them would draw "not a git
 * repository" over a `git` that failed.
 */
export function isNotRepo(answer: unknown): boolean {
  return answer !== null && typeof answer === "object" && (answer as { notRepo?: unknown }).notRepo === true;
}

/**
 * Whether the **forge answered at all** — the difference between "there are none" and "nobody asked".
 *
 * `gh` is best-effort: it may be absent, unauthenticated, or fail, and the daemon then reports
 * `unavailable` (its list is empty *for a reason*) or `error`, with no `prs` at all. So `prs` being
 * **an array** is the only thing that makes an empty list a fact: a reply carrying `unavailable` or
 * `error` is a statement about the machine, and drawing "No pull requests." over it presents an
 * unknown as a confirmed absence — the exact distinction this panel's two sources exist to keep.
 *
 * A resolved `vcs.remote` call is **not** the same question, and the reason this predicate exists: the
 * bridge resolving only means the daemon replied, which it does just as readily when it is telling
 * you `gh` could not be reached.
 */
export function forgeAnswered(answer: unknown): boolean {
  if (answer === null || typeof answer !== "object") return false;
  const remote = answer as { prs?: unknown; unavailable?: unknown; error?: unknown };
  return Array.isArray(remote.prs) && remote.unavailable === undefined && remote.error === undefined;
}

/**
 * Whether the session-commit search was exhaustive.
 *
 * **`=== true`, not `!== false`.** The flag is optional on the wire, so an older daemon that sends
 * `sessionCommits` without it would otherwise read as "the search was exhaustive" — and an empty
 * list would then make the earned claim "this chat has not committed on this branch" about a search
 * that never ran to the end. That is the confident wrong answer this whole section exists to avoid,
 * and it is spelled as an explicit predicate so the view cannot get the polarity wrong.
 */
export function searchWasExhaustive(summary: RepoSummary | undefined): boolean {
  return summary?.sessionCommitsComplete === true;
}

/**
 * One pull request, from either source, after the frame has reconciled the two.
 *
 * `sources` is a set rather than two optional fields because the de-duplication key can match a PR
 * neither source fully describes: `gh` knows the title and not the repository, an event knows the
 * repository and not the title, and neither is a reason to draw two rows.
 */
export interface PullRequest {
  /** `owner/repo#7`, or whichever half is known — the same string the de-duplication key uses. */
  readonly label: string;
  /** The sources that asserted this PR, so a row can say where its facts came from. */
  readonly sources: ReadonlySet<"session" | "gh">;
  /** Present when `gh` reported it: what the forge calls this PR. */
  readonly title?: string;
  /** Present when the session's own transcript recorded it, and `gh` did not. */
  readonly repository?: string;
  readonly number?: number;
  readonly url?: string;
  /** `gh`'s answer for the branch, when it gave one. */
  readonly branch?: string;
}

/** The subset of `plugin.data.vcs.remote` this panel draws. */
export interface RemoteInfo {
  readonly issues?: readonly { readonly number: number; readonly title: string; readonly url: string; readonly state?: string }[];
  readonly referencedNumbers?: readonly number[];
  readonly remoteUrl?: string;
  readonly github?: { readonly owner: string; readonly repo: string };
  readonly prs?: readonly { readonly number: number; readonly title: string; readonly branch?: string; readonly url: string }[];
  /** `gh` could not answer — absent from `gh`'s list means nothing, and this is how a row says so. */
  readonly unavailable?: string;
}

/** One `pr` event's payload, as the daemon forwards it from the session's transcript. */
/**
 * One contribution to `cadre.git-panel.reviewRequests`, as the host's broker reports it.
 *
 * The point is a **collection**: the owner merges the rows itself, so a contribution is data.
 * `applies` says whether this forge matches the checkout's origin at all -- false is the ordinary
 * answer for a GitLab remote asked of the GitHub plugin, not an error.
 */
export interface ReviewRequest {
  readonly number: number;
  readonly kind?: string;
  readonly title?: string;
  readonly url?: string;
  readonly state?: string;
  readonly project?: string;
  readonly instance?: string;
  readonly provenance?: { readonly observedOnRemote?: boolean; readonly createdBySession?: boolean };
}

export interface ReviewContribution {
  readonly applies?: boolean;
  readonly forge?: string;
  readonly kind?: string;
  readonly requests?: readonly ReviewRequest[];
  /** The forge was asked and did not answer, so an absent request is not a confirmed absence. */
  readonly unavailable?: string | null;
  /** The session's own record was read whole. False means "there may be more", never "there are none". */
  readonly sessionComplete?: boolean;
  readonly issues?: { readonly issues?: readonly { readonly number: number; readonly title: string; readonly url: string; readonly state?: string }[]; readonly referencedNumbers?: readonly number[]; readonly unavailable?: string };
}

export interface SessionPrEvent {
  readonly number?: number;
  readonly url?: string;
  readonly repository?: string;
}

/**
 * The de-duplication key, mirroring the client's own (`store/session-prs.ts`) step for step.
 *
 * **The same three-step fallback, deliberately.** A plugin and the built-in panel answer "which
 * pull requests does this session have" for the same session, and two spellings of `#1053` would be
 * a defect a user notices the moment both are on screen. The steps exist because every field is
 * optional: `repository#number` is the real identity, `url` is the next best when a payload has a
 * number but no repository, and the number alone is the last resort before falling back to the URL.
 *
 * `seq` is deliberately not a step here. The client uses it to keep two *events* apart; this frame
 * has already folded the events into a set keyed by PR, so an unnumbered, URL-less payload is not
 * distinguishable from another one — and drawing it twice would be worse than drawing it once.
 */
export function prKey(pr: { number?: number; repository?: string; url?: string }): string | undefined {
  if (pr.number !== undefined) {
    if (pr.repository !== undefined) return `${pr.repository}#${pr.number}`;
    if (pr.url !== undefined) return pr.url;
    return `#${pr.number}`;
  }
  return pr.url;
}

/** The text a row shows: `owner/repo#1053`, or whichever half is known. */
export function prLabel(pr: { number?: number; repository?: string; url?: string }): string {
  const number = pr.number === undefined ? undefined : `#${pr.number}`;
  if (pr.repository !== undefined && number !== undefined) return `${pr.repository}${number}`;
  return pr.repository ?? number ?? pr.url ?? "pull request";
}
