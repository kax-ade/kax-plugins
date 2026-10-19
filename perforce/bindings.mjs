/**
 * Where a chat's changelist binding lives, and why it lives per chat rather than per workspace.
 *
 * # The problem this solves
 *
 * A Perforce client workspace is one directory tree, and CADRE lets several chats run in one
 * checkout at once — that is what a multi-agent control plane is for. Their edits share one
 * `p4 opened` list. A binding keyed by workspace would therefore say "this checkout is on CL 4792"
 * and be wrong for the second chat the moment the first bound one, which makes the panel lie about
 * which changelist the work in front of you will land in.
 *
 * The daemon tells a node service **which session** called it (`body.sessionId`, see
 * `crates/cadred/src/plugins/node_service.rs`), so the key is that id. A call with no session is a
 * project-level call and gets no binding at all rather than a shared one: silently borrowing
 * another chat's changelist is the failure this file exists to prevent.
 *
 * # What an entry records, and why each field is there
 *
 * - `change` — the changelist this chat's work goes into.
 * - `client` and `server` — what the binding was made against. A changelist number means nothing on
 *   another server, and a person who repoints `.p4config` must not have a chat quietly open files
 *   into whatever unrelated changelist happens to carry the same number there. A binding that does
 *   not match the current connection is treated as absent.
 * - `opened` — the depot files **this chat** opened through the plugin. A changelist can be shared
 *   (two chats may bind the same one, and every unbound chat shares `default`), so "open in my
 *   changelist" does not mean "mine". Revert is destructive, and it is allowed only for these.
 *
 * # Why a file in `.cadre/`, and why it refuses a symlink
 *
 * A node service is given no state directory, so the workspace the daemon authorised is the only
 * writable place it knows, and `.cadre/` is where every CADRE plugin keeps per-workspace data.
 * A depot can carry a symlink, so a `.cadre` or `.cadre/perforce` that is a link would point these
 * writes somewhere outside the workspace; each component is checked with `lstat` and a link is
 * refused rather than followed.
 *
 * # Serialisation
 *
 * The read-modify-write below is not locked, deliberately: the daemon holds one request at a time
 * per service child (`asset_studio::supervisor::Supervisor::call` keeps the run lock across the
 * exchange), so two binds never interleave inside this process.
 */

import { lstat, mkdir, readFile, rename, writeFile } from "node:fs/promises";
import { join } from "node:path";

/** Relative to the workspace, beside the other CADRE plugin data. */
export const PERFORCE_DIR = join(".cadre", "perforce");
export const BINDINGS_FILE = join(PERFORCE_DIR, "bindings.json");
/** How many chat bindings a workspace keeps. Oldest are dropped past it. */
export const BINDING_LIMIT = 256;
/** A binding older than this is treated as gone: the chat it named is almost certainly over. */
export const BINDING_TTL_MS = 30 * 24 * 60 * 60 * 1000;
/** How many opened files one chat remembers. A chat that opens more is reverting by hand anyway. */
export const OPENED_LIMIT = 2000;

const empty = () => ({ version: 1, bindings: {} });

/** One stored entry, or `undefined` for anything that is not one. */
function entryOf(value) {
  if (value === null || typeof value !== "object") return undefined;
  if (typeof value.change !== "string" || value.change === "") return undefined;
  // No time, no binding: an entry that cannot be aged would never expire, and this store has never
  // written one without it.
  if (typeof value.boundAt !== "number" || !Number.isFinite(value.boundAt) || value.boundAt <= 0) return undefined;
  const opened = Array.isArray(value.opened) ? value.opened.filter((path) => typeof path === "string" && path !== "") : [];
  return {
    change: value.change,
    ...(typeof value.client === "string" ? { client: value.client } : {}),
    ...(typeof value.server === "string" ? { server: value.server } : {}),
    boundAt: value.boundAt,
    ...(opened.length === 0 ? {} : { opened }),
  };
}

/** Parse the stored file, tolerating a missing, truncated or older one by treating it as empty. */
export function parseBindings(text) {
  if (typeof text !== "string" || text.trim() === "") return empty();
  let value;
  try {
    value = JSON.parse(text);
  } catch {
    return empty();
  }
  if (value === null || typeof value !== "object" || value.bindings === null || typeof value.bindings !== "object") return empty();
  const bindings = {};
  for (const [sessionId, stored] of Object.entries(value.bindings)) {
    const entry = sessionId === "" ? undefined : entryOf(stored);
    if (entry !== undefined) bindings[sessionId] = entry;
  }
  return { version: 1, bindings };
}

const live = (entry, now, ttlMs) => now - entry.boundAt <= ttlMs;
/** Whether `entry` was made against this connection. An unrecorded side matches, for hand-written entries. */
const sameConnection = (entry, client, server) =>
  (client === undefined || entry.client === undefined || entry.client === client)
  && (server === undefined || entry.server === undefined || entry.server === server);

