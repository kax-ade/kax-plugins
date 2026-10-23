/**
 * The `p4` process boundary for this plugin.
 *
 * # Why the connection is resolved here rather than inherited
 *
 * The daemon spawns a plugin service with `env_clear()` and a short allowlist that is an OS's
 * minimum (`crates/cadred/src/asset_studio/supervisor.rs`): `PATH`, `HOME`, `LANG` and a few
 * Windows variables. **`P4PORT`, `P4USER`, `P4CLIENT` and `P4PASSWD` are not on it**, and they are
 * not meant to be — the allowlist exists so a plugin cannot read the machine's provider secrets,
 * and widening it for one tool would widen it for every plugin. So a service that ran a bare `p4`
 * would either fail outright or, worse, talk to whatever local server a user's `.p4enviro` happens
 * to name while acting as nobody.
 *
 * The connection is therefore **explicit on every call**: either from the plugin's own settings,
 * or from a `.p4config` in the workspace, which is the file Perforce itself uses to say "this
 * directory tree talks to this server as this user". `p4` reads `.p4config` from the current
 * directory upward when `P4CONFIG` names it, so the daemon spawning the child in the package
 * directory rather than the workspace is also why we set `cwd` to the workspace ourselves.
 *
 * # Why `-Mj -ztag`
 *
 * `-ztag` is Perforce's machine-readable form -- the `--porcelain` of `p4` -- and `-Mj` wraps each
 * record in a JSON object on its own line. Together they are the one combination that keeps a
 * multi-line `desc` intact: plain `-ztag` writes it as a `... desc <first line>` followed by raw
 * continuation lines with no prefix, which a line parser can only reassemble by guesswork, and
 * plain `-Mj` gives a single `{"data": "<English prose>"}` that has to be re-read as text. With
 * both, every field is a key and every record is JSON.
 *
 * # Errors are data, not exceptions
 *
 * `p4` reports a warning or an error through `-Mj` as a record carrying `severity` and `generic`,
 * **on stdout, with exit code 0 or sometimes 1**. Treating a non-zero exit as the only failure
 * would report an empty changelist for a server that answered "no such changelist", so every
 * record is classified by its shape: a record with `depotFile`, `change`, `data`-less `severity`
 * and so on is a row; a record with `severity` >= 2 is a message.
 */

import { spawn } from "node:child_process";
import { readFile } from "node:fs/promises";
import { join } from "node:path";

/** How long one `p4` runs before it is killed. A sync can be slow; a status must not be. */
export const P4_TIMEOUT_MS = 30_000;

/** What a connection attempt produced, so the panel can say *why* there is nothing to draw. */
export class P4Error extends Error {
  constructor(code, message, { recoverable = true } = {}) {
    super(message);
    this.code = code;
    this.recoverable = recoverable;
  }
}

/**
 * One `p4` invocation's outcome.
 *
 * `records` are the rows, `messages` the server's warnings and errors in order, and `text` the
 * last unparseable non-JSON line -- `-Mj` writes a JSON object per line, and anything else is the
 * server's own prose that arrived outside a record (a login prompt, a pager footer).
 */
export function classify(stdout) {
  const records = [];
  const messages = [];
  const text = [];
  for (const line of stdout.split("\n")) {
    const trimmed = line.trim();
    if (trimmed === "") continue;
    let value;
    try {
      value = JSON.parse(trimmed);
    } catch {
      // Not a JSON record: `-Mj` never writes one for prose it could not attach a field to.
      text.push(trimmed);
      continue;
    }
    if (value === null || typeof value !== "object" || Array.isArray(value)) continue;
    const severity = Number(value.severity);
    if (value.severity !== undefined && Number.isFinite(severity)) {
      messages.push({
        severity,
        // `data` is the server's sentence; `fmt0` its format string, which a client never shows.
        text: typeof value.data === "string" ? value.data.trim() : "",
        generic: typeof value.generic === "number" ? value.generic : undefined,
      });
      continue;
    }
    records.push(value);
  }
  return { records, messages, text };
}

/** The first message at error severity, or `undefined`. Warnings are not failures. */
export function errorMessage(messages) {
  const error = messages.find((message) => message.severity >= 3);
  return error === undefined ? undefined : error.text;
}

const ABSENT = /no such (changelist|file|stream|client)|up-to-date|no file\(s\) to|file\(s\) not opened/i;

/**
 * Whether the **errors** in `messages` are all "no such thing" rather than "something went wrong".
 *
 * Every error must qualify, not just one message: a reply carrying a connection or protection error
 * beside a "no file(s) to …" line is a failure, and reading it as an empty result would hand back a
 * partial answer as a complete one. No errors at all is not an absence either -- there is nothing
 * to forgive.
 */
export function isAbsent(messages) {
  const errors = messages.filter((message) => message.severity >= 3);
  return errors.length > 0 && errors.every((message) => ABSENT.test(message.text));
}

