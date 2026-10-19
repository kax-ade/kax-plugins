/**
 * The Perforce section's native document: **data**, never HTML.
 *
 * The host draws the card, the folds, the theme and the language. This module's whole job is to
 * turn the service's answers into the rows a person reads, so it can be tested without a DOM —
 * see `document.test.mjs`.
 *
 * # What each state must say, and why the difference is load-bearing
 *
 * This panel can fail in four distinct ways that all look like "nothing here" if collapsed:
 *
 * - **not a Perforce workspace** — a fact about the directory, fixed by creating a client or by
 *   pointing the plugin at the server;
 * - **not logged in** — a fact about the machine's ticket, fixed with `p4 login`;
 * - **the `p4` executable is missing** — a fact about the machine, fixed by installing Perforce;
 * - **the read failed** — an error, which is not an absence.
 *
 * Drawing all four as "No changelist" would report a broken tool as an empty one, which is the
 * class of mistake the git panel's `#1116` made at the other end of the bridge.
 */

import type { PluginPanelDocumentMsg, PluginPanelRow, PluginPanelSection } from "@cadre/plugin-frame-runtime";
import type { PerforceChange, PerforceChangeRow, PerforceFile, PerforceStatus } from "./contract.js";

type Text = PluginPanelRow["text"];
type Suffix = NonNullable<PluginPanelRow["suffix"]>[number];
type Values = Record<string, string | number | boolean>;

/**
 * A label as the host translates it, from the client's `summary.perforce.*` catalog (en and zh-CN).
 * The document carries keys and values only -- the panel schema is strict, and a key the catalog
 * does not have draws as the key itself, so every key used here must be in both catalogs.
 */
const label = (key: string, values?: Values): Text =>
  (values === undefined ? { message: `summary.perforce.${key}` } : { message: `summary.perforce.${key}`, values });

const basename = (path: string): string => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
const dirname = (path: string): string | undefined => {
  const at = path.search(/[\\/][^\\/]*$/);
  return at <= 0 ? undefined : path.slice(0, at);
};

/** The action suffix on a file row, from its p4 action. */
function actionSuffix(action: string | undefined): Suffix {
  switch (action) {
    case "add":
      return { text: label("added"), tone: "positive" };
    case "delete":
    case "move/delete":
    case "purge":
      return { text: label("deleted"), tone: "negative" };
    case "move/add":
    case "branch":
      return { text: label("renamed"), tone: "positive" };
    case "integrate":
    case "merge":
      return { text: label("integrated"), tone: "muted" };
    default:
      return { text: label("edited") };
  }
}

/** One file row. Its action id comes back through `onPanelAction`; nothing here runs a command. */
function fileRow(file: PerforceFile, index: number): PluginPanelRow {
  const path = file.path ?? file.depotFile;
  const parent = dirname(path);
  return {
    id: `file-${index}`,
    text: basename(path),
    ...(parent === undefined ? {} : { detail: parent }),
    icon: "file-diff",
    tooltip: label("fileTooltip", { path, action: file.action ?? "edit" }),
    suffix: [
      actionSuffix(file.action),
      ...(file.exclusive === true ? [{ text: label("exclusive"), tone: "negative" as const }] : []),
      ...(file.rev === undefined ? [] : [{ text: `#${file.rev}`, mono: true }]),
    ],
  };
}

/** The one section a not-connected state draws: which of the four it is, and how to fix it. */
function problemSection(status: Extract<PerforceStatus, { connected: false }>): PluginPanelSection {
  const hints: Record<string, readonly [Text, Text]> = {
    P4_NO_CLIENT: [label("noClient"), label("noClientHint")],
    P4_NOT_FOUND: [label("noExecutable"), label("noExecutableHint")],
    P4_NOT_LOGGED_IN: [label("notLoggedIn"), label("notLoggedInHint")],
    NO_WORKSPACE: [label("noWorkspace"), label("noWorkspaceHint")],
  };
  const known = status.code === undefined ? undefined : hints[status.code];
  const [headline, ...meta] = known ?? [
    label("failed"),
    ...(status.error === undefined || status.error === "" ? [] : [label("reason", { reason: status.error })]),
  ];
  return {
    kind: "section",
    id: "state",
    title: label("title"),
    heading: "hidden",
    lines: [{ text: headline, icon: "git-branch", meta }],
    tone: known === undefined ? "negative" : "muted",
  };
}

