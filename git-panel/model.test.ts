/**
 * The reconciliation rules, exercised without a DOM.
 *
 * These are the panel's whole opinion: which pull requests a session has, what each row may claim,
 * and what the panel refuses to claim. A rendering test would reach them through jsdom and assert
 * them one at a time; here they are stated directly.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { ghSilentWithSessionPrs, reconcilePrs } from "./model.ts";
import { prKey, prLabel } from "./contract.ts";

test("one row per PR, from both sources, marking which asserted it", () => {
  const rows = reconcilePrs({
    remote: { prs: [{ number: 1053, title: "Add the git panel", url: "https://github.com/o/r/pull/1053", branch: "feat/git" }] },
    sessionPrs: [{ number: 1053, repository: "o/r", url: "https://github.com/o/r/pull/1053" }],
  });
  assert.equal(rows.length, 1, "the same PR from both sources is one row");
  assert.deepEqual([...rows[0].sources].sort(), ["gh", "session"]);
  assert.equal(rows[0].title, "Add the git panel", "gh's fact survives the fold");
  assert.equal(rows[0].repository, "o/r", "and so does the session's");
});

test("a PR the session opened and gh's list does not have is kept, marked session-only", () => {
  // **The case the two sources exist for.** A session opened #900 an hour ago; it has since been
  // merged, so `gh`'s list of *open* PRs for the branch no longer mentions it. Dropping it would
  // lose the fact that this session opened it, which is the whole reason the transcript's record is
  // read at all.
  const rows = reconcilePrs({
    remote: { prs: [{ number: 1053, title: "Something else", url: "https://github.com/o/r/pull/1053" }] },
    sessionPrs: [{ number: 900, repository: "o/r", url: "https://github.com/o/r/pull/900" }],
  });
  assert.equal(rows.length, 2);
  const merged = rows.find((row) => row.number === 900);
  assert.deepEqual([...merged!.sources], ["session"]);
  assert.equal(merged!.label, "o/r#900");
});

test("a PR gh has and the session did not open is kept, marked gh-only", () => {
  // A colleague's PR on the same branch, or one opened from a shell. It is real and open; the panel
  // must not imply this session opened it.
  const rows = reconcilePrs({
    remote: { prs: [{ number: 77, title: "A colleague's", url: "https://github.com/o/r/pull/77" }] },
    sessionPrs: [],
  });
  assert.equal(rows.length, 1);
  assert.deepEqual([...rows[0].sources], ["gh"]);
});

test("gh's list comes first, and a fold does not move a row", () => {
  // `gh`'s list describes *now*; the session's events are history that may include closed PRs. A PR
  // in both keeps `gh`'s position rather than being reordered to the transcript's.
  const rows = reconcilePrs({
    remote: { prs: [{ number: 1, title: "Open now", url: "https://github.com/o/r/pull/1" }] },
    sessionPrs: [{ number: 1, repository: "o/r" }, { number: 2, repository: "o/r" }],
  });
  assert.deepEqual(rows.map((row) => row.number), [1, 2]);
});

test("the same PR is one row even when the sources describe it differently", () => {
  // `gh` knows the title and not the repository; the event knows the repository and not the title.
  // Keying on either alone would draw two rows for one PR — which is why the key is the three-step
  // fallback and not a single field.
  const rows = reconcilePrs({
    remote: { prs: [{ number: 42, title: "From gh", url: "https://github.com/o/r/pull/42" }] },
    sessionPrs: [{ number: 42, repository: "o/r" }],
  });
  assert.equal(rows.length, 1);
  assert.equal(rows[0].title, "From gh");
  assert.equal(rows[0].repository, "o/r");
});

test("two repositories' PRs with the same number are two rows", () => {
  // **The bug an earlier version of the client had**, and the reason the key carries the repository
  // rather than the bare number: a session's checkout can move between repositories, and folding
  // `o/a#7` into `o/b#7` would silently lose one and mislabel the other.
  const rows = reconcilePrs({
    sessionPrs: [{ number: 7, repository: "o/a" }, { number: 7, repository: "o/b" }],
  });
  assert.equal(rows.length, 2);
  assert.deepEqual(rows.map((row) => row.label), ["o/a#7", "o/b#7"]);
});

test("a payload with neither a number nor a URL is dropped rather than drawn unnamed", () => {
  // It has no key, so it cannot be de-duplicated — and an unnamed row beside a named one for the
  // same PR is worse than the omission.
  const rows = reconcilePrs({ sessionPrs: [{ repository: "o/r" }, { number: 5, repository: "o/r" }] });
  assert.equal(rows.length, 1);
  assert.equal(rows[0].number, 5);
});

test("a URL alone is enough to be a row", () => {
  // The last resort of the key, and a real shape: a thin record with only a link is still a PR this
  // session opened.
  const rows = reconcilePrs({ sessionPrs: [{ url: "https://github.com/o/r/pull/9" }] });
  assert.equal(rows.length, 1);
  // Labelled from what the URL identifies, not with the URL itself: the same PR reported with a
  // repository and a number reads `o/r#9`, and one PR must not be spelt two ways.
  assert.equal(rows[0].label, "o/r#9");
});

test("gh being silent with session PRs is flagged, so a row is not read as closed", () => {
  // **The distinction the panel exists to preserve.** With `gh` absent, a session-only row means
  // one of two things — the PR is closed, or `gh` was never asked — and the panel cannot tell them
  // apart. It says so instead of picking one.
  assert.equal(ghSilentWithSessionPrs({ remote: { unavailable: "gh is not installed" }, sessionPrs: [{ number: 1 }] }), true);
  assert.equal(ghSilentWithSessionPrs({ remote: { prs: [] }, sessionPrs: [{ number: 1 }] }), false, "an answered gh is not silent");
  assert.equal(ghSilentWithSessionPrs({ remote: { unavailable: "gh is not installed" }, sessionPrs: [] }), false, "nothing to misread");
});

test("the key and the label agree, which is what keeps two spellings off one screen", () => {
  // The client's own `store/session-prs.ts` draws the same string for the built-in panel. If the two
  // disagreed, a user with both open would see `#1053` and `o/r#1053` for one PR.
  assert.equal(prKey({ number: 1053, repository: "o/r" }), "o/r#1053");
  assert.equal(prLabel({ number: 1053, repository: "o/r" }), "o/r#1053");
  assert.equal(prKey({ number: 1053, url: "https://github.com/o/r/pull/1053" }), "https://github.com/o/r/pull/1053");
  assert.equal(prKey({ number: 1053 }), "#1053");
  assert.equal(prKey({ repository: "o/r" }), undefined);
  assert.equal(prLabel({}), "pull request");
});

test("a repository disagreement separates two PRs, but an absent one does not", () => {
  // **The line the two bugs sit either side of, stated as one test.** Sharing a number is enough to
  // be the same PR *unless both sides named a repository and they differ* — a `gh` row carries no
  // repository, so treating absence as disagreement would draw the same PR twice (which an earlier
  // version did); treating a disagreement as absence would fold two repositories' PR 7 into one
  // (which #1071 fixed).
  const sameNumber = reconcilePrs({
    remote: { prs: [{ number: 7, title: "From gh, no repo", url: "https://github.com/o/a/pull/7" }] },
    sessionPrs: [{ number: 7, repository: "o/a" }],
  });
  assert.equal(sameNumber.length, 1, "a gh row with no repository joins the session's by number");

  const differentRepos = reconcilePrs({
    remote: { prs: [{ number: 7, title: "In a", url: "https://github.com/o/a/pull/7" }] },
    sessionPrs: [{ number: 7, repository: "o/b" }],
  });
  assert.equal(differentRepos.length, 2, "both named a repository and they disagree, so two rows");
  // **Both labels carry the repository, including `gh`'s**, which does not send one: it is recovered
  // from the URL so the row reads `o/a#7` rather than `#7`. Without that the panel would spell one
  // PR two ways — `#7` here, `o/a#7` in the client's own panel.
  assert.deepEqual(differentRepos.map((row) => row.label), ["o/a#7", "o/b#7"]);
});

test("an empty answer is an empty list, not an error", () => {
  assert.deepEqual(reconcilePrs({}), []);
  assert.deepEqual(reconcilePrs({ remote: {}, sessionPrs: [] }), []);
});

/* The independent review's counterexamples, each one an input an earlier version got wrong. */

