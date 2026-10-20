/**
 * Unreal crash reports, read: `Saved/Crashes/<crash>/` as the engine's crash handler writes it --
 * `CrashContext.runtime-xml`, `UEMinidump.dmp` and the log of the run that crashed.
 *
 * # What is read, and what is never returned
 *
 * The context is XML with a fixed vocabulary; the fields read are named below and nothing else is.
 * In particular `MachineId`, `LoginId` and `EpicAccountId` -- identifiers of the person and machine
 * -- are never read into a result, so a crash shown to a collaborator does not carry them.
 *
 * # Frames
 *
 * `PCallStack` is one frame per line, `Module 0x<base> + <offset>` on Windows; Linux and macOS write
 * `0x<addr> Module!Function() [file:line]` instead, already symbolized. Both are read. Each frame is
 * classified by where its module lives: `project` (under the workspace), `engine` (under the engine
 * root), or `system`.
 */
import { createHash } from "node:crypto";
import { lstat, open, opendir, realpath, stat } from "node:fs/promises";
import { join, posix, win32 } from "node:path";
import { inside, readText } from "../unreal-shared/workspace.mjs";

/** .NET ticks (100 ns since 0001-01-01) at the Unix epoch. */
const TICKS_AT_EPOCH = 621355968000000000n;

const FIELDS = ["CrashGUID", "CrashType", "ErrorMessage", "ExecutableName", "EngineVersion", "BuildConfiguration", "PlatformName", "SecondsSinceStart", "IsEnsure", "IsAssert", "IsStall", "GameName", "PCallStackHash", "TimeOfCrash", "PCallStack", "CrashReporterMessage"];

const unescape = (text) => text.replace(/&lt;/g, "<").replace(/&gt;/g, ">").replace(/&quot;/g, "\"").replace(/&apos;/g, "'").replace(/&amp;/g, "&");

/** The named fields of a crash context; the first occurrence of each, which is the crashed thread's. */
export function parseCrashContext(xml) {
  const out = {};
  for (const field of FIELDS) {
    const m = new RegExp(`<${field.replace(".", "\\.")}>([\\s\\S]*?)</${field.replace(".", "\\.")}>`).exec(xml);
    if (m) out[field] = unescape(m[1]).trim();
  }
  return out;
}

const WINDOWS_FRAME = /^(?<module>[^\s]+)\s+0x(?<base>[0-9a-fA-F]+)\s+\+\s+(?<offset>[0-9a-fA-F]+)\s*$/;
const SYMBOLIZED_FRAME = /^(?:0x(?<address>[0-9a-fA-F]+)\s+)?(?<module>[^\s!]+)!(?<function>.+?)(?:\s+\[(?<file>.+?)(?::(?<line>\d+))?\])?\s*$/;

/** The frames of a `PCallStack`, top first. */
export function parseCallStack(text) {
  const frames = [];
  for (const raw of (text ?? "").split(/\r?\n/)) {
    const line = raw.trim();
    if (!line) continue;
    let m;
    if ((m = WINDOWS_FRAME.exec(line))) frames.push({ module: m.groups.module, base: `0x${m.groups.base}`, offset: `0x${m.groups.offset}` });
    else if ((m = SYMBOLIZED_FRAME.exec(line))) {
      frames.push({ module: m.groups.module.replace(/\.(dll|so|dylib)$/i, ""), function: m.groups.function.trim(),
        ...(m.groups.file ? { file: m.groups.file } : {}), ...(m.groups.line ? { line: Number(m.groups.line) } : {}), symbolized: true });
    } else frames.push({ raw: line });
  }
  return frames;
}

/** A crash time from `TimeOfCrash` ticks, as ISO; `undefined` when absent or nonsense. */
export function crashTime(ticks) {
  if (!/^\d{15,20}$/.test(ticks ?? "")) return undefined;
  const ms = Number((BigInt(ticks) - TICKS_AT_EPOCH) / 10000n);
  return ms > 0 && ms < 4102444800000 ? new Date(ms).toISOString() : undefined;
}

/** A path as the minidump spells it, `..` folded away first, so `Project\..\..\x.dll` is not "in" Project. */
const normal = (path) => (/^[A-Za-z]:[\\/]/.test(path) || path.includes("\\") ? win32.normalize(path) : posix.normalize(path));
const norm = (path) => normal(path).replace(/\\/g, "/").toLowerCase();

/** `project` / `engine` / `system` for a module path. */
export function originOf(path, { root, engineRoot } = {}) {
  if (!path) return "unknown";
  const p = norm(path);
  if (root && p.startsWith(norm(root).replace(/\/?$/, "/"))) return "project";
  if (engineRoot && p.startsWith(norm(engineRoot).replace(/\/?$/, "/"))) return "engine";
  if (/\/windows\/system32\/|\/windows\/winsxs\/|^\/usr\/lib|^\/lib|^\/system\/library/.test(p)) return "system";
  return /\/engine\/(?:binaries|plugins)\//.test(p) ? "engine" : "other";
}

