/**
 * `cadre.unreal-live`: drive a **running** Unreal editor -- list and spawn actors, set their
 * properties, take a viewport screenshot, play in editor and read what the play logged, run Python --
 * the way `cadre.godot-play` drives Godot (gear-cadre-plugins#15, Tier 4).
 *
 * The editor side is the engine's own **Python Remote Execution** (`remote.mjs`), not a compiled
 * plugin: nothing is built or installed into the project. Each call writes a request file, has the
 * editor run `editor/cadre_live.py` on it, and reads the response file it writes -- the protocol has
 * no framing, so what crosses the socket is a one-line command and the work travels in files.
 *
 * Only an editor whose project is one of this workspace's is ever spoken to: discovery reports every
 * editor on the host, and the rest are ignored. `launch_editor` starts one with remote execution on
 * for that session alone (`-ini:` on its command line), so the project's config is not edited.
 */
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync } from "node:fs";
import { open, readFile, realpath, rm, stat, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseDiagnostics, selectDiagnostics, describe as describeDiagnostic } from "../unreal-shared/diagnostics.mjs";
import { requireTool, resolveEngine, spawnSpec } from "../unreal-shared/engine.mjs";
import { toolEnvironment } from "../unreal-shared/environment.mjs";
import { localPluginFiles } from "../unreal-shared/project.mjs";
import { redact } from "../unreal-shared/redact.mjs";
import { fail, fencedMkdir, inside, listProjects, resolveProject, toWorkspaceRelative, workspaceRoot } from "../unreal-shared/workspace.mjs";
import { discover as discoverEditors, runCommand } from "./remote.mjs";

const HERE = dirname(fileURLToPath(import.meta.url));
const HELPER = join(HERE, "editor", "cadre_live.py");
const REMOTE_EXECUTION_INI = "-ini:Engine:[/Script/PythonScriptPlugin.PythonScriptPluginSettings]:bRemoteExecution=True";
const NAME = /^[A-Za-z0-9_-]{1,64}$/;
const LOG_PAGE = 64 * 1024;
const params = (request) => request.body?.params ?? {};

/** Seams for the tests: discovery, the command channel, and starting the editor. */
export const transport = { discover: discoverEditors, runCommand, spawn };

const norm = (path) => {
  const full = resolve(path).replace(/[\\/]+$/, "");
  return process.platform === "win32" ? full.toLowerCase() : full;
};

/** Every editor on the host, each matched to this workspace's project when it is one of them. */
async function editorsFor(request, { until } = {}) {
  const root = await workspaceRoot(request.workspace);
  const { projects } = await listProjects(request.workspace);
  const byDir = new Map();
  for (const p of projects) {
    const dir = join(root, p.directory);
    byDir.set(norm(dir), p);
    byDir.set(norm(await realpath(dir).catch(() => dir)), p);
  }
  const nodes = await transport.discover({ waitMs: 1500, until: until && ((node) => until(byDir.get(norm(node.projectRoot ?? "")))) });
  // The workspace root is a real path, so the keys are too; an editor reports the path it opened its
  // project by, which may run through a symlink (macOS's `/var` is one). Resolve it before giving up.
  const projectOf = async (root) => byDir.get(norm(root)) ?? byDir.get(norm(await realpath(root).catch(() => root)));
  return Promise.all(nodes.map(async (node) => ({ ...node, project: node.projectRoot ? await projectOf(node.projectRoot) : undefined })));
}

/** The editor running the project a call means; a refusal that says how to get one when there is none. */
async function editorFor(request) {
  const project = await resolveProject(request.workspace, params(request).projectId);
  const editors = await editorsFor(request, { until: (p) => p?.id === project.id });
  const mine = editors.filter((e) => e.project?.id === project.id);
  if (mine.length === 0) {
    fail("EDITOR_NOT_FOUND", `No editor with remote execution on is running ${project.name}. Start one with unreal_live__launch_editor, or in a running editor turn on Project Settings > Plugins > Python > Enable Remote Execution and restart it.${editors.length ? ` (Also running, for other projects: ${editors.map((e) => e.projectName ?? "no project").join(", ")}.)` : ""}`);
  }
  return { project, editor: mine[0], others: mine.length - 1 };
}