test("a PR on another forge with the same owner/repo#n is a different PR", () => {
  // The URL regex matched any host and then threw the host away, so these merged and the row
  // claimed "opened by this session, open now" for a PR on a forge this session never touched.
  const rows = reconcilePrs({
    remote: { prs: [{ number: 7, title: "Elsewhere", url: "https://forge.example/o/r/pull/7" }] },
    sessionPrs: [{ number: 7, url: "https://github.com/o/r/pull/7" }],
  });
  assert.equal(rows.length, 2);
});

test("the same PR reported through three shapes is one row, whatever the order", () => {
  // First-writer-wins on an alias map drew this as three rows, two of them for o/b#7.
  const rows = reconcilePrs({
    remote: { prs: [{ number: 7, title: "In a", url: "https://github.com/o/a/pull/7" }] },
    sessionPrs: [{ number: 7, url: "https://github.com/o/b/pull/7" }, { number: 7, repository: "o/b" }],
  });
  assert.deepEqual(rows.map((row) => row.label), ["o/a#7", "o/b#7"]);
});

test("casing, a query string, a trailing slash and .git do not make a second PR", () => {
  const rows = reconcilePrs({
    remote: { prs: [{ number: 7, title: "One", url: "https://github.com/o/r/pull/7" }] },
    sessionPrs: [
      { number: 7, repository: "O/R" },
      { url: "https://github.com/o/r/pull/7?utm_source=session" },
      { url: "https://github.com/o/r/pull/7/" },
      { number: 7, repository: "o/r.git" },
    ],
  });
  assert.equal(rows.length, 1);
  assert.deepEqual([...rows[0].sources].sort(), ["gh", "session"]);
});

