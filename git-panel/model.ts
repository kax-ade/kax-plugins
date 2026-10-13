/**
 * Folding the two pull-request sources into one list — the part of this panel worth testing
 * without a DOM.
 *
 * Kept apart from `view.ts` for the reason `godot-play` keeps its `contract.ts` apart: what the
 * panel *knows* is a pure function of the two answers, and what it *draws* is a document. Mixing
 * them would make the de-duplication rules reachable only through a jsdom render, which is the
 * slowest and least precise way to test them.
 */

import { prKey, prLabel, type PullRequest, type RemoteInfo, type ReviewContribution, type ReviewRequest, type SessionPrEvent } from "./contract.js";

/** What one session's git answers came back as, before anything is drawn. */
export interface GitAnswers {
  readonly remote?: RemoteInfo;
  readonly sessionPrs?: readonly SessionPrEvent[];
  /** Every contribution to the review-request point, from the host's extension broker. */
  readonly contributions?: readonly ReviewContribution[];
}

/**
 * The requests a contribution contributes, as rows the reconciliation can fold.
 *
 * Nothing here trusts a contribution's own claims about *now*: a row is `gh`-sourced only when the
 * contributor says the forge observed it on the remote, and `session`-sourced when it says the
 * session created it. A request the contributor only knows from the session's record comes with
 * `repository` unset -- the caller fills it from `instance`/`project` -- so the row's label and key
 * stay the same shape a single-source row had.
 */
export function contributedRequest(contribution: ReviewContribution, request: ReviewRequest): PullRequest {
  const sources = new Set<"session" | "gh">();
  if (request.provenance?.observedOnRemote === true) sources.add("gh");
  if (request.provenance?.createdBySession === true) sources.add("session");
  const repository = request.project === undefined || request.instance === undefined
    ? request.project
    : request.instance === "github.com" || request.instance === "gitlab.com" ? request.project : `${request.instance}/${request.project}`;
  return {
    label: "",
    sources,
    title: request.title,
    repository,
    number: request.number,
    url: request.url,
    branch: request.kind,
  };
}

/**
 * One row per pull request, from both sources, marking which of them asserted it.
 *
 * # The order, and why it is not "newest first"
 *
 * `gh`'s list comes first because it is the one that describes **now** — those PRs are open, and
 * the session's history may include several that are not. A session's own events follow, by the
 * order the daemon sent them (the transcript's order, oldest first), and one already present from
 * `gh` is **folded into the existing row** rather than appended: the row keeps `gh`'s position and
 * gains the session's source, because moving a row a reader is looking at is worse than ordering it
 * slightly differently.
 *
 * # What a row can say, and the distinction it carries
 *
 * - `{session}` only — **opened by this session, not in `gh`'s list of open PRs.** Either it was
 *   closed since, or `gh` could not answer. The row says "from this session" and does not claim
 *   either, because the panel cannot tell them apart and guessing would be the kind of confident
 *   wrong answer this whole reconciliation exists to avoid.
 * - `{gh}` only — open on this branch now, and this session did not open it: a colleague's PR, or one
 *   opened from a shell.
 * - `{session, gh}` — the ordinary case for a session that opened its own PR and it is still open.
 *
 * A PR with no number *and* no URL is dropped: it has no key, so it cannot be de-duplicated, and
 * drawing it would put an unnamed row beside a named one for the same PR.
 */
export function reconcilePrs(answers: GitAnswers): readonly PullRequest[] {
  // A list scan rather than an alias map. A session has a handful of pull requests, so the cost is
  // nothing, and a map keyed on partial identities is what the first two versions of this function
  // got wrong: first-writer-wins on a shared alias drew one PR twice, and an alias derived from
  // weak evidence folded two different PRs into one. Comparing whole identities pairwise has no
  // such order dependence.
  const out: { identity: Identity | undefined; row: PullRequest }[] = [];

  const add = (raw: { number?: number; repository?: string; url?: string }, row: Omit<PullRequest, "label">): void => {
    const identity = identityOf(raw);
    const at = identity === undefined ? -1 : out.findIndex((entry) => entry.identity !== undefined && samePr(entry.identity, identity));
    if (at === -1) {
      out.push({ identity, row: { ...row, label: labelOf(row, identity) } });
      return;
    }
    const existing = out[at];
    const sources = new Set(existing.row.sources);
    for (const source of row.sources) sources.add(source);
    // **What each source is good for survives the fold, and neither overwrites the other.** `gh`
    // knows the title, the session knows the repository; a row that took the later value of either
    // would lose a fact a source actually asserted. The *identity* keeps the more specific of the
    // two (a known host beats an unknown one), and the label is recomputed from the merged row so a
    // row that gained a repository reads `o/r#7` rather than the `#7` it started as.
    const merged: Omit<PullRequest, "label"> = {
      ...existing.row,
      sources,
      title: existing.row.title ?? row.title,
      repository: existing.row.repository ?? row.repository,
      number: existing.row.number ?? row.number,
      url: existing.row.url ?? row.url,
      branch: existing.row.branch ?? row.branch,
    };
    const identityMerged = existing.identity !== undefined && existing.identity.host === undefined ? identity : existing.identity;
    out[at] = { identity: identityMerged, row: { ...merged, label: labelOf(merged, identityMerged) } };
  };

  // The review-request point's contributions come first: they are the same "on the remote now"
  // claim `gh`'s list makes, from whichever forge plugin answered, and one already present from a
  // previous source is folded into that row.
  for (const contribution of answers.contributions ?? []) {
    for (const request of contribution.requests ?? []) {
      const row = contributedRequest(contribution, request);
      if (row.sources.size > 0 && (row.number !== undefined || row.url !== undefined)) add(request, row);
    }
  }
  for (const pr of answers.remote?.prs ?? []) {
    add(pr, { sources: new Set(["gh"]), title: pr.title, number: pr.number, url: pr.url, branch: pr.branch });
  }
  for (const event of answers.sessionPrs ?? []) {
    if (event.number === undefined && event.url === undefined) continue;
    add(event, { sources: new Set(["session"]), repository: event.repository, number: event.number, url: event.url });
  }
  return out.map((entry) => entry.row);
}

