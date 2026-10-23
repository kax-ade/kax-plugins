/**
 * The Perforce service: the daemon half of `cadre.perforce`.
 *
 * # What it is
 *
 * One long-lived child the daemon drives over the `cadre-plugin-ipc` frame on stdin/stdout
 * (`./cadre-ipc.mjs`, the JS half of `crates/cadre-plugin-ipc`). Every method below is also an
 * agent tool, so the same code path answers the panel and the model — there is no second
 * implementation for tools, which is how the two stay in agreement.
 *
 * # The three facts the daemon hands over, and what each may be trusted to be
 *
 * - `workspace` — the absolute directory this call may read and write, already resolved by the
 *   daemon from the session it authorised. This is the only path the service touches.
 * - `can_write` — the caller's role, reduced to a bit. A read served to an observer is the same
 *   read; a write is refused before the child is asked, and refused again here for a method the
 *   router classified as a write.
 * - `sessionId` — **who** called, at session level. It is an identifier for storage, never an
 *   authority: this service performs no authorisation of its own (see
 *   `cadre_plugin_ipc::ServiceRequest`), and every `p4` command runs against the workspace the
 *   daemon chose, not one the caller named.
 *
 * # The connection is this plugin's own business
 *
 * The child's environment is cleared by the daemon, so `P4PORT`/`P4USER`/`P4CLIENT` never arrive.
 * `./p4.mjs` resolves them from the plugin's settings and the workspace's `.p4config`; this file
 * only says which commands to run. A workspace with no Perforce configuration is a *reported*
 * state, not an exception — the panel draws what is missing and the tools say how to fix it.
 */

import { createHash } from "node:crypto";
import { realpath } from "node:fs/promises";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
import { serve } from "./cadre-ipc.mjs";
import { P4Error, errorMessage, isAbsent, resolveConnection, runP4, ztagArgs } from "./p4.mjs";
import { bindingOf, readBindings, updateBindings, withBinding, withOpened } from "./bindings.mjs";

/** How many rows a list method returns when the caller does not say. */
const DEFAULT_LIMIT = 20;
const MAX_LIMIT = 100;

/**
 * A cache of the discovered client, keyed by workspace plus the settings that decide the
 * connection. Discovery costs two `p4` runs (`info`, `client -o`), and the panel polls status;
 * a cache that lives for the life of the child would go stale the moment a person fixes their
 * `.p4config`, so it is short.
 */
const CLIENT_CACHE_MS = 15_000;
const clients = new Map();

const sha = (value) => createHash("sha256").update(value).digest("hex").slice(0, 16);

/**
 * Run one `p4` and turn the server's error records into a thrown `P4Error`.
 *
 * `absentIsEmpty` is for the commands where "no such changelist" is a legitimate answer that the
 * caller renders as an empty list rather than as a failure — `opened` in an empty changelist being
 * the one that matters, since it runs on every status poll.
 */
async function run(connection, args, { input, absentIsEmpty = false, timeoutMs, cwd } = {}) {
  const result = await runP4({
    connection,
    args: ztagArgs(args),
    cwd: cwd ?? connection.workspace,
    input,
    ...(timeoutMs === undefined ? {} : { timeoutMs }),
    // The cancel signal of the call this `p4` serves, set on the connection by the handler.
    ...(connection.signal ? { signal: connection.signal } : {}),
  });
  const problem = errorMessage(result.messages);
  if (problem !== undefined && !(absentIsEmpty && isAbsent(result.messages))) {
    throw new P4Error(codeFor(result.messages), problem);
  }
  return result;
}

/**
 * A stable code for a server refusal, so the panel can tell "you are not logged in" from "no such
 * changelist" without matching on English. The `generic` numbers are Perforce's own
 * (`generic=3` = protection/path, `generic=17` = does not exist, `generic=36` = no password).
 */
function codeFor(messages) {
  const error = messages.find((message) => message.severity >= 3) ?? messages[0];
  switch (error?.generic) {
    case 3:
      return "P4_PATH";
    case 17:
      return "P4_ABSENT";
    case 36:
      return "P4_NOT_LOGGED_IN";
    case 5:
      return "P4_PROTECTION";
    default:
      return "P4_FAILED";
  }
}

/**
 * Discover (once per 15 s) what client workspace this directory belongs to: the connection's
 * named client, its root, its stream and whether the machine is logged in.
 *
 * `p4 info` answers `clientName` as `*unknown*` when the machine has no client for this directory,
 * which is a real and common state (a fresh Mac, a CI box) and must be reported as "not configured"
 * rather than as an error.
 */
