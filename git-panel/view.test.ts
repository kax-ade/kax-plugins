/**
 * The section's frame, rendered into jsdom against a fake bridge.
 *
 * The reconciliation itself is `model.test.ts`'s; this is what the *document* does with it — which
 * reads it makes, what it draws when a read fails, how a row says where it came from, and the one
 * thing it must never draw: a clickable link to a non-`http(s)` URL.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { GitPanelView, READ_METHODS, safeHttpUrl, sourceText } from "./view.ts";

/**
 * A bridge that answers each method from a table, and records what was asked.
 *
 * # It resolves the value and rejects a refusal — the host's real contract
 *
 * The old fake returned `{ ok, value }` resolved envelopes, which is the shape the frame wrongly
 * expected. That is why the suite passed while the panel drew nothing: a fake fed the plugin's own
 * invented shape proves only that the plugin is self-consistent. This one resolves the **bare
 * value**, exactly as `frame-runtime/index.ts` does, and **throws** for a refusal, exactly as it
 * does for a `cadre-plugin-bridge.error` — so a read that would fail against the host fails here.
 */
function fakeBridge(answers: Partial<Record<string, unknown | Error>>) {
  const calls: { method: string; params: unknown }[] = [];
  return {
    calls,
    call: async (method: string, params: unknown) => {
      calls.push({ method, params });
      const answer = answers[method];
      // An `Error` in the table is a **refusal**, which the host sends as an error frame the runtime
      // rejects with. Anything else — including a method the table omits — resolves as a value.
      if (answer instanceof Error) throw answer;
      return answer;
    },
  };
}

/**
 * Mount the view. **`bound: false` for the unbound case**, and not a `sessionId = "s-1"` default: a
 * default parameter treats an explicit `undefined` as "use the default", so a test passing
 * `undefined` to mean "no session" got `"s-1"` and exercised the bound path instead — which is how
 * the no-session test first passed its setup and failed its assertion.
 */
function mount(bridge: ReturnType<typeof fakeBridge>, bound = true) {
  const dom = new JSDOM("<!doctype html><body></body>");
  const view = new GitPanelView(dom.window.document.body, bridge, bound ? "s-1" : undefined);
  return { dom, view, root: view.root };
}

/**
 * A `vcs.summary` answer as the daemon actually sends it: the repository **nested under `repo`**.
 *
 * Spelled out rather than wrapped in a helper, because the nesting is the defect: a fixture that put
 * these fields at the top level would pass against a view that read them there, which is exactly how
 * the second half of #1116 stayed invisible.
 */
const summary = {
  type: "vcs.summary.result",
  requestId: "r-1",
  sessionId: "s-1",
  repo: {
    repoName: "gear-cadre",
    root: "/repo/gear-cadre",
    branch: "feat/git",
    isWorktree: false,
    ahead: 2,
    behind: 1,
    commits: [],
    changes: [{ path: "a.ts", status: "modified" }],
  },
};

/** The remote answer, as `vcs.remote` sends it. */
const remote = (prs: unknown[] = []) => ({
  type: "vcs.remote.result", requestId: "r-1", sessionId: "s-1",
  remoteUrl: "https://github.com/o/r", github: { owner: "o", repo: "r" }, prs,
});

/** A `session.history.result` page, the shape `plugin.data.sessions.events` clamps and forwards. */
const page = (events: unknown[], more: { hasMore?: boolean; cursor?: string } = {}) => ({
  type: "session.history.result", requestId: "r-1", machineId: "m-1", sessionId: "s-1",
  events, hasMore: more.hasMore ?? false, ...(more.cursor === undefined ? {} : { cursor: more.cursor }),
});

/** A commit, as `VcsCommit` spells one. */
const commit = (n: number, subject: string) => ({
  sha: String(n).repeat(40), shortSha: String(n).repeat(7), subject, author: "Liu", at: "2026-10-01T00:00:00Z",
});