/**
 * What a report can be *shown* to identify: a forge host, an `owner/repo`, and a number.
 *
 * `host` is absent when the report names a repository but no URL — a session's own record without
 * a link. Every string is lowercased, because GitHub's owners and repositories are case-insensitive
 * and a URL that says `O/R` and a record that says `o/r` describe the same PR.
 */
interface Identity {
  readonly host?: string;
  /** Lowercased, for comparison only. */
  readonly repo: string;
  /** As the source spelt it, for display — `AlayaGear/gear-cadre`, not `alayagear/gear-cadre`. */
  readonly display: string;
  readonly number: number;
}

/**
 * The identity a report supports, or `undefined` when it supports none.
 *
 * **Parsed with `URL`, and only GitHub's `/<owner>/<repo>/pull/<n>` shape.** A regex matched any
 * host and then discarded it, so a PR on another forge with the same `owner/repo#n` merged with a
 * GitHub one; the host is now part of the identity. A path this does not recognise yields **no**
 * identity rather than a guess, and a report with no identity is never merged with anything —
 * absence of evidence is not evidence the two are the same PR, which is the reasoning error a
 * number-only match made. A query string, a fragment, a trailing slash and a `.git` suffix on the
 * repository are normalised away, because none of them names a different pull request.
 */
function identityOf(pr: { number?: number; repository?: string; url?: string }): Identity | undefined {
  const parsed = parseHttpUrl(pr.url);
  if (parsed !== undefined) {
    const parts = parsed.pathname.split("/").filter((part) => part !== "");
    if (parts.length >= 4 && parts[2] === "pull" && /^\d+$/.test(parts[3])) {
      const display = `${parts[0]}/${parts[1].replace(/\.git$/i, "")}`;
      // A report whose own number disagrees with its URL is incoherent, and the URL is the more
      // specific claim; trusting it keeps one report from becoming two PRs.
      return { host: parsed.host.toLowerCase(), repo: display.toLowerCase(), display, number: Number(parts[3]) };
    }
  }
  if (pr.repository !== undefined && pr.number !== undefined) {
    const display = pr.repository.replace(/\/+$/, "").replace(/\.git$/i, "");
    if (/^[^/\s]+\/[^/\s]+$/.test(display)) return { repo: display.toLowerCase(), display, number: pr.number };
  }
  return undefined;
}

/**
 * Whether two identities are the same pull request.
 *
 * Equal `repo` and `number`, and hosts that **do not disagree**: two known hosts must match, while a
 * report with no host (a session record without a URL) matches one with a host. That is the one
 * place an absence is allowed to be lenient, and it is bounded — the repository and the number are
 * still both required to be equal, so it cannot fold `o/a#7` into `o/b#7`.
 */
function samePr(a: Identity, b: Identity): boolean {
  if (a.repo !== b.repo || a.number !== b.number) return false;
  return a.host === undefined || b.host === undefined || a.host === b.host;
}

/** The row's text, from what the merged row actually knows, in the source's own casing. */
function labelOf(row: { number?: number; repository?: string; url?: string }, identity: Identity | undefined): string {
  if (identity !== undefined) return prLabel({ repository: identity.display, number: identity.number });
  return prLabel(row);
}

/** `url` parsed, when it is an absolute `http:`/`https:` URL. */
function parseHttpUrl(url: string | undefined): URL | undefined {
  if (url === undefined) return undefined;
  try {
    const parsed = new URL(url);
    return parsed.protocol === "https:" || parsed.protocol === "http:" ? parsed : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Whether the two sources disagree about *what could be known* — the UI's reason to hedge.
 *
 * `gh` reporting `unavailable` means its list is empty **for a reason**, and a row from the
 * session's own history cannot be called "closed": the panel was never told. True when `gh` could
 * not answer and the session has at least one PR of its own, which is exactly the state a reader
 * would otherwise misread as "these are closed".
 */
export function ghSilentWithSessionPrs(answers: GitAnswers): boolean {
  const unavailable = answers.remote?.unavailable !== undefined;
  return unavailable && (answers.sessionPrs ?? []).some((pr) => prKey(pr) !== undefined);
}