/**
 * The global flags that pin a run to this connection.
 *
 * **Flags, not only the environment,** because `p4` ranks a `P4CONFIG` file above its environment:
 * with `.p4config` naming server A and `P4PORT` naming B, `p4 set` reports A (measured on p4 2024.2).
 * A port, user or client typed into the plugin's settings must win over the file, and the command
 * line is the one place that outranks it. A value that starts with `-` would be read as a flag, so
 * it is refused rather than passed.
 */
export function connectionFlags(connection) {
  const flags = [];
  for (const [flag, value] of [["-p", connection.port], ["-u", connection.user], ["-c", connection.client]]) {
    if (value === undefined || value === "") continue;
    if (value.startsWith("-")) throw new P4Error("INVALID_SETTING", `The Perforce setting ${JSON.stringify(value)} cannot begin with \`-\`.`, { recoverable: false });
    flags.push(flag, value);
  }
  return flags;
}

/**
 * One run. Resolves with `{ records, messages, text, exitCode }` and rejects only when `p4` could
 * not be started at all or the timeout fired -- the two cases that are facts about this machine
 * rather than about the depot.
 */
export async function runP4({
  connection,
  args,
  cwd,
  input,
  timeoutMs = P4_TIMEOUT_MS,
  spawnImpl = spawn,
  // Kills `p4` when the daemon cancels the call (`serve`'s cancel frame).
  signal,
  // How long a cancelled `p4` has to exit on SIGTERM before it is sent SIGKILL.
  cancelGraceMs = 2_000,
}) {
  const env = environmentFor(connection);
  const argv = [...connectionFlags(connection), ...args];
  return await new Promise((resolve, reject) => {
    let child;
    try {
      child = spawnImpl(connection.executable, argv, {
        cwd,
        env,
        stdio: [input === undefined ? "ignore" : "pipe", "pipe", "pipe"],
        // A console window flashing for every status poll is not a thing this plugin is allowed to do.
        windowsHide: true,
      });
    } catch (error) {
      reject(new P4Error("P4_NOT_FOUND", `Perforce could not be started: ${error.message}`, { recoverable: false }));
      return;
    }
    const stdout = [];
    const stderr = [];
    let settled = false;
    let cancelled = false;
    let escalated = false;
    let killTimer;
    const finish = (fn, value) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      clearTimeout(killTimer);
      // Every command of a call shares its signal; a listener left behind would kill a finished child.
      signal?.removeEventListener("abort", cancel);
      fn(value);
    };
    const cancelledError = () => new P4Error("CANCELLED", "The call was cancelled.", { recoverable: true });
    const timer = setTimeout(() => {
      child.kill();
      finish(reject, new P4Error("P4_TIMEOUT", `Perforce did not answer within ${Math.round(timeoutMs / 1000)} seconds.`));
    }, timeoutMs);
    // Cancelled: the call answers only once `p4` has actually exited (`close` below), so the service
    // never takes the next request with this one still running. SIGKILL if SIGTERM is not enough.
    function cancel() {
      if (cancelled || settled) return;
      cancelled = true;
      clearTimeout(timer);
      // Armed before the kill: a kill that fails at once reports through `error`, below.
      killTimer = setTimeout(() => {
        escalated = true;
        child.kill("SIGKILL");
      }, cancelGraceMs);
      child.kill();
    }
    if (signal?.aborted) cancel();
    else signal?.addEventListener("abort", cancel, { once: true });
    // Without this a missing executable is an unhandled 'error' event, which takes the whole
    // service down rather than answering the one call.
    child.on("error", (error) => {
      // A cancelled `p4` that a SIGTERM failed to reach is still running: `close`, or the SIGKILL,
      // settles it. One that never started, or survived the SIGKILL too, has nothing left to wait for.
      if (cancelled && child.pid !== undefined && !escalated) return;
      finish(reject, cancelled ? cancelledError() : new P4Error("P4_NOT_FOUND", `Perforce could not be started: ${error.message}`, { recoverable: false }));
    });
    child.stdout?.on("data", (chunk) => stdout.push(chunk));
    child.stderr?.on("data", (chunk) => stderr.push(chunk));
    if (input !== undefined && child.stdin !== null && child.stdin !== undefined) {
      child.stdin.on("error", () => undefined);
      child.stdin.end(input);
    }
    child.on("close", (exitCode) => {
      if (cancelled) {
        finish(reject, cancelledError());
        return;
      }
      const out = Buffer.concat(stdout).toString("utf8");
      const err = Buffer.concat(stderr).toString("utf8").trim();
      const classified = classify(out);
      // A `p4` that failed before writing any record has only stderr to explain itself.
      if (classified.messages.length === 0 && classified.records.length === 0 && err !== "") {
        classified.messages.push({ severity: 3, text: err });
      }
      finish(resolve, { ...classified, exitCode });
    });
  });
}