test("reads exactly the three data methods, each with the session", async () => {
  // The whole of this frame's reach. A method outside the manifest's `data:sessions` / `data:git`
  // would be refused by the host, so the set is also the set the manifest must declare.
  const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]) });
  const { view } = mount(bridge);
  await view.refresh();
  // Literal names, not `READ_METHODS`: asserting the constant against itself passes whatever it
  // says, including a method the manifest does not declare.
  assert.deepEqual(
    [...new Set(bridge.calls.map((call) => call.method))].sort(),
    ["plugin.data.sessions.events", "plugin.data.vcs.remote", "plugin.data.vcs.summary"],
  );
  for (const call of bridge.calls) assert.deepEqual(call.params, { sessionId: "s-1" });
});

test("native PR evidence pairs across pages, keeps reading clamped pages, and detects incomplete cursors", async () => {
  for (const skipped of [0, 2]) {
    const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote() });
    const original = bridge.call;
    let reads = 0;
    bridge.call = async (method, params) => {
      if (method !== READ_METHODS[2]) return original(method, params);
      reads++;
      return reads === 1
        ? { ...page([{ event: { kind: "tool_result", data: { toolCallId: "pr", output: "https://github.com/o/r/pull/12", isError: false } } }], { hasMore: true, cursor: "older" }), skipped }
        : page([{ event: { kind: "tool_call", data: { toolCallId: "pr", input: { cmd: "gh pr create" } } } }]);
    };
    const { view, root } = mount(bridge);
    await view.refresh();
    assert.equal(reads, 2);
    assert.equal(root.querySelector(".git-panel-pr")?.getAttribute("data-sources"), "session");
    assert.equal(root.textContent!.includes("Only this session's recent history"), skipped > 0);
  }
  for (const cursor of [undefined, "stuck"]) {
    const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([], { hasMore: true, cursor }) });
    const { view, root } = mount(bridge);
    await view.refresh();
    assert.match(root.textContent!, /Only this session's recent history/);
    assert.ok(bridge.calls.filter((call) => call.method === READ_METHODS[2]).length <= 2);
  }
});

test("draws the branch, ahead/behind and the change count", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]) });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.querySelector(".git-panel-ref")!.textContent!, /feat\/git.*2 ahead, 1 behind/);
  assert.equal(root.querySelector(".git-panel-changes")!.textContent, "1 changed");
});

