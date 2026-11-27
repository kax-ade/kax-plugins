import { strict as assert } from "node:assert";
import { test } from "node:test";
import { gitPanelDocument } from "./native.ts";
import { JSDOM } from "jsdom";
import { GitPanelView } from "./view.ts";
import { PluginPanelDocument } from "@cadre/protocol/plugin-panel";

const commit = (sha: string) => ({ sha, shortSha: sha.slice(0, 7), subject: `Commit ${sha}`, author: "test" });

test("a rejected native update restores the visible legacy frame", async () => {
  const dom = new JSDOM("<body></body>");
  const published: unknown[] = [];
  const view = new GitPanelView(dom.window.document.body, { async call(method) {
    if (method.endsWith("vcs.summary")) return { repo: { branch: "main", commits: [], changes: [] } };
    if (method.endsWith("vcs.remote")) return { prs: [] };
    return { events: [], hasMore: false };
  } }, "session", async (document) => {
    published.push(document);
    if (document !== null && published.length > 1) throw new Error("native update refused");
  });
  await view.refresh();
  await new Promise((resolve) => setTimeout(resolve, 0));
  assert.ok(published.includes(null), "the host must restore its frame after accepting an earlier document");
  assert.match(view.root.textContent!, /main/);
  view.dispose();
  dom.window.close();
});

test("native Git groups the branch, chat commits, and single-line changes", () => {
  const document = gitPanelDocument({ repo: { branch: "main", upstream: "origin/main", ahead: 1, behind: 2, commits: [commit("aaaaaaa"), commit("bbbbbbb")], sessionCommits: [commit("bbbbbbb")], sessionCommitsComplete: true, changes: [{ path: "src/app.ts", status: "modified", added: 2, removed: 1 }] }, prs: [], ghSilent: false });
  const git = document.blocks[0];
  assert.equal(git.kind, "group");
  if (git.kind !== "group") return;
  assert.deepEqual(git.sections.map((section) => section.id), ["branch", "commits", "changes"]);
  assert.equal(git.sections[1].rows![0].id, "session:bbbbbbb");
  assert.equal(git.sections[1].disclosure, undefined);
  assert.equal(git.sections[1].rows!.length, 1);
  assert.deepEqual(git.sections[2].rows![0].action, { id: "change:0" });
  assert.deepEqual(git.sections[2].rows![0].tooltip, { message: "summary.git.openChange", values: { name: "src/app.ts" } });
  assert.equal(git.sections[2].rows![0].detail, undefined);
  assert.equal(git.sections[2].rows![0].text, "app.ts");
});

test("large change lists and long paths stay within schema and envelope bounds", () => {
  const changes = Array.from({ length: 400 }, (_, index) => ({ path: `${"nested/".repeat(160)}${index}/index.ts`, status: "modified" }));
  const document = gitPanelDocument({ repo: { branch: "main", changes }, prs: [], ghSilent: false });
  assert.ok(PluginPanelDocument.safeParse(document).success);
  assert.ok(new TextEncoder().encode(JSON.stringify(document)).length < 60 * 1024);
  const git = document.blocks[0];
  if (git.kind !== "group") assert.fail("missing group");
  const section = git.sections[2];
  assert.ok(section.rows!.length > 0 && section.rows!.length < changes.length);
  assert.ok(section.notes!.some((note) => typeof note !== "string" && note.message === "summary.git.rowsOmitted"));
});

test("a branchless first summary renders and file actions remain bound across refresh", async () => {
  const dom = new JSDOM("<body></body>");
  let path = `${"deep/".repeat(70)}index.ts`;
  const published: import("@cadre/protocol/plugin-panel").PluginPanelDocumentMsg[] = [];
  const view = new GitPanelView(dom.window.document.body, { async call(method) {
    if (method.endsWith("vcs.summary")) return { repo: { changes: [{ path, status: "modified" }] } };
    if (method.endsWith("vcs.remote")) return { prs: [] };
    return { events: [], hasMore: false };
  } }, "session", async (document) => { if (document !== null) published.push(document); });
  await view.refresh();
  const git = published.at(-1)!.blocks[0];
  if (git.kind !== "group") assert.fail("missing group");
  const action = git.sections[2].rows![0].action;
  if (action === undefined || !("id" in action)) assert.fail("missing action");
  const original = path;
  assert.equal(view.reviewTarget(action.id), `worktree:${original}`);
  path = "new.ts";
  await view.refresh();
  assert.equal(view.reviewTarget(action.id), `worktree:${original}`, "an old visible row must never open another file after refresh");
  view.dispose(); dom.window.close();
});

