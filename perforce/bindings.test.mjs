/**
 * The session → changelist binding rules, tested without a filesystem.
 *
 * The rules are the panel's opinion about *who* a changelist belongs to, and they are the reason
 * this plugin needed a daemon change at all: several chats share one checkout, and a binding keyed
 * by directory would be wrong for all but one of them.
 */

import assert from "node:assert/strict";
import { test } from "node:test";
import { BINDING_LIMIT, BINDING_TTL_MS, bindingOf, parseBindings, withBinding, withOpened } from "./bindings.mjs";

const empty = () => ({ version: 1, bindings: {} });
/** A real clock base: `boundAt: 0` means "the file did not say", which is a different thing. */
const BASE = 1_700_000_000_000;

test("a binding is per chat, not per workspace", () => {
  const one = withBinding(empty(), "session-a", "4792", { now: BASE });
  const two = withBinding(one, "session-b", "4793", { now: BASE });
  assert.equal(bindingOf(two, "session-a", { now: BASE }).change, "4792");
  assert.equal(bindingOf(two, "session-b", { now: BASE }).change, "4793");
});

test("binding again replaces that chat's changelist and leaves the others alone", () => {
  let state = withBinding(empty(), "a", "4792", { now: BASE });
  state = withBinding(state, "b", "4793", { now: BASE });
  state = withBinding(state, "a", "4800", { now: BASE + 1000 });
  assert.equal(bindingOf(state, "a", { now: BASE + 1000 }).change, "4800");
  assert.equal(bindingOf(state, "b", { now: BASE + 1000 }).change, "4793");
});

test("clearing removes the entry rather than storing an empty one", () => {
  let state = withBinding(empty(), "a", "4792", { now: BASE });
  state = withBinding(state, "a", undefined, { now: BASE + 1000 });
  assert.equal(bindingOf(state, "a"), undefined);
  assert.deepEqual(Object.keys(state.bindings), []);
});

test("a call with no session binds nothing", () => {
  // A project-level call names no chat, so there is nothing to key on -- and borrowing another
  // chat's changelist would be the failure this file exists to prevent.
  const state = withBinding(empty(), "", "4792", { now: BASE });
  assert.deepEqual(state.bindings, {});
  assert.equal(withBinding(state, undefined, "4792").bindings.a, undefined);
});

test("old bindings are expired by age", () => {
  const old = withBinding(empty(), "old", "4792", { now: BASE });
  const state = withBinding(old, "new", "4793", { now: BASE + BINDING_TTL_MS + 1 });
  assert.equal(bindingOf(state, "old", { now: BASE + BINDING_TTL_MS + 1 }), undefined, "a chat that ended weeks ago is gone");
  assert.equal(bindingOf(state, "new", { now: BASE + BINDING_TTL_MS + 1 }).change, "4793");
});

test("the store is capped, and the newest bindings are what survives", () => {
  let state = empty();
  for (let index = 0; index < BINDING_LIMIT + 10; index += 1) {
    state = withBinding(state, `session-${index}`, String(4000 + index), { now: BASE + index });
  }
  assert.equal(Object.keys(state.bindings).length, BINDING_LIMIT);
  assert.equal(bindingOf(state, `session-${BINDING_LIMIT + 9}`, { now: BASE + BINDING_LIMIT + 9 }).change, String(4000 + BINDING_LIMIT + 9), "the newest is kept");
  assert.equal(bindingOf(state, "session-0", { now: BASE + BINDING_LIMIT + 9 }), undefined, "the oldest went first");
});

test("a truncated or foreign file is empty rather than an error", () => {
  assert.deepEqual(parseBindings(""), empty());
  assert.deepEqual(parseBindings("{not json"), empty());
  assert.deepEqual(parseBindings("[]"), empty());
  assert.deepEqual(parseBindings('{"version":1,"bindings":null}'), empty());
  // An entry with no `change` names no changelist, and one with no time could never expire (second
  // review, finding 16): neither is a binding.
  assert.deepEqual(parseBindings('{"version":1,"bindings":{"a":{},"b":{"change":"1"},"c":{"change":"2","boundAt":0},"d":{"change":"3","boundAt":5}}}').bindings, { d: { change: "3", boundAt: 5 } });
});

test("a stored binding never carries a non-string change", () => {
  assert.deepEqual(parseBindings('{"version":1,"bindings":{"a":{"change":4792}}}').bindings, {}, "a number is not a changelist id this store keeps");
});

test("expiry applies on read, not only when the store is next written", () => {
  // Review finding 16: an untouched binding stayed live for ever, because only a write pruned it.
  const state = withBinding(empty(), "a", "4792", { now: BASE });
  assert.equal(bindingOf(state, "a", { now: BASE + BINDING_TTL_MS - 1 }).change, "4792");
  assert.equal(bindingOf(state, "a", { now: BASE + BINDING_TTL_MS + 1 }), undefined);
});

test("a binding is this chat's only on the client and server it was made against", () => {
  // Review finding 5: a repointed `.p4config` must not reuse a number that means other work there.
  const state = withBinding(empty(), "a", "4792", { client: "dev_client", server: "p4.test:1666", now: BASE });
  assert.equal(bindingOf(state, "a", { client: "dev_client", server: "p4.test:1666", now: BASE }).change, "4792");
  assert.equal(bindingOf(state, "a", { client: "other_client", server: "p4.test:1666", now: BASE }), undefined);
  assert.equal(bindingOf(state, "a", { client: "dev_client", server: "other:1666", now: BASE }), undefined);
  // An entry from before the fields were recorded is not discarded for lacking them.
  const legacy = parseBindings(JSON.stringify({ version: 1, bindings: { a: { change: "4792", boundAt: BASE } } }));
  assert.equal(bindingOf(legacy, "a", { client: "dev_client", server: "p4.test:1666", now: BASE }).change, "4792");
});

test("a chat's opened files are its own, survive a rebind, and are forgotten one by one", () => {
  let state = withBinding(empty(), "a", "4792", { now: BASE });
  state = withOpened(state, "a", "//d/One.uasset", true);
  state = withOpened(state, "a", "//d/Two.uasset", true);
  state = withOpened(state, "a", "//d/One.uasset", true);
  assert.deepEqual(state.bindings.a.opened, ["//d/Two.uasset", "//d/One.uasset"], "no duplicates; the latest open is last");
  state = withBinding(state, "a", "4793", { now: BASE + 1 });
  assert.deepEqual(state.bindings.a.opened, ["//d/Two.uasset", "//d/One.uasset"], "rebinding does not disown the files");
  state = withOpened(state, "a", "//d/Two.uasset", false);
  state = withOpened(state, "a", "//d/One.uasset", false);
  assert.equal(state.bindings.a.opened, undefined, "an empty list is not stored");
  assert.deepEqual(withOpened(empty(), "nobody", "//d/x", true), empty(), "no binding, nothing recorded");
  // Stored and read back, the list survives the parser.
  const parsed = parseBindings(JSON.stringify(withOpened(state, "a", "//d/x", true)));
  assert.deepEqual(parsed.bindings.a.opened, ["//d/x"]);
});