const PY_FRAME = /^\s*File "(?<file>[^"]+)", line (?<line>\d+), in (?<function>.+)$/;
// The exception line: the first unindented line after the frames -- any class name, a project's own
// `BuildFailure` as much as `ValueError` -- with its message after the colon.
const PY_EXCEPTION = /^(?<type>[A-Za-z_][\w.]*)(?::\s*(?<message>.*))?$/;

/**
 * The editor's Python traceback, from `LogPython: Error:` lines: the **first** traceback of a chain,
 * because a script that catches an exception and calls `sys.exit(1)` prints the real cause first and
 * "During handling of the above exception, another exception occurred" after it. `frames` innermost
 * last, as Python prints them; `chained` counts the tracebacks that followed.
 */
export function parsePythonTraceback(lines) {
  const tracebacks = [];
  let current;
  for (const raw of lines ?? []) {
    const line = raw.replace(/\s+$/, "");
    if (/^Traceback \(most recent call last\):/.test(line.trim())) { current = { frames: [] }; tracebacks.push(current); continue; }
    if (!current) continue;
    let m;
    if ((m = PY_FRAME.exec(line))) { current.frames.push({ file: m.groups.file, line: Number(m.groups.line), function: m.groups.function.trim() }); continue; }
    // Source lines under a frame are indented; the exception line is not.
    if (!current.exception && current.frames.length && !/^\s/.test(line) && (m = PY_EXCEPTION.exec(line))) {
      current.exception = { type: m.groups.type, message: (m.groups.message ?? "").trim() };
    }
  }
  const first = tracebacks.find((t) => t.frames.length && t.exception);
  if (!first) return undefined;
  return { frames: first.frames, exception: first.exception, chained: tracebacks.length - 1 };
}

/**
 * The signature two crashes share when they are the same bug: the crash type and the first three
 * frames in project code (by function when symbolized, by module and offset when not). With none,
 * a Python script's failure is told apart by where it raised and what -- a fatal "Python script
 * executed with errors" is otherwise one engine call stack for every broken script -- by the script's
 * workspace-relative path, function and exception, not its line, so an edit above the raise does not
 * split one bug in two. Last, the engine's own `PCallStackHash`; a report with none of these is its
 * own group, because nothing says it is the same bug as any other.
 */
export function crashSignature(crash, { root } = {}) {
  const own = crash.frames.filter((f) => f.origin === "project").slice(0, 3);
  const raise = crash.python?.frames.at(-1);
  const script = (file) => {
    // Windows paths are compared as Windows paths on any host (a Linux CI reads the same reports).
    const rel = root ? (/^[A-Za-z]:[\\/]/.test(root) ? win32 : posix).relative(root, file) : "";
    return rel && !rel.startsWith("..") && !/^[A-Za-z]:/.test(rel) ? rel.replace(/\\/g, "/") : file.split(/[\\/]/).pop();
  };
  const key = own.length
    ? own.map((f) => (f.function ? `${f.module}!${f.function.replace(/\(.*$/, "")}` : `${f.module}+${f.offset}`)).join(" > ")
    : raise
      ? `python:${script(raise.file)}:${raise.function}:${crash.python.exception.type}`
      : crash.callStackHash ? `hash:${crash.callStackHash}` : `report:${crash.id}`;
  return { key: `${crash.type}|${key}`, id: createHash("sha256").update(`${crash.type}|${key}`).digest("hex").slice(0, 12) };
}

/**
 * Every `Saved/Crashes/*` directory of a project, newest first: `[{ id, dir, mtime }]`. With `root`
 * (the workspace), a `Saved/Crashes` that is a link out of it is not followed; the entries under it
 * that are links are skipped too (`Dirent.isDirectory()` is false for them).
 */
export async function crashDirectories(projectDir, limit = 200, { root } = {}) {
  let base = join(projectDir, "Saved", "Crashes");
  if (root) {
    try { base = await realpath(base); } catch { return []; }
    if (!inside(await realpath(root), base)) return [];
  }
  const found = [];
  let handle;
  try { handle = await opendir(base); } catch { return []; }
  for await (const entry of handle) {
    if (!entry.isDirectory() || entry.name.length > 200) continue;
    const dir = join(base, entry.name);
    try { found.push({ id: entry.name, dir, mtime: (await stat(dir)).mtimeMs }); } catch { /* removed while listing */ }
  }
  return found.sort((a, b) => b.mtime - a.mtime).slice(0, limit);
}

