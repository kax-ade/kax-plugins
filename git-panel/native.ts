import type { PluginPanelDocumentMsg, PluginPanelRow, PluginPanelSection } from "@cadre/plugin-frame-runtime";
import { searchWasExhaustive, type Commit, type PullRequest, type RemoteInfo, type RepoSummary, type ReviewContribution } from "./contract.js";

const label = (key: string, values?: Record<string, string | number | boolean>) => ({ message: `summary.git.${key}`, ...(values === undefined ? {} : { values }) });
const baseName = (path: string) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;

export interface NativeGitState {
  repo?: RepoSummary;
  error?: string;
  loading?: boolean;
  prs: readonly PullRequest[];
  remote?: RemoteInfo;
  history?: { ok: boolean; complete: boolean };
  ghSilent: boolean;
  remoteOk?: boolean;
  actionError?: string;
  /** Contributions from the review-request point, for the forge-unavailable note. */
  contributions?: readonly ReviewContribution[];
  forgeUnavailable?: boolean;
}

/** Data only: CADRE owns the components, folds, overflow, theme, language, and link gestures. */
export function gitPanelDocument(state: NativeGitState, actionForPath?: (path: string) => string): PluginPanelDocumentMsg {
  const refresh = { id: "refresh", label: label("refresh") };
  if (state.loading) return { version: 1, blocks: [{ kind: "group", id: "git", title: label("groupTitle"), layout: "flat", refresh, sections: [{ kind: "section", id: "branch", title: label("branchTitle"), heading: "hidden", empty: label("loading") }] }] };
  const blocks: PluginPanelDocumentMsg["blocks"] = [];
  if (state.error !== undefined && state.repo === undefined) blocks.push({ kind: "group", id: "git", title: label("groupTitle"), layout: "flat", refresh, sections: [{ kind: "section", id: "branch", title: label("branchTitle"), heading: "hidden", empty: label("failed", { reason: state.error }), tone: "negative" }] });
  const repo = state.repo;
  const commitRows = (commits: readonly Commit[], source: string): PluginPanelRow[] => commits.map((commit) => ({
    id: `${source}:${commit.sha}`, text: commit.subject, icon: "git-commit", tooltip: label("openCommit", { sha: commit.shortSha, subject: commit.subject }),
    suffix: [{ text: commit.shortSha, mono: true }], action: { id: `commit:${commit.sha}` },
  }));
  if (repo !== undefined) {
    const branch = repo.branch === "" ? label("detached", { sha: repo.detachedSha ?? "" }) : repo.branch ?? "";
    const branchMeta: PluginPanelRow["text"][] = [repo.repoName ?? ""];
    if (repo.isWorktree) branchMeta.push(label("worktreeOf", { repo: baseName(repo.mainRoot ?? repo.repoName ?? "") }));
    if (repo.upstream !== undefined) branchMeta.push(label("aheadBehindAgainst", { ahead: repo.ahead ?? 0, behind: repo.behind ?? 0, upstream: repo.upstream }));
    else branchMeta.push(label("noUpstream"));
    const mine = repo.sessionCommits;
    const branchCommits = repo.commits ?? [];
    const commits: PluginPanelSection = { kind: "section", id: "commits", title: label(mine === undefined ? "commitsTitle" : "sessionCommitsTitle"), rows: commitRows(mine ?? branchCommits, mine === undefined ? "branch" : "session") };
    if ((mine ?? branchCommits).length === 0) commits.empty = label(mine === undefined ? "noCommits" : searchWasExhaustive(repo) ? "noSessionCommits" : "noSessionCommitsFound");
    if (mine !== undefined) {
      if (!searchWasExhaustive(repo)) commits.notes = [label("sessionCommitsPartial")];
      if (branchCommits.length > 0) commits.disclosure = { id: "history", title: label(repo.commitsTruncated ? "branchHistoryTruncated" : "branchHistory", { count: branchCommits.length }), rows: commitRows(branchCommits, "branch") };
    }
    const changes = repo.changes ?? [];
    blocks.push({ kind: "group", id: "git", title: label("groupTitle"), layout: "flat", refresh, sections: [
      { kind: "section", id: "branch", title: label("branchTitle"), heading: "hidden", lines: [{ text: branch, icon: "git-branch", mono: true, meta: branchMeta }], ...(state.actionError === undefined ? {} : { notes: [label("failed", { reason: state.actionError })] }) },
      commits,
      { kind: "section", id: "changes", title: label("changesTitle"), ...(changes.length === 0 ? { empty: label("clean") } : {}), rows: changes.map((change, index) => ({
        id: `change:${index}`, text: baseName(change.path), detail: change.path.includes("/") ? change.path.slice(0, change.path.lastIndexOf("/")) : undefined,
        icon: "file-diff", tooltip: label("openChange", { name: change.path }), action: { id: actionForPath?.(change.path) ?? `change:${index}` },
        suffix: change.binary ? [{ text: label("binary") }] : change.added === undefined && change.removed === undefined ? [] : [{ text: `+${change.added ?? 0}`, tone: "positive", mono: true }, { text: `\u2212${change.removed ?? 0}`, tone: "negative", mono: true }],
      })) },
    ] });
  }
  const notes = [];
  if (state.history !== undefined && !(state.history.ok && state.history.complete)) notes.push(label(state.history.ok ? "prsPartial" : "prsFailed"));
  if (state.ghSilent) notes.push(label("forgeUnavailable"));
  // A contributor that answered `unavailable` is a forge that could not be asked; a session-only
  // row's state is then unknown rather than closed, which is what the hedge says.
  if (state.forgeUnavailable === true && !state.ghSilent) notes.push(label("forgeUnavailable"));
  if (state.remoteOk === false && state.history !== undefined && !state.ghSilent) notes.push(label("remoteFailed"));
  if (state.prs.length > 0 || notes.length > 0) {
    // GitHub-only results are pull requests, GitLab-only ones merge requests, and a checkout whose
    // remotes span both says so. Rows are the same native rows either way.
    const forges = new Set((state.contributions ?? []).map((contribution) => contribution.forge));
    const title = forges.has("gitlab") ? forges.has("github") ? "reviewsTitle" : "mrsTitle" : "prsTitle";
    const prs: PluginPanelSection = { kind: "section", id: "prs", title: label(title), notes,
    rows: state.prs.map((pr, index) => ({ id: `pr:${index}`, text: pr.title ?? pr.label, icon: "external-link", tooltip: label("openLink", { title: pr.title ?? pr.label }),
      suffix: [{ text: pr.number === undefined ? pr.label : `#${pr.number}`, mono: true }], detail: label(pr.sources.has("session") ? pr.sources.has("gh") ? "prSourceBoth" : "prSourceSession" : "prSourceGh"),
      ...(httpUrl(pr.url) === undefined ? {} : { action: { url: httpUrl(pr.url)! } }),
    })),
    };
    const git = blocks.find((block) => block.kind === "group" && block.id === "git");
    if (git?.kind === "group") git.sections.push(prs);
    else blocks.push({ kind: "group", id: "git", title: label("groupTitle"), layout: "flat", refresh, sections: [prs] });
  }
  const remote = state.remote;
  if (remote?.github !== undefined) {
    const issues = remote.issues;
    const numbers = [...new Set(remote.referencedNumbers ?? [])];
    const rows: PluginPanelRow[] = issues === undefined ? numbers.map((number) => ({ id: `reference:${number}`, text: `#${number}`, mono: true, icon: "hash" })) : [...new Map(issues.map((issue) => [issue.number, issue])).values()].map((issue) => {
      const status = issue.state?.toUpperCase();
      return { id: `issue:${issue.number}`, text: issue.title, icon: "circle-dot", iconTone: status === "OPEN" ? "positive" : "muted",
        suffix: [...(status === "OPEN" || status === "CLOSED" ? [{ text: label(status === "OPEN" ? "issueOpen" : "issueClosed") }] : []), { text: `#${issue.number}`, mono: true }],
        ...(httpUrl(issue.url) === undefined ? {} : { action: { url: httpUrl(issue.url)! } }),
      };
    });
    if (rows.length > 0) blocks.push({ kind: "section", id: "issues", title: label(issues === undefined ? "referencesTitle" : "issuesTitle"), rows, ...(issues === undefined ? { notes: [label("referencesUnchecked")] } : {}) });
  }
  return boundDocument({ version: 1, blocks });
}