/** The content mounts that are the project's own: /Game, and its own plugins'. */
async function projectMounts(request) {
  const project = await resolveProject(request.workspace, params(request).projectId);
  return ["/Game", ...(await localPluginFiles(project)).map((file) => `/${file.split(/[\\/]/).pop().replace(/\.uplugin$/i, "")}`)];
}

/** A Python string literal for `text`: JSON's double-quoted form is one. */
const pyString = (text) => JSON.stringify(text);

/** Run `op` in the project's editor; resolves to the op's result, or refuses with the editor's reason. */
async function call(request, op, args = {}, { timeoutMs = 30_000 } = {}) {
  const { project, editor } = await editorFor(request);
  const root = await workspaceRoot(request.workspace);
  const dir = await fencedMkdir(request.workspace, ".cadre/unreal/live");
  const id = randomBytes(6).toString("hex");
  const req = join(dir, `req-${id}.json`);
  const res = join(dir, `res-${id}.json`);
  await writeFile(req, JSON.stringify({ op, args }));
  try {
    const command = [
      "import runpy, sys",
      `sys.argv = [${pyString(HELPER)}, ${pyString(req)}, ${pyString(res)}]`,
      `runpy.run_path(${pyString(HELPER)}, run_name="__cadre_live__")`,
    ].join("\n");
    const answer = await transport.runCommand(editor.nodeId, command, { timeoutMs });
    if (!answer.success) fail("EDITOR_ERROR", `The editor could not run the request: ${String(answer.result).trim().split(/\r?\n/).slice(-3).join(" ")}`);
    let response;
    try { response = JSON.parse(await readFile(res, "utf8")); } catch { fail("EDITOR_ERROR", "The editor ran the request but wrote no answer."); }
    // The traceback is the answer when Python failed, so it travels in the message itself.
    if (!response.ok) fail("EDITOR_REFUSED", response.trace ? `${response.error}\n${response.trace.slice(-1500)}` : response.error);
    return { project, editor, root, result: response.result };
  } finally {
    await rm(req, { force: true });
    await rm(res, { force: true });
  }
}

const vector = (value, name) => {
  if (value === undefined) return undefined;
  if (!Array.isArray(value) || value.length !== 3 || !value.every((n) => typeof n === "number" && Number.isFinite(n))) fail("INVALID_PARAMS", `${name} is [x, y, z].`);
  return value;
};

/** The editor's log from `cursor` (bytes), whole lines only, at most a page: `{ text, cursor, more }`. */
async function editorLogPath(request, logPath) {
  const root = await workspaceRoot(request.workspace);
  const real = await realpath(logPath).catch(() => fail("NO_LOG", `The editor's log ${logPath} does not exist.`));
  if (!inside(root, real)) fail("PATH_OUTSIDE_WORKSPACE", "The editor writes its log outside this workspace.");
  return { root, real };
}

/** Where the editor's log ends now: the cursor a later read starts from to see only what follows. */
async function editorLogEnd(request, logPath) {
  const { real } = await editorLogPath(request, logPath);
  return (await stat(real)).size;
}

/**
 * The editor's log from `cursor` (bytes), at most a page: `{ text, cursor, more }`, the text
 * redacted. Without a cursor, the last page. A cursor past the end means the editor restarted and
 * began a new log, so reading starts again at its beginning. A page ends at a line break -- or,
 * for a line longer than a page, never inside a UTF-8 character -- and the next cursor counts the
 * bytes consumed, so nothing is skipped or read twice.
 */
