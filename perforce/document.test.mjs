/**
 * The panel document, tested as data.
 *
 * The four not-connected states are the reason this file exists: they are the ways a Perforce panel
 * can lie by looking empty, and each has to draw differently. The last test is the other half of
 * the contract: the host draws a key its catalog lacks as the raw key, so every key any state emits
 * must be in the client's `en` and `zh-CN` catalogs.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { PluginPanelDocument } from "@cadre/protocol/plugin-panel";
import { perforceDocument } from "./document.ts";

/** Every `summary.perforce.*` key in a document, so a test asserts *which* state drew. */
function keys(document) {
  const found = [];
  const walk = (value) => {
    if (value === null || typeof value !== "object") return;
    if (typeof value.message === "string") found.push(value.message.replace(/^summary\.perforce\./, ""));
    for (const child of Object.values(value)) walk(child);
  };
  walk(document);
  return found;
}

const connected = (overrides = {}) => ({
  connected: true,
  server: "p4.test:1666",
  user: "alice",
  client: "dev_client",
  stream: "//game/main",
  loggedIn: true,
  ...overrides,
});

const FILES = [
  { depotFile: "//game/main/Source/A.cpp", path: "Source/A.cpp", action: "edit", rev: "2", type: "text" },
  { depotFile: "//game/main/Content/AS_Walk.uasset", path: "Content/AS_Walk.uasset", action: "add", rev: "1", type: "binary+l", exclusive: true },
];

/** One document per state the panel can be in, for the schema and catalog checks below. */
const EVERY_STATE = [
  perforceDocument({}, { loading: true }),
  perforceDocument({}, { loading: false }),
  ...["P4_NO_CLIENT", "P4_NOT_FOUND", "P4_NOT_LOGGED_IN", "NO_WORKSPACE", "P4_FAILED"].map((code) => perforceDocument({ status: { connected: false, code, error: "boom" } })),
  perforceDocument({ status: connected({ loggedIn: false }) }),
  perforceDocument({ status: connected({ boundChange: { change: "default", files: 0, boundAt: 1 } }), change: { change: "default", files: [] } }),
  perforceDocument(
    { status: connected({ boundChange: { change: "4792", files: 2, boundAt: 1 } }), change: { change: "4792", description: "fix the walk\nmore", files: FILES }, otherChanges: [{ change: "4793", description: "", shelved: true }] },
    { actionError: "Changelist 9 does not exist." },
  ),
  perforceDocument({ status: connected({ boundChange: { change: "4792", files: 300, boundAt: 1 } }), change: { change: "4792", files: Array.from({ length: 300 }, (_, index) => ({ depotFile: `//d/f${index}`, action: "edit" })) } }),
  perforceDocument({ status: connected({ boundChange: { change: "4700", files: 0, boundAt: 1, stale: true } }) }),
  perforceDocument({ status: connected({ boundChange: { change: "4792", files: 2, boundAt: 1 } }) }, { changeFailed: true }),
];

test("a stale binding says so, in the error tone, rather than looking merely empty", () => {
  const bound = perforceDocument({ status: connected({ boundChange: { change: "4700", files: 0, boundAt: 1, stale: true } }) })
    .blocks[0].sections.find((section) => section.id === "bound");
  assert.deepEqual(keys({ empty: bound.empty }), ["staleChange"]);
  assert.equal(bound.tone, "negative");
});

test("a failed changelist read is not drawn as an empty changelist", () => {
  // Review finding 14: the read failed, `status` had counted two open files, and the section said
  // "Nothing open in this changelist".
  const bound = perforceDocument({ status: connected({ boundChange: { change: "4792", files: 2, boundAt: 1 } }) }, { changeFailed: true })
    .blocks[0].sections.find((section) => section.id === "bound");
  assert.deepEqual(keys({ empty: bound.empty }), ["changeReadFailed"]);
  assert.equal(bound.empty.values.count, 2);
  assert.equal(bound.tone, "negative");
});

test("loading draws one section saying so, not an empty changelist", () => {
  assert.deepEqual(keys(perforceDocument({}, { loading: true })), ["title", "refresh", "title", "loading"]);
});

test("each not-connected state says which of the four it is", () => {
  for (const [code, key, hint] of [["P4_NO_CLIENT", "noClient", "noClientHint"], ["P4_NOT_FOUND", "noExecutable", "noExecutableHint"], ["P4_NOT_LOGGED_IN", "notLoggedIn", "notLoggedInHint"], ["NO_WORKSPACE", "noWorkspace", "noWorkspaceHint"]]) {
    const document = perforceDocument({ status: { connected: false, code } });
    const found = keys(document);
    assert.ok(found.includes(key) && found.includes(hint), `${code} draws ${key} and ${hint}, got ${found.join(", ")}`);
    assert.equal(document.blocks[0].sections[0].tone, "muted", `${code} is an absence, not a failure`);
  }
});