test("an unparseable URL is not evidence that two reports are the same PR", () => {
  // Lack of identity used to become permission to match on the number alone.
  const rows = reconcilePrs({
    remote: { prs: [{ number: 7, title: "Odd URL", url: "https://gitlab.example/o/a/-/merge_requests/7" }] },
    sessionPrs: [{ number: 7, repository: "o/b" }],
  });
  assert.equal(rows.length, 2);
});

test("a row that gains a repository is relabelled, in the source's own casing", () => {
  const rows = reconcilePrs({
    sessionPrs: [{ url: "https://github.com/AlayaGear/gear-cadre/pull/1053" }, { number: 1053, repository: "AlayaGear/gear-cadre" }],
  });
  assert.equal(rows.length, 1);
  assert.equal(rows[0].label, "AlayaGear/gear-cadre#1053", "not lowercased, and not the URL");
});

test("forge contributions fold into the same rows as the session's own record", () => {
  const url = "https://github.com/o/r/pull/12";
  const rows = reconcilePrs({
    sessionPrs: [{ number: 12, repository: "o/r", url }],
    contributions: [
      { applies: true, forge: "github", requests: [{ number: 12, title: "Fix", url, project: "o/r", instance: "github.com", provenance: { observedOnRemote: true, createdBySession: true } }] },
      { applies: true, forge: "gitlab", requests: [{ number: 7, url: "https://gitlab.com/g/p/-/merge_requests/7", project: "g/p", instance: "gitlab.com", provenance: { createdBySession: true } }] },
    ],
  });
  assert.equal(rows.length, 2);
  assert.deepEqual([...rows[0].sources].sort(), ["gh", "session"]);
  assert.equal(rows[0].title, "Fix");
  assert.deepEqual([...rows[1].sources], ["session"]);
  assert.equal(rows[1].number, 7);
});

test("a contributed request with no provenance is not drawn", () => {
  assert.equal(reconcilePrs({ contributions: [{ applies: true, forge: "github", requests: [{ number: 1, url: "https://github.com/o/r/pull/1" }] }] }).length, 0);
});