test("one PR from both sources is one row, marked with both", async () => {
  // **The dogfooding case.** The session opened #1053 and it is still open, so `gh` reports it and
  // the transcript recorded it. One row, and it says both.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: summary,
    [READ_METHODS[1]]: remote([{ number: 1053, title: "Add the git panel", url: "https://github.com/o/r/pull/1053" }]),
    [READ_METHODS[2]]: page([{ event: { kind: "pr", data: { number: 1053, repository: "o/r", url: "https://github.com/o/r/pull/1053" } } }]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  const rows = root.querySelectorAll(".git-panel-pr");
  assert.equal(rows.length, 1);
  assert.equal(rows[0].getAttribute("data-sources"), "gh+session");
  assert.equal(rows[0].querySelector(".git-panel-pr-label")!.textContent, "o/r#1053");
  assert.equal(rows[0].querySelector(".git-panel-pr-title")!.textContent, "Add the git panel");
});

test("a session-only PR says so, and gh being silent is hedged rather than read as closed", async () => {
  // `gh` is not installed, so its list is empty *for a reason*. A PR this session opened is still
  // drawn — the transcript recorded it — but the panel cannot say whether it is open, and says that.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: summary,
    [READ_METHODS[1]]: { ...remote(), unavailable: "gh is not installed" },
    [READ_METHODS[2]]: page([{ event: { kind: "pr", data: { number: 900, repository: "o/r" } } }]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  const row = root.querySelector(".git-panel-pr")!;
  assert.equal(row.getAttribute("data-sources"), "session");
  assert.equal(row.querySelector(".git-panel-pr-source")!.textContent, "Opened by this session");
  assert.ok(root.querySelector(".git-panel-note"), "the hedge is drawn when gh could not be asked");
});

test("a javascript: URL from gh is drawn as text, never as a link", async () => {
  // **The security case, and the reason the check is here.** `vcs.remote`'s `prs[].url` is a bare
  // string straight from `gh`, and a remote is configured by whoever cloned the repository — so it
  // is not validated the way a session's `pr` event is. It must reach no `href`.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: summary,
    [READ_METHODS[1]]: remote([{ number: 1, title: "Hostile", url: "javascript:alert(document.domain)" }]),
    [READ_METHODS[2]]: page([]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  /*
    **The row is asserted first, and that is the whole point of the positive half.** Two
    `assert.equal(..., null)` lines are satisfied by a reader that draws *nothing* — which is exactly
    what the envelope bug did, and this test passed against it. A test for "the hostile URL is
    suppressed" has to establish that there was a row whose URL could have been drawn.
  */
  const row = root.querySelector(".git-panel-pr");
  assert.ok(row, "the hostile PR is still a row");
  // `#1`, not `o/r#1`: this URL is unparseable as a GitHub one, so the number is all there is to
  // label the row with. The point being asserted is that a row exists at all.
  assert.equal(row.querySelector(".git-panel-pr-label")!.textContent, "#1");
  assert.equal(row.querySelector(".git-panel-pr-title")!.textContent, "Hostile");
  assert.equal(root.querySelector("a"), null, "no anchor anywhere");
  assert.equal(root.querySelector(".git-panel-pr-url"), null, "a javascript: URL is not shown at all");
});

test("a safe URL is shown in full, since the sandboxed frame cannot open it", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: summary,
    [READ_METHODS[1]]: remote([{ number: 5, title: "Fine", url: "https://github.com/o/r/pull/5" }]),
    [READ_METHODS[2]]: page([]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelector("a"), null, "no anchor: allow-scripts without allow-popups cannot open one");
  assert.equal(root.querySelector(".git-panel-pr-url")!.textContent, "https://github.com/o/r/pull/5");
});

test("a failed read draws its own absence and does not take the other sections with it", async () => {
  // Three independent facts. The machine refusing the summary must not cost the PRs `gh` answered.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: new Error("machine unreachable"),
    [READ_METHODS[1]]: remote([{ number: 5, title: "Still here", url: "https://github.com/o/r/pull/5" }]),
    [READ_METHODS[2]]: page([]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.querySelector(".git-panel-error")!.textContent!, /Could not read/);
  assert.doesNotMatch(root.textContent!, /not in a git repository/, "a failure is not reported as an absence");
  assert.equal(root.querySelectorAll(".git-panel-pr").length, 1, "the answered section still draws");
});

test("no session means no reads, and says so", async () => {
  const bridge = fakeBridge({});
  const { view, root } = mount(bridge, false);
  await view.refresh();
  assert.equal(bridge.calls.length, 0, "a frame not yet bound to a session makes no calls");
  assert.match(root.textContent!, /not bound to a session/);
});

test("the source sentence names the source rather than implying a state", () => {
  assert.equal(sourceText(new Set(["session", "gh"])), "Opened by this session, open now");
  assert.equal(sourceText(new Set(["gh"])), "Open on this branch");
  assert.equal(sourceText(new Set(["session"])), "Opened by this session");
});

test("safeHttpUrl admits http(s) and refuses everything a browser would treat otherwise", () => {
  assert.equal(safeHttpUrl("https://github.com/o/r/pull/1"), "https://github.com/o/r/pull/1");
  assert.equal(safeHttpUrl("http://example.test/x"), "http://example.test/x");
  for (const hostile of ["javascript:alert(1)", "data:text/html,<script>", "file:///etc/passwd", "vbscript:x", "not a url", ""]) {
    assert.equal(safeHttpUrl(hostile), undefined, `${hostile} must be refused`);
  }
  assert.equal(safeHttpUrl(undefined), undefined);
});

test("walks the session's history by cursor, so an older PR is not lost", async () => {
  // One page used to be read. A merged PR outside it — exactly the one gh no longer lists — vanished.
  const pages = [
    page([], { hasMore: true, cursor: "c1" }),
    page([{ event: { kind: "pr", data: { number: 900, repository: "o/r" } } }]),
  ];
  const seen: unknown[] = [];
  const bridge = {
    calls: [] as { method: string; params: unknown }[],
    call: async (method: string, params: unknown) => {
      if (method === "plugin.data.sessions.events") {
        seen.push(params);
        return pages[seen.length - 1] ;
      }
      return method === "plugin.data.vcs.summary" ? summary : remote();
    },
  };
  const { view, root } = mount(bridge as never);
  await view.refresh();
  assert.deepEqual(seen, [{ sessionId: "s-1" }, { sessionId: "s-1", cursor: "c1" }]);
  assert.equal(root.querySelector(".git-panel-pr-label")!.textContent, "o/r#900");
  assert.match(root.textContent!, /^(?!.*recent history)/s, "a history read to the start is not called partial");
});

test("says so when the history was not read to the start, instead of claiming no PRs", async () => {
  const bridge = {
    call: async (method: string) => method === "plugin.data.sessions.events"
      ? page([], { hasMore: true, cursor: "more" })
      : method === "plugin.data.vcs.summary" ? summary : remote(),
  };
  const { view, root } = mount(bridge as never);
  await view.refresh();
  assert.match(root.textContent!, /not every source could be read/);
  assert.match(root.textContent!, /recent history/);
});

/*
  The three regressions this change is, one test each. Every one of them fails against the frame as
  it shipped, and each fails for its own reason — which is the point: they are three defects, not one
  bug with three symptoms, and a fix for one leaves the other two red.
*/

test("a read that resolves the bare value is drawn, not reported as a failure (#1116)", async () => {
  /*
    **The envelope, as an assertion.** The host resolves the reader's value with no `{ok, value}`
    around it (`pluginDataSeam.test.ts` pins exactly this across a real channel). The old `read()`
    tested `envelope?.ok === true` on that value, which is `false` for every reply the host sends, so
    the panel drew "Could not read this session's git information." for a read that had succeeded —
    which is what the owner saw.
  */
  const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]) });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelector(".git-panel-error"), null, "a successful read must not draw the failure line");
  assert.doesNotMatch(root.textContent!, /Could not read/);
  // And the data it carried is on screen, so this is not passing by drawing nothing at all.
  assert.match(root.querySelector(".git-panel-ref")!.textContent!, /feat\/git/);
});