/** Keep large repositories within both schema and transport limits, with honest omission notes. */
function boundDocument(document: PluginPanelDocumentMsg): PluginPanelDocumentMsg {
  const sections = document.blocks.flatMap((block) => block.kind === "group" ? block.sections : [block]);
  const omitted = new Map<PluginPanelSection, number>();
  for (const section of sections) {
    for (const list of [section.rows, section.disclosure?.rows]) {
      if (list === undefined) continue;
      for (const row of list) {
        const action = row.action;
        if (action !== undefined && ("id" in action ? action.id.length > 256 : action.url.length > 4096)) delete row.action;
      }
      if (list.length > 256) { omitted.set(section, (omitted.get(section) ?? 0) + list.length - 256); list.splice(256); }
    }
  }
  // Long display strings are still useful as previews; actions retain the original path in the controller.
  const result = JSON.parse(JSON.stringify(document, (key, value: unknown) => key !== "url" && key !== "id" && typeof value === "string" && value.length > 2048 ? `${value.slice(0, 2047)}…` : value)) as PluginPanelDocumentMsg;
  const boundedSections = result.blocks.flatMap((block) => block.kind === "group" ? block.sections : [block]);
  const counts = boundedSections.map((_, index) => omitted.get(sections[index]) ?? 0);
  const size = () => new TextEncoder().encode(JSON.stringify(result)).length;
  // Leave room for bridge identity, request metadata, and the omission notes.
  while (size() > 48 * 1024) {
    let largest: PluginPanelRow[] | undefined;
    let owner = -1;
    let weight = 0;
    boundedSections.forEach((section, index) => {
      for (const list of [section.rows, section.disclosure?.rows]) {
        if (list !== undefined && list.length > 0 && JSON.stringify(list).length > weight) {
          weight = JSON.stringify(list).length; largest = list; owner = index;
        }
      }
    });
    if (largest === undefined) break;
    largest.pop(); counts[owner] += 1;
  }
  boundedSections.forEach((section, index) => {
    if (counts[index] > 0) section.notes = [...(section.notes ?? []), label("rowsOmitted", { count: counts[index] })];
  });
  return result;
}

function httpUrl(value: string | undefined): string | undefined {
  try { const url = new URL(value ?? ""); return ["http:", "https:"].includes(url.protocol) && url.username === "" && url.password === "" ? url.href : undefined; } catch { return undefined; }
}
