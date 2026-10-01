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

/** What every `plugin.data.*` call resolves to, before it is unwrapped. */
export interface DataEnvelope {
  readonly ok: boolean;
  readonly value?: unknown;
  readonly error?: { readonly code?: string; readonly message?: string };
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

/** The subset of `plugin.data.vcs.summary` this panel draws. */
export interface RepoSummary {
  readonly repoName?: string;
  readonly branch?: string;
  readonly detachedSha?: string;
  readonly isWorktree?: boolean;
  readonly ahead?: number;
  readonly behind?: number;
  readonly commits?: readonly { readonly sha: string; readonly shortSha: string; readonly subject: string; readonly author: string }[];
  readonly commitsTruncated?: boolean;
  readonly changes?: readonly { readonly path: string; readonly status: string; readonly added?: number; readonly removed?: number }[];
  readonly changesTruncated?: boolean;
}

/** The subset of `plugin.data.vcs.remote` this panel draws. */
export interface RemoteInfo {
  readonly remoteUrl?: string;
  readonly github?: { readonly owner: string; readonly repo: string };
  readonly prs?: readonly { readonly number: number; readonly title: string; readonly branch?: string; readonly url: string }[];
  /** `gh` could not answer — absent from `gh`'s list means nothing, and this is how a row says so. */
  readonly unavailable?: string;
}

/** One `pr` event's payload, as the daemon forwards it from the session's transcript. */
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