test("an unknown failure is drawn in the error tone with the server's own sentence", () => {
  const document = perforceDocument({ status: { connected: false, code: "P4_FAILED", error: "connect: Connection refused" } });
  const section = document.blocks[0].sections[0];
  assert.equal(section.tone, "negative");
  assert.deepEqual(keys(document).slice(-2), ["failed", "reason"]);
  assert.equal(section.lines[0].meta[0].values.reason, "connect: Connection refused");
});

test("no answer at all is a failure, never an empty changelist", () => {
  assert.equal(perforceDocument({}, { loading: false }).blocks[0].sections[0].tone, "negative");
});

test("a connected workspace draws its stream, and this chat's changelist with its files", () => {
  const document = perforceDocument({
    status: connected({ boundChange: { change: "4792", files: 2, boundAt: 1 } }),
    change: { change: "4792", description: "fix the walk loop\nsecond line", files: FILES },
  });
  const [workspace, bound] = document.blocks[0].sections;
  assert.equal(workspace.lines[0].text, "//game/main");
  assert.equal(bound.badge, "4792");
  assert.deepEqual(bound.rows.map((row) => row.text), ["A.cpp", "AS_Walk.uasset"]);
  assert.equal(bound.rows[0].detail, "Source");
  assert.deepEqual(keys({ suffix: bound.rows[1].suffix }), ["added", "exclusive"], "a locked binary says so");
  assert.equal(bound.rows[1].suffix.at(-1).text, "#1");
  assert.equal(bound.disclosure.rows[0].text, "fix the walk loop", "the description's first line, folded");
});

test("files from another changelist are never drawn under this chat's", () => {
  // A changelist read that raced a rebind answers for the old one; drawing it would put another
  // changelist's files under this chat's badge.
  const document = perforceDocument({ status: connected({ boundChange: { change: "4792", files: 2, boundAt: 1 } }), change: { change: "4700", files: FILES } });
  assert.deepEqual(document.blocks[0].sections[1].rows, []);
  // And not "nothing open" either: `status` counted two.
  assert.deepEqual(keys({ empty: document.blocks[0].sections[1].empty }), ["changeReadFailed"]);
});

test("an unbound chat says so rather than borrowing the default changelist", () => {
  const bound = perforceDocument({ status: connected() }).blocks[0].sections.find((section) => section.id === "bound");
  assert.deepEqual(keys({ empty: bound.empty }), ["noBinding"]);
  assert.deepEqual(bound.rows, []);
});

test("other changelists in the client are rows that bind, without repeating the bound one", () => {
  const document = perforceDocument({
    status: connected({ boundChange: { change: "4792", files: 0, boundAt: 1 } }),
    change: { change: "4792", files: [] },
    otherChanges: [{ change: "4792", description: "mine" }, { change: "4793", description: "someone else's", shelved: true }],
  });
  const others = document.blocks[0].sections.find((section) => section.id === "others");
  assert.deepEqual(others.rows.map((row) => row.action.id), ["bind:4793"]);
  assert.deepEqual(keys({ suffix: others.rows[0].suffix }), ["shelved"]);
});

test("an expired ticket is a note on the workspace line, not a failure", () => {
  const workspace = perforceDocument({ status: connected({ loggedIn: false }) }).blocks[0].sections[0];
  assert.ok(keys(workspace).includes("notLoggedInShort"));
});

test("a refused action is a note on the last section, and the rest still draws", () => {
  const document = perforceDocument({ status: connected() }, { actionError: "Changelist 9 does not exist." });
  const last = document.blocks[0].sections.at(-1);
  assert.equal(last.notes[0].values.reason, "Changelist 9 does not exist.");
  assert.equal(document.blocks[0].sections[0].id, "workspace");
});

test("every state is a document the host's schema accepts", () => {
  // The schema is `.strict()`: an extra key anywhere refuses the *whole* document, and the host then
  // falls back to an empty frame. So this is the check that the panel draws at all.
  for (const document of EVERY_STATE) {
    const parsed = PluginPanelDocument.safeParse(document);
    assert.ok(parsed.success, JSON.stringify(parsed.error?.issues?.slice(0, 3)));
  }
});

test("every key any state emits is in the client's en and zh-CN catalogs", async () => {
  // The host draws a key it has no string for as the raw key. The catalogs live in gear-cadre, which
  // this repository is always checked out inside (`plugins/`), in CI as well as locally.
  const { summary: en } = await import("../../packages/client/src/i18n/catalogs/en/summary.ts");
  const { summary: zh } = await import("../../packages/client/src/i18n/catalogs/zh-CN/summary.ts");
  const used = new Set(EVERY_STATE.flatMap(keys));
  // i18next resolves `moreFiles` with a count to `moreFiles_one` / `moreFiles_other`.
  const has = (catalog, key) => typeof catalog.perforce?.[key] === "string" || typeof catalog.perforce?.[`${key}_other`] === "string";
  for (const key of used) {
    assert.ok(has(en, key), `summary.perforce.${key} is missing from the en catalog`);
    assert.ok(has(zh, key), `summary.perforce.${key} is missing from the zh-CN catalog`);
  }
  assert.ok(used.size >= 20, `the states above exercise most keys (${used.size})`);
});