test("the repository is read out of the answer's `repo`, where the daemon puts it", async () => {
  /*
    **The second half of #1116, and it survives fixing the first.** Even with the envelope gone, the
    old `render()` read `summary.branch`, `summary.changes` and `summary.notRepo` off the *answer* —
    and the daemon nests all of them under `repo` (`VcsSummaryResult`). So every one was `undefined`:
    a repo with a branch, a change and a commit drew a blank line. A fixture with these fields at the
    top level would pass against that code, which is how the defect stayed invisible.
  */
  const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]) });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.match(root.querySelector(".git-panel-ref")!.textContent!, /feat\/git/, "the branch is the nested one");
  assert.equal(root.querySelector(".git-panel-changes")!.textContent, "1 changed", "and so is the change count");
  assert.doesNotMatch(root.textContent!, /not in a git repository/, "an answer with a `repo` is not `notRepo`");
});

test("`notRepo` is an answer drawn as one, and a failed `git` is not drawn as `notRepo`", async () => {
  /*
    **Two facts that look the same from here and must not be drawn the same.** `notRepo` is the
    daemon saying it asked `git rev-parse` and was told no — a fact about the session, and a session
    in `/tmp` is perfectly healthy. An answer with no `repo` and no `notRepo` is the daemon having
    nothing to say (a `git` that ran and failed), which is a fact about the machine.
  */
  const notRepo = fakeBridge({
    [READ_METHODS[0]]: { type: "vcs.summary.result", sessionId: "s-1", notRepo: true },
    [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]),
  });
  const a = mount(notRepo);
  await a.view.refresh();
  assert.match(a.root.textContent!, /not in a git repository/);
  assert.equal(a.root.querySelector(".git-panel-error"), null, "a fact about the session is not an error");

  const failed = fakeBridge({
    [READ_METHODS[0]]: { type: "vcs.summary.result", sessionId: "s-1", error: "fatal: bad object HEAD" },
    [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]),
  });
  const b = mount(failed);
  await b.view.refresh();
  assert.doesNotMatch(b.root.textContent!, /not in a git repository/, "a broken git is not an absence");
  assert.match(b.root.querySelector(".git-panel-error")!.textContent!, /Could not read/);
});