async function readEditorLog(request, logPath, cursor) {
  const { root, real } = await editorLogPath(request, logPath);
  const handle = await open(real, "r");
  try {
    // The size of the file this handle reads, not of whatever the name pointed at a moment before.
    const size = (await handle.stat()).size;
    let from = !Number.isInteger(cursor) || cursor < 0 ? Math.max(0, size - LOG_PAGE) : cursor > size ? 0 : cursor;
    const length = Math.min(LOG_PAGE, size - from);
    const bytes = Buffer.alloc(length);
    const { bytesRead } = await handle.read(bytes, 0, length, from);
    let start = 0;
    if (!Number.isInteger(cursor) && from > 0) {
      // A tail page starts after its first line break, the line before it being cut -- or, inside one
      // line longer than the page, at the first whole character.
      const firstBreak = bytes.indexOf(0x0a);
      if (firstBreak !== -1 && firstBreak < bytesRead) start = firstBreak + 1;
      else while (start < bytesRead && (bytes[start] & 0xc0) === 0x80) start += 1;
    }
    let end = bytesRead;
    const more = from + bytesRead < size;
    if (more) {
      const lastBreak = bytes.lastIndexOf(0x0a, bytesRead - 1);
      if (lastBreak >= start) end = lastBreak + 1;
      else {
        // No break in the page: end before the last character if the page cut it short. Its lead
        // byte is the last one that is not a continuation byte (10xxxxxx), and says how long it is.
        let lead = end - 1;
        while (lead > start && (bytes[lead] & 0xc0) === 0x80) lead -= 1;
        const width = bytes[lead] >= 0xf0 ? 4 : bytes[lead] >= 0xe0 ? 3 : bytes[lead] >= 0xc0 ? 2 : 1;
        if (lead + width > end) end = lead;
      }
    }
    const text = redact(bytes.subarray(start, end).toString("utf8"));
    from += end;
    return { file: toWorkspaceRelative(root, real), text, cursor: from, more: from < size, size };
  } finally {
    await handle.close();
  }
}

function logSummary(text) {
  const parsed = parseDiagnostics(text);
  const { diagnostics, truncated } = selectDiagnostics(parsed, { limit: 40 });
  return { errors: parsed.summary.errors, warnings: parsed.summary.warnings, diagnostics: diagnostics.map(describeDiagnostic), ...(truncated ? { truncated } : {}) };
}