async function discover(settings, workspace, signal) {
  const connection = await resolveConnection({ settings, workspace });
  const key = sha(JSON.stringify([workspace, connection.port, connection.user, connection.client, connection.executable, connection.passwd]));
  const cached = clients.get(key);
  if (cached !== undefined && Date.now() - cached.at < CLIENT_CACHE_MS) return cached.value;

  let info;
  try {
    info = await runP4({ connection, args: ztagArgs(["info"]), cwd: workspace, signal });
  } catch (error) {
    if (signal?.aborted) throw error;
    // A `p4` that cannot start at all is a fact about the machine; say so and keep going.
    throw new P4Error("P4_NOT_FOUND", error.message, { recoverable: false });
  }
  const serverProblem = errorMessage(info.messages);
  if (serverProblem !== undefined) throw new P4Error(codeFor(info.messages), serverProblem);

  const row = info.records[0] ?? {};
  const name = typeof row.clientName === "string" ? row.clientName : "";
  const known = name !== "" && name !== "*unknown*";
  const client = { name: known ? name : undefined, root: undefined, stream: undefined, view: [] };
  if (known) {
    const spec = await runP4({ connection, args: ztagArgs(["client", "-o", name]), cwd: workspace, signal });
    // A client spec the server refused to show is a failure, not an empty spec: caching it as
    // `known` would report the workspace connected while every later call fails.
    const specProblem = errorMessage(spec.messages);
    if (specProblem !== undefined) throw new P4Error(codeFor(spec.messages), specProblem);
    const fields = spec.records[0] ?? {};
    client.root = typeof fields.Root === "string" ? fields.Root : undefined;
    client.stream = typeof fields.Stream === "string" ? fields.Stream : undefined;
    client.view = Object.entries(fields)
      .filter(([field]) => /^View\d+$/.test(field))
      .map(([, value]) => String(value));
  }

  // Logged in, asked as its own question: `login -s` answers with a record when a ticket is valid
  // and with an error message when one is not. A `p4` that could not run at all is not logged in.
  const loggedIn = await runP4({ connection, args: ztagArgs(["login", "-s"]), cwd: workspace, signal })
    .then((login) => errorMessage(login.messages) === undefined && login.records.length > 0)
    .catch(() => false);
  // A cancelled `login -s` reads as "not logged in"; that must not be cached for 15 s.
  signal?.throwIfAborted();

  const value = {
    connection,
    server: typeof row.serverAddress === "string" ? row.serverAddress : undefined,
    user: typeof row.userName === "string" ? row.userName : undefined,
    host: typeof row.clientHost === "string" ? row.clientHost : undefined,
    serverVersion: typeof row.serverVersion === "string" ? row.serverVersion : undefined,
    unicode: row.unicode === "enabled",
    client,
    known,
    loggedIn,
    workspace,
  };
  clients.set(key, { at: Date.now(), value });
  return value;
}

/** The connection and client, or a `P4Error` saying what a person has to set. */
async function connected(body, signal) {
  const workspace = body?.workspace;
  if (typeof workspace !== "string" || workspace === "") {
    throw new P4Error("NO_WORKSPACE", "This chat has no workspace directory.", { recoverable: false });
  }
  const settings = body?.config ?? {};
  const state = await discover(settings, workspace, signal);
  if (!state.known) {
    throw new P4Error(
      "P4_NO_CLIENT",
      "This directory is not a Perforce client workspace on this machine. Create one (`p4 client`), or set the Perforce server and client in the plugin's settings.",
    );
  }
  return state;
}

/**
 * A changelist argument: a number, or `default`. Anything else is refused before it reaches `p4`,
 * because every value here becomes an argv element and `p4` reads one that starts with `-` as a
 * flag -- `change: "-m1"` would otherwise be an option to `describe`, not a changelist.
 */
export function changeArg(value) {
  if (typeof value !== "string" || !/^(?:[1-9]\d{0,9}|default)$/.test(value)) {
    throw new P4Error("INVALID_CHANGE", "A changelist is a number, or `default`.");
  }
  return value;
}

/**
 * A path that names **one file**, for the two methods that change a file's state.
 *
 * `p4 where` maps a wildcard as readily as a file -- `//depot/Tools/...` comes back as a
 * `depotFile` of `//depot/Tools/...` (measured against p4d 2024.2) -- so without this a `p4_open`
 * of `...` would be `p4 edit` of the whole tree. A revision (`#`, `@`) would retarget the command
 * the same way, and a leading `-` would be a flag. All are refused; a file whose real name holds
 * `@`, `#`, `*` or `%` must be named in Perforce's escaped form, which this does not attempt.
 */