test("draws this chat's commits under their own heading, and the branch's behind a disclosure", async () => {
  /*
    **#1157 bug 2's plugin half.** The frame showed no commits at all; the brief is that it shows the
    ones this chat made, titled "Commits by this chat", with the branch's history folded underneath —
    the built-in's shape (`GitSections.tsx` `CommitsSection`).
  */
  const bridge = fakeBridge({
    [READ_METHODS[0]]: {
      ...summary,
      repo: {
        ...summary.repo,
        commits: [commit(1, "fix(desktop): the branch's own"), commit(2, "chore: another")],
        sessionCommits: [commit(3, "the chat's own commit")],
        sessionCommitsComplete: true,
      },
    },
    [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();

  const headings = [...root.querySelectorAll(".git-panel-heading")].map((h) => h.textContent);
  assert.ok(headings.includes("Commits by this chat"), `expected the session heading, got ${JSON.stringify(headings)}`);

  const mine = [...root.querySelectorAll(".git-panel-session-commit")];
  assert.equal(mine.length, 1, "the chat's commit, not the branch's two");
  assert.equal(mine[0].querySelector(".git-panel-commit-subject")!.textContent, "the chat's own commit");
  assert.equal(mine[0].querySelector(".git-panel-commit-sha")!.textContent, "3333333");

  // The branch's history is present but folded: inside a `<details>`, which is closed until asked.
  const details = root.querySelector(".git-panel-branch-history")!;
  assert.equal(details.hasAttribute("open"), false, "the branch's history starts folded");
  assert.equal(details.querySelector("summary")!.textContent, "Branch history (2 commits)");
  assert.equal(details.querySelectorAll(".git-panel-commit").length, 2);
});

test("an empty session-commit list claims nothing the search did not earn", async () => {
  /*
    **The honest empty state.** An empty list means "this chat has not committed" only when
    `sessionCommitsComplete` says the search was exhaustive. With the flag false it means only that
    nothing was *found* — and the panel must not upgrade that into a claim about the chat. The flag is
    optional on the wire, so absent must read as false and never as true.
  */
  const draw = async (sessionCommits: unknown, complete?: boolean) => {
    const bridge = fakeBridge({
      [READ_METHODS[0]]: {
        ...summary,
        repo: { ...summary.repo, commits: [], sessionCommits, ...(complete === undefined ? {} : { sessionCommitsComplete: complete }) },
      },
      [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]),
    });
    const { view, root } = mount(bridge);
    await view.refresh();
    return root;
  };

  const earned = await draw([], true);
  assert.match(earned.textContent!, /This chat has not committed on this branch/);
  assert.equal(earned.querySelector(".git-panel-note"), null, "an exhaustive search needs no hedge");

  const bounded = await draw([], false);
  assert.match(bounded.textContent!, /No commits by this chat were found/);
  assert.doesNotMatch(bounded.textContent!, /has not committed/, "a partial search may not claim the chat made none");
  assert.match(bounded.querySelector(".git-panel-note")!.textContent!, /not exhaustive/);

  // **Absent is not exhaustive.** An older daemon that sends the list without the flag.
  const silent = await draw([]);
  assert.match(silent.textContent!, /No commits by this chat were found/);
  assert.doesNotMatch(silent.textContent!, /has not committed/);
});

test("a partial search says so even when it did find commits, and never claims which bound bit", async () => {
  // The list may be **short**, not just absent — the same hedge, for the same reason. And the
  // sentence names no cause: the transcript window, the branch walk and the reply cap are three
  // different bounds and the panel cannot tell which one it hit.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: {
      ...summary,
      repo: { ...summary.repo, commits: [], sessionCommits: [commit(4, "found so far")], sessionCommitsComplete: false },
    },
    [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelectorAll(".git-panel-session-commit").length, 1, "the rows it did find are still drawn");
  const note = root.querySelector(".git-panel-note")!.textContent!;
  assert.match(note, /not exhaustive/);
  for (const cause of ["transcript", "window", "cap", "1000", "branch walk"]) {
    assert.doesNotMatch(note, new RegExp(cause, "i"), `the hedge must not name a cause ("${cause}")`);
  }
});

test("a daemon that cannot say which commits are the chat's titles the section for what it shows", async () => {
  // `sessionCommits` absent: an older daemon, or a vendor with no transcript. The heading then names
  // whose the commits are — the branch's — so nothing on screen claims them for this chat.
  const bridge = fakeBridge({
    [READ_METHODS[0]]: { ...summary, repo: { ...summary.repo, commits: [commit(5, "someone else's")] } },
    [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]),
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  const headings = [...root.querySelectorAll(".git-panel-heading")].map((h) => h.textContent);
  assert.ok(headings.includes("Commits"), `expected the fallback heading, got ${JSON.stringify(headings)}`);
  assert.ok(!headings.includes("Commits by this chat"), "nothing may claim these are the chat's");
  assert.equal(root.querySelector(".git-panel-branch-history"), null, "there is no branch history to fold when it is the list");
  assert.equal(root.querySelectorAll(".git-panel-commit").length, 1);
});

test("a forge that did not answer is never drawn as a confirmed absence", async () => {
  /*
    **The line between "there are none" and "nobody asked".** `gh` reports `unavailable` when it is
    absent or unauthenticated and `error` when it failed; both are statements about the *machine*, and
    their `prs` is absent. Drawing "No pull requests." over one presents an unknown as a fact.

    This was reachable only after the envelope fix: while the frame read an envelope no host sends,
    every read was a failure and the hedge was drawn unconditionally — so fixing one defect exposed
    the other, which is why they are asserted together.
  */
  const draw = async (remoteAnswer: unknown) => {
    const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remoteAnswer, [READ_METHODS[2]]: page([]) });
    const { view, root } = mount(bridge);
    await view.refresh();
    return root;
  };

  const answered = await draw(remote());
  assert.match(answered.textContent!, /No pull requests\./, "an answered empty list is a fact");

  for (const [name, answer] of Object.entries({
    "gh unavailable": { ...remote(), prs: undefined, unavailable: "gh is not installed" },
    "gh errored": { ...remote(), prs: undefined, error: "gh failed" },
  })) {
    const root = await draw(answer);
    assert.doesNotMatch(root.textContent!, /No pull requests\./, `${name} must not be a confirmed absence`);
    assert.match(root.textContent!, /not every source could be read/, `${name} hedges`);
  }
});