/** Drop expired entries and keep the newest `limit`. */
function pruned(bindings, { now, limit, ttlMs }) {
  const kept = Object.entries(bindings).filter(([, entry]) => live(entry, now, ttlMs));
  kept.sort((a, b) => b[1].boundAt - a[1].boundAt);
  return { version: 1, bindings: Object.fromEntries(kept.slice(0, limit)) };
}

/**
 * The state after binding `sessionId` to `change` (`undefined` clears it), made against `client` on
 * `server`. Rebinding keeps the chat's `opened` list: those files are still the chat's, wherever
 * they sit. Pure, so the rules are testable without a filesystem.
 */
export function withBinding(state, sessionId, change, { client, server, now = Date.now(), limit = BINDING_LIMIT, ttlMs = BINDING_TTL_MS } = {}) {
  if (typeof sessionId !== "string" || sessionId === "") return state;
  const bindings = { ...state.bindings };
  if (change === undefined) delete bindings[sessionId];
  else {
    // The opened list carries over only from a live entry on the same connection: files recorded on
    // another server, or on a binding that has already expired, are not this chat's here, and
    // carrying them would hand `revert` a licence it was never given.
    const before = bindings[sessionId];
    const keep = before !== undefined && live(before, now, ttlMs) && sameConnection(before, client, server) ? before.opened : undefined;
    bindings[sessionId] = {
      change: String(change),
      ...(client === undefined ? {} : { client }),
      ...(server === undefined ? {} : { server }),
      boundAt: now,
      ...(keep === undefined ? {} : { opened: keep }),
    };
  }
  return pruned(bindings, { now, limit, ttlMs });
}

/** The state after recording (`add`) or forgetting (`!add`) that this chat opened `depotFile`. */
export function withOpened(state, sessionId, depotFile, add) {
  const entry = state.bindings[sessionId];
  if (entry === undefined) return state;
  const opened = (entry.opened ?? []).filter((path) => path !== depotFile);
  if (add) opened.push(depotFile);
  const next = { ...entry, ...(opened.length === 0 ? {} : { opened: opened.slice(-OPENED_LIMIT) }) };
  if (opened.length === 0) delete next.opened;
  return { version: 1, bindings: { ...state.bindings, [sessionId]: next } };
}

/**
 * The binding for one chat **on this connection**, or `undefined`: none stored, expired, or made
 * against another client or server. An entry from before those fields were recorded matches any.
 */
export function bindingOf(state, sessionId, { client, server, now = Date.now(), ttlMs = BINDING_TTL_MS } = {}) {
  if (typeof sessionId !== "string" || sessionId === "") return undefined;
  const entry = state.bindings[sessionId];
  if (entry === undefined || !live(entry, now, ttlMs) || !sameConnection(entry, client, server)) return undefined;
  return entry;
}

/**
 * Refuse a symlink anywhere on the path to the store. `missing` components are fine (the first bind
 * creates them); a link is not, because writing through it would leave the workspace.
 */
async function checkedStore(workspace) {
  let current = workspace;
  for (const part of [".cadre", "perforce", "bindings.json"]) {
    current = join(current, part);
    let info;
    try {
      info = await lstat(current);
    } catch (error) {
      if (error?.code === "ENOENT") return join(workspace, BINDINGS_FILE);
      throw error;
    }
    if (info.isSymbolicLink()) {
      throw Object.assign(new Error(`${current} is a symbolic link; the Perforce plugin will not follow it out of the workspace.`), { code: "INVALID_STORAGE", recoverable: false });
    }
  }
  return join(workspace, BINDINGS_FILE);
}

/** Read the workspace's bindings. A missing or unreadable file is an empty store; a link is refused. */
export async function readBindings(workspace) {
  const file = await checkedStore(workspace);
  try {
    return parseBindings(await readFile(file, "utf8"));
  } catch {
    return empty();
  }
}

/**
 * Write `state` back atomically -- a temporary file beside it and a rename over the real one -- so
 * a reader never sees half a file and a crash mid-write leaves the previous one.
 */
export async function writeBindings(workspace, state) {
  const file = await checkedStore(workspace);
  await mkdir(join(workspace, PERFORCE_DIR), { recursive: true });
  // Re-checked after `mkdir`: the directories may not have existed when first looked at.
  await checkedStore(workspace);
  const temporary = `${file}.${process.pid}.${Date.now().toString(36)}.tmp`;
  await writeFile(temporary, `${JSON.stringify(state, null, 2)}\n`, "utf8");
  await rename(temporary, file);
}

/** Read, change and write the store in one step. */
export async function updateBindings(workspace, change) {
  const next = change(await readBindings(workspace));
  await writeBindings(workspace, next);
  return next;
}