export function fileArg(value) {
  if (typeof value !== "string" || value === "" || /[\0\r\n]/.test(value)) {
    throw new P4Error("INVALID_PATH", "A path inside the workspace is required.");
  }
  if (value.startsWith("-")) throw new P4Error("INVALID_PATH", "A path cannot begin with `-`.");
  if (/\.\.\.|[*@#]|%%\d/.test(value)) {
    throw new P4Error("INVALID_PATH", "Name one file: wildcards (`...`, `*`) and revisions (`#`, `@`) are not accepted here.");
  }
  return value;
}

/** A path or pattern for a read-only query (`locks`): wildcards allowed, a flag is not. */
export function queryArg(value) {
  if (typeof value !== "string" || value === "" || /[\0\r\n]/.test(value)) {
    throw new P4Error("INVALID_PATH", "A path inside the workspace is required.");
  }
  if (value.startsWith("-")) throw new P4Error("INVALID_PATH", "A path cannot begin with `-`.");
  return value;
}

/**
 * This chat's binding **on this connection**: stored, unexpired, and made against this client on this
 * server. A binding from before a `.p4config` was repointed names a changelist number that means
 * something else -- or nothing -- here, so it is treated as no binding at all.
 */
async function myBinding(state, sessionId) {
  return bindingOf(await readBindings(state.workspace), sessionId, { client: state.client.name, server: state.server });
}

/** The changelist this call should use: the caller's, then this chat's binding, then `default`. */
async function chosenChange(state, body, params) {
  if (params?.change !== undefined && params.change !== "") return changeArg(params.change);
  const binding = await myBinding(state, body?.sessionId);
  return binding === undefined ? "default" : changeArg(binding.change);
}

/** `p4 opened` rows as the shape this plugin's callers read. */
export function openedRows(records) {
  return records
    .filter((record) => typeof record.depotFile === "string")
    .map((record) => ({
      depotFile: record.depotFile,
      clientFile: typeof record.clientFile === "string" ? record.clientFile : undefined,
      // The file's path inside the workspace, which is what a row shows and an action takes.
      path: workspacePathOf(record.depotFile, record.clientFile),
      action: typeof record.action === "string" ? record.action : "edit",
      change: typeof record.change === "string" ? record.change : "default",
      rev: typeof record.rev === "string" ? record.rev : undefined,
      haveRev: typeof record.haveRev === "string" ? record.haveRev : undefined,
      type: typeof record.type === "string" ? record.type : undefined,
      user: typeof record.user === "string" ? record.user : undefined,
      // Perforce marks an exclusive open (a binary asset held by one client) with this suffix in
      // `p4 opened`'s prose and as a separate `type` modifier. `type` carrying `+l` is the mark
      // that survives `-Mj`, and it is what makes a lock visible without a second command.
      exclusive: isExclusive(record.type),
    }));
}

/**
 * Whether a Perforce file type opens exclusively: the `l` modifier, anywhere among the modifiers
 * after `+` (`binary+l`, `binary+Fl`, `text+lx`). A `+S<n>` revision-count modifier is skipped so its
 * digits cannot be misread. Matching only a trailing `+l` missed every combined type.
 */
export function isExclusive(type) {
  if (typeof type !== "string") return false;
  const at = type.indexOf("+");
  return at !== -1 && type.slice(at + 1).replace(/S\d*/g, "").includes("l");
}

/**
 * The depot path's place inside the client, as a path relative to the client root's last segment.
 *
 * A `clientFile` is `//<client>/<path under the root>`, and the part after the client name is the
 * only portion that means anything to a reader: the root itself is a machine-local absolute path
 * that must not be shown to anyone but the machine's owner. `undefined` when the server did not
 * say, which a row draws as the depot path instead.
 */
export function workspacePathOf(depotFile, clientFile) {
  if (typeof clientFile !== "string") return undefined;
  const at = clientFile.indexOf("/", 2);
  return at === -1 ? undefined : clientFile.slice(at + 1);
}

/**
 * A `p4 opened` action as a `FileEntryStatus` (owner, 2026-10-21: file status is the VCS plugin's).
 * `move/add` is where a renamed file now is, `move/delete` where it was; `branch` and `import` bring a
 * file into the client the way `add` does.
 */
export function openedStatus(action) {
  switch (action) {
    case "add":
    case "branch":
    case "import":
      return "added";
    case "move/add":
      return "renamed";
    case "delete":
    case "move/delete":
    case "purge":
    case "archive":
      return "deleted";
    default:
      return "modified";
  }
}

/**
 * A `p4 status` (reconcile preview) row: a file changed on disk that is **not** opened. An unopened
 * new file is `untracked` -- the same word git uses for the same thing -- and the rest keep their
 * meaning.
 */
export function reconcileStatus(action) {
  if (action === "add") return "untracked";
  if (action === "delete") return "deleted";
  return "modified";
}

/**
 * `path` (relative to the client root, `/`-separated) as relative to `under` (also relative to the
 * root), or `undefined` when it lies outside it. `under` empty means the client root itself.
 */
export function underFolder(path, under) {
  if (under === "") return path;
  const prefix = under.endsWith("/") ? under : `${under}/`;
  return path.startsWith(prefix) ? path.slice(prefix.length) : undefined;
}

/**
 * A record's file as a path relative to the client root, `/`-separated: `clientFile` in client
 * syntax (`//client/dir/a.txt`, what `p4 opened` prints) or as a local path (what `p4 status` and
 * `p4 resolve -n` print), or `undefined` when it is neither or lies outside the root.
 *
 * `roots` is every spelling of the client root: a local path may come back through a symlinked
 * prefix (`/var/folders` on macOS is `/private/var/folders`), so the root as configured and as
 * resolved are both tried.
 */
export function clientPathOf(record, roots) {
  const clientFile = record?.clientFile;
  if (typeof clientFile !== "string" || clientFile === "") return undefined;
  if (clientFile.startsWith("//")) return workspacePathOf(record.depotFile, clientFile);
  const norm = (value) => value.replace(/\\/g, "/").replace(/\/+$/, "");
  const file = norm(clientFile);
  for (const root of [roots].flat()) {
    if (typeof root !== "string" || root === "") continue;
    const base = norm(root);
    const fold = /^[a-z]:\//i.test(base);
    const [a, b] = fold ? [file.toLowerCase(), base.toLowerCase()] : [file, base];
    if (a.startsWith(`${b}/`)) return file.slice(base.length + 1);
  }
  return undefined;
}

/** A changelist row from `p4 changes`. */
export function changeRow(record) {
  return {
    change: String(record.change ?? ""),
    // `shelved` is present (and empty) exactly when a shelf exists for this changelist.
    shelved: record.shelved !== undefined,
    user: typeof record.user === "string" ? record.user : undefined,
    client: typeof record.client === "string" ? record.client : undefined,
    status: typeof record.status === "string" ? record.status : "pending",
    // The first line of the description. `p4 changes` already truncates to it.
    description: typeof record.desc === "string" ? record.desc.trim() : "",
    time: typeof record.time === "string" ? Number(record.time) : undefined,
  };
}

/**
 * The files of a changelist from `p4 describe -s`, whose record keeps them in numbered fields
 * (`depotFile0`, `action0`, `depotFile1`, …) rather than one record per file.
 */
export function describeFiles(record) {
  const files = [];
  for (let index = 0; record[`depotFile${index}`] !== undefined; index += 1) {
    const depotFile = String(record[`depotFile${index}`]);
    const type = record[`type${index}`] === undefined ? undefined : String(record[`type${index}`]);
    files.push({
      depotFile,
      path: workspacePathOf(depotFile, undefined),
      action: String(record[`action${index}`] ?? "edit"),
      rev: record[`rev${index}`] === undefined ? undefined : String(record[`rev${index}`]),
      type,
      // The same mark `openedRows` derives: without it a bound changelist read through `describe`
      // drew its locked binaries as ordinary edits.
      exclusive: isExclusive(type),
    });
  }
  return files;
}

/** `p4 describe -s <change>` as the shape callers read, for both pending changes and shelves. */
export function describeRow(record) {
  return {
    change: String(record.change ?? ""),
    user: typeof record.user === "string" ? record.user : undefined,
    client: typeof record.client === "string" ? record.client : undefined,
    status: typeof record.status === "string" ? record.status : "pending",
    description: typeof record.desc === "string" ? record.desc.trim() : "",
    time: typeof record.time === "string" ? Number(record.time) : undefined,
    shelved: record.shelved !== undefined,
    files: describeFiles(record),
  };
}

const limitOf = (value) => {
  const number = Number(value);
  if (!Number.isFinite(number)) return DEFAULT_LIMIT;
  return Math.min(MAX_LIMIT, Math.max(1, Math.trunc(number)));
};

/**
 * The handlers. Each takes the request the daemon framed: `{ workspace, can_write, body, secret }`,
 * with `body` holding `{ config, params, canCapture, sessionId? }`.
 */
export function handlers() {
  /**
   * The facts the daemon framed, gathered in one place.
   *
   * `workspace` and `can_write` sit on the **request**, beside `body`, not inside it -- they are
   * `cadre_plugin_ipc::ServiceRequest`'s own fields. Reading `can_write` off the body would find
   * nothing there, and a write guard keyed on that `undefined` would wave a read-only caller
   * through. So both are lifted here and every handler reads them from `body` uniformly.
   *
   * The password arrives the same way: as the request's `secret`, a JSON map of the plugin's secret
   * settings, which the daemon attaches only to a method declaring `secrets: true` (all of these
   * do, since every one may need to log in). It is folded into `config` here, so the connection
   * resolver sees one settings object.
   */
  const context = (request) => {
    let secrets = {};
    try {
      const parsed = typeof request.secret === "string" ? JSON.parse(request.secret) : undefined;
      if (parsed !== null && typeof parsed === "object") secrets = parsed;
    } catch {
      // A secret that does not parse is no secret; the connection then runs on the ticket store.
    }
    const config = { ...request.body?.config, ...(typeof secrets.p4Passwd === "string" ? { p4Passwd: secrets.p4Passwd } : {}) };
    return {
      workspace: request.workspace,
      sessionId: request.body?.sessionId,
      body: { ...request.body, config, workspace: request.workspace, can_write: request.can_write === true },
    };
  };
  const writable = (body) => {
    if (body.can_write !== true) throw new P4Error("READ_ONLY", "This view is read-only.", { recoverable: false });
  };
  const chat = (body) => {
    // Every contribution here is session-scoped, so a CADRE that passes the session always sends
    // one; arriving without it means the daemon predates `body.sessionId`. Said that way, because
    // "this call is not for a chat" would send a person looking for the wrong thing.
    if (typeof body.sessionId !== "string" || body.sessionId === "") {
      throw new P4Error("NO_SESSION", "This CADRE does not tell plugins which chat called, so a changelist cannot be bound to the chat. Update CADRE to use binding, open and revert; the read-only tools still work.", { recoverable: false });
    }
    return body.sessionId;
  };
  /** Whether a changelist is pending in *this* client: the only kind a chat can open files into. */
  const pendingHere = async (state, change) => {
    if (change === "default") return true;
    const described = await run(state.connection, ["describe", "-s", change], { absentIsEmpty: true });
    const record = described.records[0];
    return record !== undefined && record.status === "pending" && record.client === state.client.name;
  };

  return {
    /**
     * `cadre.vcsStatusProvider@1`: every changed file under the workspace. Opened files (every
     * changelist in this client), files changed on disk without being opened (`p4 status`), and
     * files waiting on a resolve, which win over both. `applies: false` when the folder is not a
     * Perforce client, so the daemon can ask another provider.
     */
    async fileStatus(request, _blob, { signal } = {}) {
      const { body } = context(request);
      let state;
      try {
        state = await connected(body, signal);
      } catch (error) {
        // Cancelled: thrown, so `serve` answers CANCELLED rather than "not mine".
        if (signal?.aborted) throw error;
        return { applies: false };
      }
      // Every `p4` below runs on this connection, so cancelling the call kills whichever is running.
      // A copy: `state` is the discovery cache's own object, and a signal written into it would
      // cancel every later call that reads the cache.
      state = { ...state, connection: { ...state.connection, signal } };
      try {
        const root = state.client.root;
        if (typeof root !== "string" || root === "") return { applies: false };
        const rel = relative(await canonical(root), await canonical(body.workspace)).split(sep).join("/");
        if (rel === ".." || rel.startsWith("../") || isAbsolute(rel)) return { applies: false };
        const under = rel === "." ? "" : rel;
        // Every spelling of the client root, plus the workspace's own with its place under the root:
        // a local path may come back through either side of a symlinked prefix.
        const workspaceRoots = [...new Set([body.workspace, await canonical(body.workspace)])];
        const roots = [...new Set([root, await canonical(root)])];
        const localPath = (record) => {
          const fromRoot = clientPathOf(record, roots);
          if (fromRoot !== undefined) return fromRoot;
          const fromWorkspace = clientPathOf(record, workspaceRoots);
          return fromWorkspace === undefined ? undefined : under === "" ? fromWorkspace : `${under}/${fromWorkspace}`;
        };
        const files = new Map();
        const add = (clientPath, status) => {
          const path = clientPath === undefined ? undefined : underFolder(clientPath, under);
          if (path !== undefined && path !== "") files.set(path, status);
        };
        const opened = await run(state.connection, ["opened"], { absentIsEmpty: true });
        for (const row of openedRows(opened.records)) add(row.path, openedStatus(row.action));
        // A reconcile preview: what changed on disk without `p4 edit`. Opened files are not listed.
        const scope = `${body.workspace.replace(/[\\/]+$/, "")}/...`;
        const changed = await run(state.connection, ["status", scope], { absentIsEmpty: true });
        for (const record of changed.records) {
          const clientPath = localPath(record);
          if (clientPath !== undefined && !files.has(underFolder(clientPath, under) ?? "")) {
            add(clientPath, reconcileStatus(typeof record.action === "string" ? record.action : "edit"));
          }
        }
        const conflicts = await run(state.connection, ["resolve", "-n"], { absentIsEmpty: true });
        for (const record of conflicts.records) add(localPath(record), "conflicted");
        // Ignored files, when asked: what a reconcile would add **without** the P4IGNORE rules
        // (`-I`) but does not add with them. Only new files can be ignored, so only `add` rows count.
        if (body.params?.ignored === true) {
          const all = await run(state.connection, ["status", "-I", scope], { absentIsEmpty: true });
          for (const record of all.records) {
            if (record.action !== "add") continue;
            const clientPath = localPath(record);
            const path = clientPath === undefined ? undefined : underFolder(clientPath, under);
            if (path !== undefined && path !== "" && !files.has(path)) files.set(path, "ignored");
          }
        }
        return { applies: true, files: [...files].map(([path, status]) => ({ path, status })) };
      } catch (error) {
        if (signal?.aborted) throw error;
        return { applies: true, error: error instanceof Error ? error.message : String(error) };
      }
    },

    async status(request) {
      const { sessionId, body } = context(request);
      try {
        const state = await connected(body);
        const bound = await myBinding(state, sessionId);
        // The bound changelist's own file count, so the panel's one line carries it. A binding whose
        // changelist has since been submitted or deleted is **reported as stale** rather than failing
        // the whole section: it is a fact about the chat the person should see and fix by rebinding.
        let boundChange;
        if (bound !== undefined) {
          let files = 0;
          let stale = false;
          try {
            const result = await run(state.connection, ["opened", "-c", bound.change], { absentIsEmpty: true });
            files = openedRows(result.records).length;
            // An empty changelist is either merely empty or no longer pending; only the second is stale.
            if (files === 0) stale = !(await pendingHere(state, bound.change));
          } catch {
            stale = true;
          }
          boundChange = { change: bound.change, files, boundAt: bound.boundAt, ...(stale ? { stale: true } : {}) };
        }
        // No absolute paths: neither the client root nor the daemon's workspace directory. A service
        // reply reaches every reader the machine is shared with, and unlike `plugin.data.*` nothing
        // on the way redacts it -- so what is not drawn is not sent.
        return {
          connected: true,
          server: state.server,
          user: state.user,
          client: state.client.name,
          stream: state.client.stream,
          host: state.host,
          serverVersion: state.serverVersion,
          loggedIn: state.loggedIn,
          boundChange,
        };
      } catch (error) {
        // A workspace that is simply not Perforce is an answer, not a failure: the panel needs to
        // know which of the two it is to draw anything but "could not read".
        return {
          connected: false,
          code: error?.code ?? "P4_FAILED",
          error: error instanceof Error ? error.message : String(error),
        };
      }
    },

    async changelists(request) {
      const { body } = context(request);
      const state = await connected(body);
      const limit = limitOf(request.body?.params?.limit);
      // Every pending changelist **in this client**, whoever created it -- not `-u <me>` as well. A
      // client's changelists are the ones its files can be opened into, and on a shared or handed-
      // over client they belong to another user; filtering them out left the panel with nothing to
      // bind to against a real depot whose client held a hundred open files.
      const result = await run(state.connection, ["changes", "-c", state.client.name, "-s", "pending", "-m", String(limit)], { absentIsEmpty: true });
      const bound = await myBinding(state, body.sessionId);
      return {
        changelists: result.records.map((record) => ({ ...changeRow(record), bound: bound?.change === String(record.change) })),
      };
    },

    async changelist(request) {
      const { body } = context(request);
      const state = await connected(body);
      const change = await chosenChange(state, body, request.body?.params);
      if (change === "default") {
        const opened = await run(state.connection, ["opened", "-c", "default"], { absentIsEmpty: true });
        return { change: "default", description: "", status: "pending", files: openedRows(opened.records) };
      }
      const described = await run(state.connection, ["describe", "-s", change], { absentIsEmpty: true });
      const record = described.records[0];
      if (record === undefined) throw new P4Error("P4_ABSENT", `Changelist ${change} does not exist.`);
      return describeRow(record);
    },

    async shelves(request) {
      const { body } = context(request);
      const state = await connected(body);
      const limit = limitOf(request.body?.params?.limit);
      const result = await run(state.connection, ["changes", "-s", "shelved", "-c", state.client.name, "-m", String(limit)], { absentIsEmpty: true });
      // The list answers with changelist ids; the files inside each need a `describe`, fetched only
      // for the ones returned. `-S` is what makes it describe the *shelved* files: plain `-s` lists
      // what is open now, which drifts from the shelf the moment a shelved file is reverted.
      const shelves = [];
      for (const record of result.records) {
        const change = changeArg(String(record.change ?? ""));
        const described = await run(state.connection, ["describe", "-s", "-S", change], { absentIsEmpty: true });
        const one = described.records[0];
        shelves.push({ ...changeRow(record), files: one === undefined ? [] : describeFiles(one) });
      }
      return { shelves };
    },

    async locks(request) {
      const { body } = context(request);
      const state = await connected(body);
      const input = queryArg(request.body?.params?.path);
      const depot = await toDepotPath(state, input);
      const result = await run(state.connection, ["opened", "-a", depot], { absentIsEmpty: true });
      const holders = openedRows(result.records).map((row) => ({
        user: row.user,
        client: typeof row.clientFile === "string" ? row.clientFile.slice(2, row.clientFile.indexOf("/", 2)) : undefined,
        action: row.action,
        change: row.change,
        type: row.type,
        exclusive: row.exclusive,
      }));
      // "Mine" is this user **in this client**: the same user in another workspace holds the file
      // against this one just as surely as a colleague does.
      const mine = (holder) => holder.user === state.user && holder.client === state.client.name;
      return {
        depotFile: depot,
        path: input,
        holders,
        heldByOthers: holders.filter((holder) => !mine(holder)),
        mine: holders.some(mine),
      };
    },

    async bind(request) {
      const { body } = context(request);
      writable(body);
      const sessionId = chat(body);
      const state = await connected(body);
      const change = changeArg(request.body?.params?.change);
      // Refused rather than stored when it is not a pending changelist of this client: a submitted
      // or foreign changelist is one no file can be opened into, and the panel would draw a binding
      // every later call fails against.
      if (!(await pendingHere(state, change))) {
        throw new P4Error("P4_NOT_PENDING", `Changelist ${change} is not a pending changelist of client ${state.client.name}.`);
      }
      await updateBindings(state.workspace, (store) => withBinding(store, sessionId, change, { client: state.client.name, server: state.server }));
      return { change, sessionId };
    },

    async unbind(request) {
      const { body } = context(request);
      writable(body);
      const sessionId = chat(body);
      const state = await connected(body);
      const before = await myBinding(state, sessionId);
      await updateBindings(state.workspace, (store) => withBinding(store, sessionId, undefined));
      return { unbound: before?.change ?? null };
    },

    async create(request) {
      const { body } = context(request);
      writable(body);
      const state = await connected(body);
      const description = request.body?.params?.description;
      if (typeof description !== "string" || description.trim() === "") {
        throw new P4Error("INVALID_DESCRIPTION", "A changelist needs a description a reviewer can read.");
      }
      const prefix = typeof body.config?.changelistPrefix === "string" ? body.config.changelistPrefix.trim() : "";
      // Every line of the description is tab-indented in the spec, so none can start a new field.
      // A lone `\r` is a line break to the spec parser too, so all three spellings are normalised
      // before the split -- otherwise `"x\rFiles:\t//depot/..."` would add a field of its own.
      const text = `${prefix === "" ? "" : `${prefix} `}${description.trim()}`.replace(/\r\n?/g, "\n");
      const spec = ["Change:\tnew", "", `Client:\t${state.client.name}`, "", `User:\t${state.user ?? ""}`, "", "Status:\tnew", "", "Description:", ...text.split("\n").map((line) => `\t${line}`), ""].join("\n");
      const created = await run(state.connection, ["change", "-i"], { input: spec });
      // `change -i` answers in prose, "Change 4800 created." -- as a `data` record under `-Mj`, or
      // as a tagged `change` field on servers that tag it. Both are read; neither is assumed.
      const record = created.records[0] ?? {};
      const said = [record.data, ...created.text].find((line) => typeof line === "string" && /Change \d+ created/.test(line));
      const change = typeof record.change === "string" ? record.change : said === undefined ? "" : /Change (\d+) created/.exec(said)[1];
      if (!/^\d+$/.test(change)) throw new P4Error("P4_FAILED", "Perforce did not say which changelist it created. Check p4 changes before trying again.");
      // Binding by default is the whole point: a changelist nobody is bound to is one an agent
      // will not open files into, and the default changelist cannot be described or shelved.
      const shouldBind = request.body?.params?.bind !== false && typeof body.sessionId === "string" && body.sessionId !== "";
      if (shouldBind) {
        await updateBindings(state.workspace, (store) => withBinding(store, body.sessionId, change, { client: state.client.name, server: state.server }));
      }
      return { change, description: text, bound: shouldBind };
    },

    async open(request) {
      const { body } = context(request);
      writable(body);
      const sessionId = chat(body);
      const state = await connected(body);
      const input = fileArg(request.body?.params?.path);
      const depot = await toDepotPath(state, input, { fenced: true });
      const change = await chosenChange(state, body, request.body?.params);
      // **Already open in this client is not ours to claim.** `p4 edit` of a file this workspace has
      // open answers "currently opened" and leaves it open, so the post-check below would find it and
      // record it as this chat's -- after which `revert` would let this chat discard another chat's
      // edits. Asked first: open in this client and not on this chat's list is refused, and open and
      // on the list is the earlier open, answered as it stands.
      const already = openedRows((await run(state.connection, ["opened", depot], { absentIsEmpty: true })).records).find((candidate) => candidate.depotFile === depot);
      if (already !== undefined) {
        const mine = ((await myBinding(state, sessionId))?.opened ?? []).includes(depot);
        if (!mine) {
          throw new P4Error("OPENED_ELSEWHERE", `${input} is already open in changelist ${already.change} in this workspace, and this chat did not open it. Ask the person before changing it.`);
        }
        return { change: already.change, depotFile: depot, path: input, action: already.action, type: already.type, exclusive: already.exclusive, alreadyOpen: true };
      }
      const edited = await run(state.connection, ["edit", "-c", change, depot], { absentIsEmpty: false }).catch((error) => {
        // The refusals that matter are the lock ones: "... locked by <user>" or "exclusive file
        // already opened". They are named so a model reports them rather than retrying.
        const holder = /locked by ([^\s.]+)/i.exec(error.message)?.[1];
        throw new P4Error(holder !== undefined || /exclusive/i.test(error.message) ? "P4_LOCKED" : "P4_OPEN_FAILED", error.message);
      });
      // **Checked, not inferred.** A refusal can arrive as a warning or as bare prose with no record,
      // and either would otherwise be returned as a successful open. The file must now be open in
      // the changelist asked for.
      const now = await run(state.connection, ["opened", "-c", change, depot], { absentIsEmpty: true });
      const row = openedRows(now.records).find((candidate) => candidate.depotFile === depot);
      if (row === undefined) {
        const said = [...edited.messages.map((message) => message.text), ...edited.text].filter(Boolean).join(" ");
        throw new P4Error("P4_OPEN_FAILED", said === "" ? `${input} was not opened in changelist ${change}.` : said);
      }
      await updateBindings(state.workspace, (store) => withOpened(ensureBound(store, sessionId, change, state), sessionId, depot, true));
      return { change, depotFile: depot, path: input, action: row.action, type: row.type, exclusive: row.exclusive };
    },

    async revert(request) {
      const { body } = context(request);
      writable(body);
      const sessionId = chat(body);
      const state = await connected(body);
      const input = fileArg(request.body?.params?.path);
      const depot = await toDepotPath(state, input, { fenced: true });
      const change = await chosenChange(state, body, request.body?.params);
      // **Only a file this chat opened.** A changelist can be shared -- two chats may bind the same
      // one, and every unbound chat shares `default` -- so "open in my changelist" is not "mine". The
      // chat's own record of what it opened is the test, and it is checked before anything runs.
      // Read through the same check every other method uses -- unexpired, this client, this server --
      // never the raw entry: a list recorded on another connection is no licence here.
      const opened = (await myBinding(state, sessionId))?.opened ?? [];
      if (!opened.includes(depot)) {
        throw new P4Error("NOT_OPENED_HERE", `This chat did not open ${input}, so it will not revert it.`);
      }
      // `-c` confines the revert to that changelist, so a file moved to another changelist since the
      // check above is left alone rather than discarded.
      const reverted = await run(state.connection, ["revert", "-c", change, depot], { absentIsEmpty: true });
      const done = reverted.records.some((record) => record.depotFile === depot);
      if (!done) throw new P4Error("NOT_OPENED_HERE", `${input} is not open in changelist ${change}; nothing was reverted.`);
      await updateBindings(state.workspace, (next) => withOpened(next, sessionId, depot, false));
      return { change, depotFile: depot, path: input, reverted: true };
    },
  };
}

/**
 * The store with `sessionId` bound to `change` if it is not bound at all yet -- so that opening a
 * file into `default` still gives the chat an entry to record the file under. An existing binding
 * is left as it is: an explicit `change` argument does not rebind the chat.
 */
function ensureBound(store, sessionId, change, state) {
  const identity = { client: state.client.name, server: state.server };
  // "Bound" means a binding `bindingOf` would honour. An expired entry, or one from another
  // connection, is replaced -- keeping it would record the file under a binding nothing reads.
  return bindingOf(store, sessionId, identity) === undefined ? withBinding(store, sessionId, change, identity) : store;
}

/**
 * A workspace path or a depot path, as the depot path. `p4 where` is the server's own mapping, so
 * a client view with several roots, an exclusion, or a Windows drive is handled by the same code
 * that `p4 sync` would use.
 */
export async function toDepotPath(state, input, { fenced = false } = {}) {
  const result = await runP4({ connection: state.connection, args: ztagArgs(["where", input]), cwd: state.workspace });
  const problem = errorMessage(result.messages);
  if (problem !== undefined) throw new P4Error(codeFor(result.messages), problem);
  // `where` answers one record per view line that touches the path, and an excluded mapping comes
  // back with its depot path prefixed `-`. Only the mapped ones count.
  const mapped = result.records.filter((record) => typeof record.depotFile === "string" && record.depotFile !== "" && !record.depotFile.startsWith("-"));
  const depot = mapped[0]?.depotFile;
  if (typeof depot !== "string") {
    throw new P4Error("P4_NOT_MAPPED", `${input} is not mapped by client ${state.client.name}.`);
  }
  if (fenced) {
    // **The chat's folder, not the client's root.** A UE project is often one folder of a larger
    // client, and the daemon authorised this call for that folder only; a change to a file the
    // client maps elsewhere is outside what the chat was given, whatever `p4` would allow.
    const local = mapped[0].path;
    if (mapped.length !== 1 || typeof local !== "string" || !(await insideWorkspace(state.workspace, local))) {
      throw new P4Error("OUTSIDE_WORKSPACE", `${input} is not a file inside this chat's folder.`);
    }
  }
  return depot;
}

/**
 * A path with its symlinks resolved, as far as it exists: the nearest existing ancestor is resolved
 * and the missing tail (a file about to be added) appended. Compared lexically, `/var/x` and
 * `/private/var/x` -- one directory on macOS -- would otherwise be two.
 */
async function canonical(path) {
  const absolute = resolve(path.replace(/\\/g, "/"));
  const tail = [];
  let current = absolute;
  for (;;) {
    try {
      return join(await realpath(current), ...tail.reverse());
    } catch (error) {
      if (error?.code !== "ENOENT" && error?.code !== "ENOTDIR") throw error;
      const parent = dirname(current);
      if (parent === current) return absolute;
      tail.push(basename(current));
      current = parent;
    }
  }
}

/** Whether `path` (as `p4 where` spells it on this machine) lies strictly beneath the workspace. */
export async function insideWorkspace(workspace, path) {
  // Compared exactly, after `realpath`: on a volume that folds case, `realpath` already returns the
  // on-disk spelling (measured on macOS: `/APPLICATIONS` -> `/Applications`), and on one that does not,
  // `Project` and `project` really are two folders -- folding by platform would merge them.
  const rel = relative(await canonical(workspace), await canonical(path));
  return rel !== "" && rel !== ".." && !rel.startsWith(`..${sep}`) && !isAbsolute(rel);
}

/** The request router `serve` drives: one method name per handler, and the workspace already framed. */
export function router({ shutdown } = {}) {
  // Handlers throw, and `serve` turns a throw into an `err` frame carrying the `P4Error`'s `code`,
  // which the daemon replies as `{ ok: false, error }` -- the shape the frame's `call` rejects on and
  // the shape `agent_tools` marks `isError`. Catching here and *returning* `{ ok: false }` instead
  // would arrive as `{ ok: true, value: { ok: false } }`: a refused `p4 edit` reported to the model
  // as a successful tool call.
  return serve(handlers(), shutdown === undefined ? {} : { exit: shutdown });
}

/*
 * `node service/service.mjs` starts the loop; the tests import `handlers` without it. Compared as
 * URLs, because `file://${argv[1]}` is `file://C:/...` on Windows while `import.meta.url` is
 * `file:///C:/...`, and the service would never have started there.
 */
if (process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href) {
  router();
}