test("a history page that errored or was clamped is not read as the end of the history", async () => {
  /*
    **Two ways a page lies about being complete, and neither is `hasMore: false`.** A page carrying
    `error` is the daemon saying it could not read that window — with empty `events`, so it would
    otherwise look like a clean "no PRs". A page carrying `skipped` has had events dropped by the
    bridge's byte clamp, and `hasMore` can still be false beside it: the pages cannot carry them, so
    nothing will ever deliver them, and calling the read complete would turn a lost page into a
    confirmed absence.
  */
  const draw = async (historyPage: unknown) => {
    const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote([{ number: 7, title: "Open", url: "https://github.com/o/r/pull/7" }]), [READ_METHODS[2]]: historyPage });
    const { view, root } = mount(bridge);
    await view.refresh();
    return root;
  };

  const errored = await draw({ type: "session.history.result", sessionId: "s-1", events: [], hasMore: false, error: "cannot read transcript" });
  // `gh` did answer here, so the rows are real and drawn — and the history that could not be read is
  // said in its own sentence rather than passed off as a session with no pull requests of its own.
  assert.doesNotMatch(errored.textContent!, /No pull requests\./, "a failed history is not an absence of pull requests");
  assert.match(errored.querySelector(".git-panel-note")!.textContent!, /could not be read/);
  assert.match(errored.textContent!, /o\/r#7/, "the rows gh did give are still drawn");

  const clamped = await draw({ type: "session.history.result", sessionId: "s-1", events: [], hasMore: false, skipped: 3 });
  assert.match(clamped.textContent!, /recent history/, "a clamped page is not a history read to the start");
});

