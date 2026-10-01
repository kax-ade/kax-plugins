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

type Answer = { ok: boolean; value?: unknown };

/** A bridge that answers each method from a table, and records what was asked. */
function fakeBridge(answers: Partial<Record<string, Answer | Error>>) {
  const calls: { method: string; params: unknown }[] = [];
  return {
    calls,
    call: async (method: string, params: unknown) => {
      calls.push({ method, params });
      const answer = answers[method];
      if (answer instanceof Error) throw answer;
      return answer ?? { ok: false };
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

const summary = {
  ok: true,
  value: { repoName: "gear-cadre", branch: "feat/git", ahead: 2, behind: 1, commits: [], changes: [{ path: "a.ts", status: "modified" }] },
};

test("reads exactly the three data methods, each with the session", async () => {
  // The whole of this frame's reach. A method outside the manifest's `data:sessions` / `data:git`
  // would be refused by the host, so the set is also the set the manifest must declare.
  const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: { ok: true, value: {} }, [READ_METHODS[2]]: { ok: true, value: { events: [] } } });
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

test("draws the branch, ahead/behind and the change count", async () => {
  const bridge = fakeBridge({ [READ_METHODS[0]]: summary, [READ_METHODS[1]]: { ok: true, value: {} }, [READ_METHODS[2]]: { ok: true, value: { events: [] } } });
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
    [READ_METHODS[1]]: { ok: true, value: { prs: [{ number: 1053, title: "Add the git panel", url: "https://github.com/o/r/pull/1053" }] } },
    [READ_METHODS[2]]: { ok: true, value: { events: [{ event: { kind: "pr", data: { number: 1053, repository: "o/r", url: "https://github.com/o/r/pull/1053" } } }] } },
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
    [READ_METHODS[1]]: { ok: true, value: { unavailable: "gh is not installed" } },
    [READ_METHODS[2]]: { ok: true, value: { events: [{ event: { kind: "pr", data: { number: 900, repository: "o/r" } } }] } },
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
    [READ_METHODS[1]]: { ok: true, value: { prs: [{ number: 1, title: "Hostile", url: "javascript:alert(document.domain)" }] } },
    [READ_METHODS[2]]: { ok: true, value: { events: [] } },
  });
  const { view, root } = mount(bridge);
  await view.refresh();
  assert.equal(root.querySelector("a"), null);
  assert.equal(root.querySelector(".git-panel-pr-url"), null, "a javascript: URL is not shown at all");
});

test("a safe URL is shown in full, since the sandboxed frame cannot open it", async () => {
  const bridge = fakeBridge({
    [READ_METHODS[0]]: summary,
    [READ_METHODS[1]]: { ok: true, value: { prs: [{ number: 5, title: "Fine", url: "https://github.com/o/r/pull/5" }] } },
    [READ_METHODS[2]]: { ok: true, value: { events: [] } },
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
    [READ_METHODS[1]]: { ok: true, value: { prs: [{ number: 5, title: "Still here", url: "https://github.com/o/r/pull/5" }] } },
    [READ_METHODS[2]]: { ok: true, value: { events: [] } },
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
    { events: [], hasMore: true, cursor: "c1" },
    { events: [{ event: { kind: "pr", data: { number: 900, repository: "o/r" } } }], hasMore: false },
  ];
  const seen: unknown[] = [];
  const bridge = {
    calls: [] as { method: string; params: unknown }[],
    call: async (method: string, params: unknown) => {
      if (method === "plugin.data.sessions.events") {
        seen.push(params);
        return { ok: true, value: pages[seen.length - 1] };
      }
      return method === "plugin.data.vcs.summary" ? summary : { ok: true, value: { prs: [] } };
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
      ? { ok: true, value: { events: [], hasMore: true, cursor: "more" } }
      : method === "plugin.data.vcs.summary" ? summary : { ok: true, value: { prs: [] } },
  };
  const { view, root } = mount(bridge as never);
  await view.refresh();
  assert.match(root.textContent!, /not every source could be read/);
  assert.match(root.textContent!, /recent history/);
});