export interface PerforceAnswers {
  readonly status?: PerforceStatus;
  readonly change?: PerforceChange;
  readonly otherChanges?: readonly PerforceChangeRow[];
}

export interface PerforceDrawState {
  readonly loading?: boolean;
  readonly actionError?: string;
  /** The bound changelist's read failed, so its files are unknown -- never drawn as "nothing open". */
  readonly changeFailed?: boolean;
}

const group = (sections: PluginPanelSection[]): PluginPanelDocumentMsg => ({
  version: 2,
  blocks: [{ kind: "group", id: "perforce", title: label("title"), layout: "flat", refresh: { id: "refresh", label: label("refresh") }, sections }],
});

/** The whole document, drawn from whichever answers arrived. */
export function perforceDocument({ status, change, otherChanges = [] }: PerforceAnswers = {}, { loading = false, actionError, changeFailed = false }: PerforceDrawState = {}): PluginPanelDocumentMsg {
  if (status === undefined) {
    return group([{
      kind: "section", id: "state", title: label("title"), heading: "hidden",
      ...(loading ? { empty: label("loading") } : { empty: label("failed"), tone: "negative" as const }),
    }]);
  }
  if (!status.connected) return group([problemSection(status)]);

  const sections: PluginPanelSection[] = [];

  // Where am I: the stream (or the client, on a classic depot), with the client, user and server.
  const meta: Text[] = [
    status.client ?? "",
    label("user", { user: status.user ?? "?" }),
    ...(status.server === undefined ? [] : [status.server]),
    ...(status.loggedIn === false ? [label("notLoggedInShort")] : []),
  ];
  sections.push({
    kind: "section",
    id: "workspace",
    title: label("workspaceTitle"),
    heading: "hidden",
    lines: [{ text: status.stream ?? status.client ?? "", icon: "git-branch", mono: true, meta }],
  });

  // What will this chat submit: the bound changelist and what is open in it.
  const bound = status.boundChange;
  if (bound === undefined) {
    sections.push({ kind: "section", id: "bound", title: label("changeTitle"), empty: label("noBinding"), rows: [] });
  } else {
    // The file list is only known when the changelist read answered **for this changelist**. A read
    // that failed, or that answered for the one bound before a rebind, says nothing about this one --
    // so "Nothing open" is drawn only when `status` itself counted zero files.
    const known = !changeFailed && change?.change === bound.change;
    const files = known ? change.files ?? [] : [];
    const empty = bound.stale === true ? label("staleChange")
      : known || bound.files === 0 ? label("emptyChange")
        : label("changeReadFailed", { count: bound.files });
    // Stale with files still listed: the empty line cannot say it, so a note does.
    const notes: Text[] = [
      ...(bound.stale === true && files.length > 0 ? [label("staleChange")] : []),
      ...(files.length > 256 ? [label("moreFiles", { count: files.length - 256 })] : []),
    ];
    const section: PluginPanelSection = {
      kind: "section",
      id: "bound",
      title: label("changeTitle"),
      badge: bound.change === "default" ? label("defaultChange") : bound.change,
      rows: files.slice(0, 256).map(fileRow),
      ...(files.length === 0 ? { empty } : {}),
      ...(notes.length === 0 ? {} : { notes }),
      ...(bound.stale === true || (!known && bound.files > 0) ? { tone: "negative" as const } : {}),
    };
    const description = change?.description?.split("\n")[0];
    if (description !== undefined && description !== "") {
      section.disclosure = { id: "description", title: label("description"), rows: [{ id: "desc", text: description }] };
    }
    sections.push(section);
  }

  // The others in this client: rows that bind this chat, which is how a person picks one.
  const others = otherChanges.filter((row) => row.change !== bound?.change);
  if (others.length > 0) {
    sections.push({
      kind: "section",
      id: "others",
      title: label("otherChangesTitle"),
      rows: others.slice(0, 12).map((row) => ({
        id: `change-${row.change}`,
        text: row.description === "" ? label("noDescription") : row.description,
        icon: "git-commit",
        tooltip: label("bindTooltip", { change: row.change }),
        suffix: [
          { text: row.change, mono: true },
          ...(row.shelved === true ? [{ text: label("shelved") }] : []),
        ],
        action: { id: `bind:${row.change}` },
      })),
    });
  }

  if (actionError !== undefined) {
    const last = sections[sections.length - 1];
    last.notes = [...(last.notes ?? []), label("actionFailed", { reason: actionError })];
  }
  return group(sections);
}