/** The newest `*.log` in a crash directory -- the log of the run that crashed. */
async function crashLog(dir) {
  let newest;
  let handle;
  try { handle = await opendir(dir); } catch { return undefined; }
  for await (const entry of handle) {
    if (!entry.isFile() || !/\.log$/i.test(entry.name)) continue;
    const info = await stat(join(dir, entry.name)).catch(() => undefined);
    if (info && (!newest || info.mtimeMs > newest.mtime)) newest = { path: join(dir, entry.name), mtime: info.mtimeMs, size: info.size };
  }
  return newest;
}

const PY_LINE = /LogPython: Error: (.*)$/;
const LOG_ERROR = /(?:Log[A-Za-z0-9_]+: (?:Error|Fatal): .*|=== Critical error: ===|Fatal error!|Assertion failed:.*|Unhandled Exception:.*)$/;

/**
 * What the crashed run's log adds: its last lines before the end, the Python traceback when a script
 * failed, and the errors it logged. Read from the end only, so a long log costs at most 1 MiB.
 */
export async function logEvidence(path, size, { tail = 30, windowBytes = 1024 * 1024 } = {}) {
  const window = Math.min(size, windowBytes);
  const handle = await open(path, "r");
  let text;
  try {
    const bytes = Buffer.alloc(window);
    await handle.read(bytes, 0, window, size - window);
    text = bytes.toString("utf8");
  } finally { await handle.close(); }
  const lines = text.split(/\r?\n/);
  if (window < size) lines.shift();
  const strip = (l) => l.replace(/^\[[^\]]*\]\[[^\]]*\]/, "");
  const traceback = [];
  const errors = [];
  for (const raw of lines) {
    const line = strip(raw);
    const py = PY_LINE.exec(line);
    if (py) { if (traceback.length < 60) traceback.push(py[1]); continue; }
    if (LOG_ERROR.test(line) && errors.length < 40 && !errors.includes(line.trim())) errors.push(line.trim());
  }
  const meaningful = lines.map(strip).filter((l) => l.trim() !== "");
  const python = parsePythonTraceback(traceback);
  return { tail: meaningful.slice(-tail), ...(traceback.length ? { pythonTraceback: traceback } : {}), ...(python ? { python } : {}), loggedErrors: errors };
}

/** One crash directory read whole: context, frames (classified, unsymbolized), modules, log. */
export async function readCrash(entry, { root, engineRoot, readMinidump }) {
  // The two files are read by name; one planted as a link is not followed.
  const regular = async (path) => (await lstat(path).catch(() => undefined))?.isFile() === true;
  const contextPath = join(entry.dir, "CrashContext.runtime-xml");
  let context = {};
  try { if (await regular(contextPath)) context = parseCrashContext(await readText(contextPath, 16 * 1024 * 1024)); } catch { /* a crash folder with no context is still listed */ }
  const dumpPath = join(entry.dir, "UEMinidump.dmp");
  const modules = ((await regular(dumpPath)) ? await readMinidump(dumpPath) : undefined) ?? [];
  // A frame is tied to its module by load address first: two loaded DLLs can share a name.
  const byBase = new Map(modules.map((m) => [m.base, m]));
  const byName = new Map();
  for (const m of modules) byName.set(m.name.toLowerCase(), byName.has(m.name.toLowerCase()) ? null : m);
  const frames = parseCallStack(context.PCallStack).map((frame) => {
    if (!frame.module) return { ...frame, origin: "unknown" };
    const base = frame.base ? byBase.get(BigInt(frame.base)) : undefined;
    const module = base && base.name.toLowerCase() === frame.module.toLowerCase() ? base : byName.get(frame.module.toLowerCase()) ?? undefined;
    return { ...frame, ...(module ? { path: module.path, timestamp: module.timestamp } : {}), origin: originOf(module?.path, { root, engineRoot }) };
  });
  const log = await crashLog(entry.dir);
  const isoTime = crashTime(context.TimeOfCrash) ?? new Date(entry.mtime).toISOString();
  return {
    id: entry.id,
    time: isoTime,
    type: context.CrashType ?? (context.IsEnsure === "true" ? "Ensure" : context.IsAssert === "true" ? "Assert" : "Crash"),
    message: context.ErrorMessage ?? "",
    executable: context.ExecutableName,
    engineVersion: context.EngineVersion,
    configuration: context.BuildConfiguration,
    secondsSinceStart: context.SecondsSinceStart ? Number(context.SecondsSinceStart) : undefined,
    unattended: /unattended/i.test(context.CrashReporterMessage ?? ""),
    callStackHash: context.PCallStackHash,
    frames,
    log,
    hasMinidump: modules.length > 0,
  };
}