export const handlers = {
  async "editors.list"(request) {
    const editors = await editorsFor(request);
    // Another project's editor is someone else's: its user, machine and paths are not this session's
    // to see, so it is only counted.
    const others = editors.filter((e) => !e.project).length;
    return {
      editors: editors.filter((e) => e.project).map(({ project, ...e }) => ({ ...e, projectId: project.id })),
      ...(others ? { otherEditors: others } : {}),
      ...(editors.some((e) => e.project) ? {} : { hint: "No editor of this workspace's projects answered. unreal_live__launch_editor starts one with remote execution on." }),
    };
  },

  async "editor.launch"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Starting the editor runs the project's code; it needs write access to this workspace.");
    const p = params(request);
    const project = await resolveProject(request.workspace, p.projectId);
    const running = (await editorsFor(request, { until: (x) => x?.id === project.id })).find((e) => e.project?.id === project.id);
    if (running) return { alreadyRunning: true, editor: running.nodeId, next: "Use the other unreal_live tools; this editor answers already." };
    const engine = await resolveEngine(project, request.body?.config ?? {});
    const offscreen = p.offscreen === true;
    const args = [project.file, REMOTE_EXECUTION_INI, "-EnablePlugins=PythonScriptPlugin",
      ...(typeof p.map === "string" && /^\/[A-Za-z0-9_][A-Za-z0-9_/.-]{0,255}$/.test(p.map) ? [p.map] : []),
      ...(offscreen ? ["-RenderOffScreen", "-unattended", "-nosplash", "-NoSound", "-noxgeshadercompile"] : [])];
    const spec = spawnSpec(requireTool(engine, "editor"), args);
    const child = transport.spawn(spec.command, spec.args, {
      cwd: project.dir, detached: true, stdio: "ignore", windowsHide: offscreen,
      env: toolEnvironment(), windowsVerbatimArguments: spec.windowsVerbatimArguments, ...(spec.argv0 ? { argv0: spec.argv0 } : {}),
    });
    const pid = await new Promise((resolveStart, rejectStart) => {
      child.once("spawn", () => resolveStart(child.pid));
      child.once("error", (error) => rejectStart(Object.assign(new Error(`The editor did not start: ${error.message}`), { code: "SPAWN_FAILED" })));
    });
    child.unref();
    return {
      started: true, pid, offscreen,
      next: "The editor takes 20 seconds to a few minutes to open (longer when shaders compile). Poll unreal_live__list_editors until it lists this project, then use the other tools.",
    };
  },

  async "editor.info"(request) {
    const { project, editor, result } = await call(request, "info");
    const root = await workspaceRoot(request.workspace);
    return { projectId: project.id, editor: editor.nodeId, engineVersion: editor.engineVersion, ...result, log: result.log ? toWorkspaceRelative(root, result.log) : undefined };
  },

  async "actors.list"(request) {
    const p = params(request);
    return (await call(request, "actors", { class: typeof p.class === "string" ? p.class : undefined, query: typeof p.query === "string" ? p.query : undefined, limit: Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, 1000)) : 200 })).result;
  },

  async "actor.get"(request) {
    const p = params(request);
    if (p.properties !== undefined && !(Array.isArray(p.properties) && p.properties.every((n) => typeof n === "string"))) fail("INVALID_PARAMS", "properties is a list of property names.");
    return (await call(request, "actor", { actor: p.actor, properties: p.properties })).result;
  },

  async "actor.spawn"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Spawning changes the open level; it needs write access.");
    const p = params(request);
    return (await call(request, "spawn", { what: p.what, location: vector(p.location, "location"), rotation: vector(p.rotation, "rotation"), scale: vector(p.scale, "scale"), label: typeof p.label === "string" ? p.label : undefined })).result;
  },

  async "actor.set"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Setting properties changes the open level; it needs write access.");
    const p = params(request);
    const args = { actor: p.actor };
    for (const key of ["location", "rotation", "scale"]) if (p[key] !== undefined) args[key] = vector(p[key], key);
    if (typeof p.label === "string") args.label = p.label;
    if (p.properties !== undefined) {
      if (typeof p.properties !== "object" || p.properties === null || Array.isArray(p.properties)) fail("INVALID_PARAMS", "properties is an object of property name to value.");
      args.properties = p.properties;
    }
    return (await call(request, "set", args)).result;
  },

  async "actors.delete"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Deleting actors changes the open level; it needs write access.");
    const p = params(request);
    if (!Array.isArray(p.actors) || p.actors.length === 0 || p.actors.length > 100) fail("INVALID_PARAMS", "actors is a list of 1 to 100 labels or names.");
    return (await call(request, "delete", { actors: p.actors })).result;
  },

  async "level.save"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Saving writes the level's package; it needs write access.");
    return (await call(request, "save", { mounts: await projectMounts(request) })).result;
  },

  async "level.open"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Opening a level replaces the editor's open one; it needs write access.");
    return (await call(request, "open", { map: params(request).map, mounts: await projectMounts(request) }, { timeoutMs: 120_000 })).result;
  },

  async "viewport.screenshot"(request) {
    if (!request.can_write) fail("FORBIDDEN", "A screenshot writes a file into the project; it needs write access.");
    const p = params(request);
    const name = p.name ?? `shot-${new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19)}`;
    if (typeof name !== "string" || !NAME.test(name)) fail("INVALID_PARAMS", "name is letters, digits, _ and -.");
    const size = (value, fallback, max) => {
      if (value === undefined) return fallback;
      if (!Number.isInteger(value) || value < 64 || value > max) fail("INVALID_PARAMS", `width and height are whole pixels, 64 to ${max}.`);
      return value;
    };
    const width = size(p.width, 1280, 7680);
    const height = size(p.height, 720, 4320);
    const project = await resolveProject(request.workspace, p.projectId);
    const shots = await fencedMkdir(request.workspace, toWorkspaceRelative(await workspaceRoot(request.workspace), join(project.dir, "Saved", "CadreLive")));
    const file = join(shots, `${name}.png`);
    const camera = { focus: typeof p.focus === "string" ? p.focus : undefined, location: vector(p.location, "location"), rotation: vector(p.rotation, "rotation") };
    const { root } = await call(request, "screenshot", { width, height, file, ...camera });
    // The editor writes it on a later frame.
    for (let waited = 0; waited < 20_000; waited += 250) {
      if (existsSync(file) && (await stat(file)).size > 0) {
        await new Promise((r) => setTimeout(r, 250));
        return { file: toWorkspaceRelative(root, file), width, height, bytes: (await stat(file)).size };
      }
      await new Promise((r) => setTimeout(r, 250));
    }
    fail("NO_SCREENSHOT", "The editor did not write the screenshot within 20 s; an editor whose window is minimised may not render.");
  },

  async "play.start"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Playing runs the game's code; it needs write access.");
    const info = (await call(request, "info")).result;
    const logCursor = info.log ? await editorLogEnd(request, info.log).catch(() => undefined) : undefined;
    await call(request, "pie_start");
    // Play begins on a later tick, and can be refused (a Blueprint that does not compile, a dialog):
    // say it is playing only once the editor says so.
    let playing = false;
    for (let waited = 0; waited < 10_000 && !playing; waited += 500) {
      await new Promise((r) => setTimeout(r, 500));
      playing = (await call(request, "info")).result.playing === true;
    }
    return {
      playing, logCursor,
      ...(playing ? {} : { note: "Play was requested but had not started after 10 s; read unreal_live__editor_log for why (a compile error, a dialog)." }),
      next: `Let it run, then call unreal_live__stop_play with logCursor ${logCursor ?? "(none)"} for what it logged.`,
    };
  },

  async "play.stop"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Stopping play changes the editor's state; it needs write access.");
    const p = params(request);
    const { result } = await call(request, "pie_stop");
    if (!Number.isInteger(p.logCursor)) return result;
    const info = (await call(request, "info")).result;
    const log = await readEditorLog(request, info.log, p.logCursor);
    return { ...result, log: { file: log.file, cursor: log.cursor, more: log.more, ...logSummary(log.text), tail: log.text.split(/\r?\n/).filter(Boolean).slice(-30) } };
  },

  async "log.read"(request) {
    const p = params(request);
    const info = (await call(request, "info")).result;
    const log = await readEditorLog(request, info.log, Number.isInteger(p.cursor) ? p.cursor : undefined);
    const lines = log.text.split(/\r?\n/).filter(Boolean);
    return { file: log.file, cursor: log.cursor, more: log.more, ...logSummary(log.text), lines: lines.slice(-(Number.isInteger(p.lines) ? Math.max(1, Math.min(p.lines, 1000)) : 200)) };
  },

  async "console.run"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Console commands change the editor or game; they need write access.");
    const command = params(request).command;
    if (typeof command !== "string" || !command.trim() || command.length > 1000 || /[\r\n]/.test(command)) fail("INVALID_PARAMS", "command is one console command line.");
    return (await call(request, "console", { command })).result;
  },

  async "python.run"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Running Python in the editor can change anything; it needs write access.");
    const p = params(request);
    if (typeof p.code !== "string" || !p.code.trim() || p.code.length > 200_000) fail("INVALID_PARAMS", "code is Python source; assign `result` to return a value.");
    return (await call(request, "python", { code: p.code }, { timeoutMs: 120_000 })).result;
  },
};