test("confirmed issue lookup excludes numbers resolved as pull requests or absent", () => {
  const document = gitPanelDocument({ prs: [], ghSilent: false, remote: { github: { owner: "o", repo: "r" }, referencedNumbers: [2, 3], issues: [{ number: 2, title: "Confirmed", url: "https://github.com/o/r/issues/2" }] } });
  assert.equal(document.blocks.length, 1);
  const issues = document.blocks[0];
  if (issues.kind !== "section") assert.fail("missing issues");
  assert.equal(issues.rows!.length, 1);
  assert.equal(issues.rows![0].text, "Confirmed");
});

test("empty session commits preserve uncertainty and missing repos stay absent", () => {
  const absent = gitPanelDocument({ prs: [], ghSilent: false });
  assert.deepEqual(absent.blocks, []);
  const document = gitPanelDocument({ repo: { sessionCommits: [] }, prs: [], ghSilent: false });
  const git = document.blocks[0];
  if (git.kind !== "group") assert.fail("missing group");
  assert.deepEqual(git.sections[1].empty, { message: "summary.git.noSessionCommitsFound" });
  assert.equal(document.version, 3);
  assert.deepEqual(git.sections[1].help, { message: "summary.git.sessionCommitsPartial" });
  assert.equal(git.sections[1].notes, undefined);
});

test("partial PR history is heading help, while read failures remain notes", () => {
  for (const ok of [true, false]) {
    const document = gitPanelDocument({ prs: [], ghSilent: false, history: { ok, complete: false } });
    const git = document.blocks[0];
    if (git.kind !== "group") assert.fail("missing Git group");
    const prs = git.sections[0];
    assert.deepEqual(prs.help, ok ? { message: "summary.git.prsPartial" } : undefined);
    assert.deepEqual(prs.notes, ok ? [] : [{ message: "summary.git.prsFailed" }]);
    assert.equal(PluginPanelDocument.safeParse(document).success, true);
  }
});

test("native links reject unsafe URLs while keeping session PR provenance", () => {
  const document = gitPanelDocument({ prs: [{ label: "o/r#1", title: "PR", url: "javascript:alert(1)", number: 1, sources: new Set(["session"]) }], ghSilent: true });
  const git = document.blocks[0];
  if (git.kind !== "group") assert.fail("missing Git group");
  const section = git.sections.find((section) => section.id === "prs")!;
  assert.equal(section.rows![0].action, undefined);
  assert.deepEqual(section.rows![0].detail, { message: "summary.git.prSourceSession" });
});

test("summary errors preserve independent PRs and action bounds never rewrite destinations", () => {
  const longUrl = `https://github.com/o/r/pull/1?body=${"a".repeat(2500)}`;
  const document = gitPanelDocument({ error: "Unavailable", prs: [{ label: "PR", url: longUrl, sources: new Set(["session"]) }], ghSilent: false });
  assert.ok(PluginPanelDocument.safeParse(document).success);
  assert.equal(document.blocks.length, 1);
  const git = document.blocks[0];
  if (git.kind !== "group") assert.fail("missing Git group");
  const prs = git.sections.find((section) => section.id === "prs")!;
  assert.deepEqual(prs.rows![0].action, { url: longUrl });
  const oversized = gitPanelDocument({ repo: { changes: [{ path: "file.ts", status: "modified" }] }, prs: [], ghSilent: false }, () => "x".repeat(257));
  assert.ok(PluginPanelDocument.safeParse(oversized).success);
  const group = oversized.blocks[0];
  if (group.kind !== "group") assert.fail("missing Git");
  assert.equal(group.sections[2].rows![0].action, undefined);
});

test("pull requests belong to the flat Git group after changes", () => {
  const document = gitPanelDocument({ repo: { branch: "main", changes: [] }, prs: [{ label: "PR", url: "https://github.com/o/r/pull/1", sources: new Set(["session"]) }], ghSilent: false });
  assert.equal(document.blocks.length, 1);
  const git = document.blocks[0];
  if (git.kind !== "group") assert.fail("missing Git group");
  assert.equal(git.layout, "flat");
  assert.deepEqual(git.sections.map((section) => section.id), ["branch", "commits", "changes", "prs"]);
});

test("confirmed issues and unchecked references remain distinct", () => {
  for (const issues of [undefined, [{ number: 2, title: "Issue", url: "https://github.com/o/r/issues/2" }]]) {
    const document = gitPanelDocument({ prs: [], ghSilent: false, remote: { github: { owner: "o", repo: "r" }, referencedNumbers: [2], issues } });
    const section = document.blocks[0];
    if (section.kind !== "section") assert.fail("missing issue section");
    assert.equal(section.rows![0].icon, issues === undefined ? "hash" : "circle-dot");
    assert.equal(section.notes?.length ?? 0, issues === undefined ? 1 : 0);
  }
});