/** The `p4` environment: the allowlisted OS variables, plus this connection's four `P4*` values. */
export function environmentFor(connection, source = process.env) {
  const env = {};
  for (const name of ["PATH", "HOME", "USERPROFILE", "TEMP", "TMP", "TMPDIR", "SYSTEMROOT", "WINDIR", "COMSPEC", "PATHEXT", "LANG", "LC_ALL"]) {
    const value = source[name];
    if (value !== undefined) env[name] = value;
  }
  if (connection.port !== undefined && connection.port !== "") env.P4PORT = connection.port;
  if (connection.user !== undefined && connection.user !== "") env.P4USER = connection.user;
  if (connection.client !== undefined && connection.client !== "") env.P4CLIENT = connection.client;
  if (connection.passwd !== undefined && connection.passwd !== "") env.P4PASSWD = connection.passwd;
  if (connection.charset !== undefined && connection.charset !== "") env.P4CHARSET = connection.charset;
  // `P4CONFIG` makes a bare `p4` read the named file from the cwd upward, which is how the file a
  // project already keeps is honoured without this plugin parsing it.
  env.P4CONFIG = connection.configName ?? ".p4config";
  return env;
}

/**
 * The values a bare `p4` would use, read the way `p4` reads them, without running it.
 *
 * Order: the plugin's settings, then the `.p4config` nearest the workspace root. A setting wins
 * because a person typed it for this plugin; the file is the fallback for a machine where the
 * plugin is never configured, which is the common case on a studio box.
 */
export async function resolveConnection({ settings = {}, workspace, executable = "p4", configName = ".p4config" }) {
  const fromFile = await readP4Config(workspace, configName);
  const pick = (...names) => {
    for (const name of names) {
      const value = fromFile[name];
      if (typeof value === "string" && value.trim() !== "") return value.trim();
    }
    return undefined;
  };
  const setting = (key) => (typeof settings[key] === "string" && settings[key].trim() !== "" ? settings[key].trim() : undefined);
  return {
    executable: setting("p4Path") ?? executable,
    port: setting("p4Port") ?? pick("P4PORT"),
    user: setting("p4User") ?? pick("P4USER"),
    client: setting("p4Client") ?? pick("P4CLIENT"),
    charset: setting("p4Charset") ?? pick("P4CHARSET") ?? "utf8",
    // Only the plugin's stored secret: this code never lifts a password out of `.p4config` into the
    // environment it builds. `p4` itself still honours a `P4PASSWD` it finds in that file, as it
    // would for any command the person runs there -- this is not a guard against that file.
    passwd: setting("p4Passwd"),
    configName,
    workspace,
  };
}

/** `KEY=value` lines from a `.p4config`, by key. A missing or unreadable file is no keys at all. */
export async function readP4Config(workspace, configName = ".p4config") {
  if (typeof workspace !== "string" || workspace === "") return {};
  for (const candidate of configCandidates(workspace, configName)) {
    let text;
    try {
      text = await readFile(candidate, "utf8");
    } catch {
      continue;
    }
    const values = {};
    for (const line of text.split(/\r?\n/)) {
      const trimmed = line.trim();
      // Perforce comments a config with `#`.
      if (trimmed === "" || trimmed.startsWith("#")) continue;
      const at = trimmed.indexOf("=");
      if (at <= 0) continue;
      values[trimmed.slice(0, at).trim().toUpperCase()] = trimmed.slice(at + 1).trim();
    }
    return values;
  }
  return {};
}

/**
 * Where a `.p4config` may sit, nearest first: the workspace, then each directory above it, stopping
 * short of the filesystem (or drive) root.
 *
 * **This walks above the workspace the daemon authorised, deliberately,** because `p4` does: with
 * `P4CONFIG` set, a `p4` run in the workspace searches its cwd and every parent for the file, so a
 * UE project folder inside a larger client root finds the `.p4config` at the client's top. Stopping
 * at the workspace would make this plugin disagree with the very `p4` it then runs. It reads only a
 * file of this one name, as the same user `p4` runs as -- nothing `p4` would not read itself.
 */
export function configCandidates(workspace, configName = ".p4config") {
  const parts = workspace.split(/[\\/]+/).filter(Boolean);
  const windows = /^[A-Za-z]:/.test(workspace);
  const absolute = workspace.startsWith("/") || windows;
  const candidates = [];
  // Every directory down to, but not including, the filesystem root: `/` on POSIX (never reached,
  // since `end` stops at 1 segment) and the bare drive on Windows (whose first segment is `C:`).
  for (let end = parts.length; end > (windows ? 1 : 0); end -= 1) {
    const head = parts.slice(0, end).join("/");
    const path = windows ? `${parts[0]}/${head.replace(/^[A-Za-z]:\//, "")}` : absolute ? `/${head}` : head;
    candidates.push(join(path, configName));
  }
  return candidates;
}

/** A `p4` argv with the two flags every call wants, in the order that keeps `-zj` scoped. */
export function ztagArgs(args) {
  return ["-Mj", "-ztag", ...args];
}