test("a host that brokers the review point is asked instead of vcs.remote, and a disabled forge contributes nothing", async () => {
  const url = "https://gitlab.com/g/p/-/merge_requests/7";
  const bridge = Object.assign(fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]) }), {
    extensions: async (point: string) => {
      assert.equal(point, "cadre.git-panel.reviewRequests");
      return [
        { pluginId: "cadre.gitlab", pluginName: "GitLab", extensionId: "cadre.gitlab.reviews", status: "ready" as const,
          value: { applies: true, forge: "gitlab", requests: [{ number: 7, title: "Add MR", url, project: "g/p", instance: "gitlab.com", provenance: { observedOnRemote: true } }] } },
        { pluginId: "cadre.github", pluginName: "GitHub", extensionId: "cadre.github.reviews", status: "ready" as const, value: { applies: false, forge: "github" } },
      ];
    },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.ok(!bridge.calls.some((call) => call.method === READ_METHODS[1]), "vcs.remote is not asked when the host brokers");
  assert.equal(root.querySelector(".git-panel-pr")?.getAttribute("data-sources"), "gh");
  assert.match(root.textContent!, /Add MR/);
});

test("a host that cannot broker falls back to vcs.remote", async () => {
  const bridge = Object.assign(fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: remote(), [READ_METHODS[2]]: page([]) }), {
    extensions: async () => { throw new Error("unknown method"); },
  });
  const { view } = mount(bridge);
  await view.refresh();
  assert.ok(bridge.calls.some((call) => call.method === READ_METHODS[1]));
});

test("a forge contribution that spells absent fields as null draws without a failure note", async () => {
  const url = "https://github.com/o/r/pull/3";
  const bridge = Object.assign(fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[2]]: page([]) }), {
    extensions: async () => [{ pluginId: "cadre.github", pluginName: "GitHub", extensionId: "cadre.github.reviews", status: "ready" as const,
      value: { applies: true, forge: "github", unavailable: null, issues: { issues: null, referencedNumbers: null, unavailable: null },
        requests: [{ number: 3, title: "Three", url, project: "o/r", instance: "github.com", provenance: { observedOnRemote: true } }] } }],
  });
  const dom = new JSDOM("<!doctype html><body></body>");
  const published: unknown[] = [];
  const view = new GitPanelView(dom.window.document.body, bridge, "s-1", async (document) => { published.push(document); });
  await view.refresh();
  await new Promise((resolve) => setTimeout(resolve, 0));
  const last = JSON.stringify(published.at(-1));
  assert.match(last, /Three/);
  assert.doesNotMatch(last, /forgeUnavailable/);
});
