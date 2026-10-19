/**
 * The workspace fence every Unreal plugin reads through.
 *
 * `data:files` is declared but not served (`PluginPermission` in `@cadre/protocol`), so a plugin
 * that reads the project does it here, in its own service, against the workspace the daemon handed
 * over -- and nothing a caller names may resolve outside it. That is checked on the **real** path:
 * a symlink or junction inside the workspace that points out of it is refused, which a check on the
 * spelled path would let through.
 */
import { mkdir, open, opendir, realpath, stat } from "node:fs/promises";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { parseLenientJson } from "./text.mjs";

export class UnrealError extends Error {
  constructor(code, message, { recoverable = true, detail } = {}) {
    super(message);
    this.code = code;
    this.recoverable = recoverable;
    if (detail !== undefined) this.detail = detail;
  }
}

export const fail = (code, message, options) => { throw new UnrealError(code, message, options); };

/** Whether `path` is `root` or inside it. Both must already be resolved. */
export function inside(root, path) {
  const rel = relative(root, path);
  return rel === "" || (rel !== ".." && !rel.startsWith(`..${sep}`) && !isAbsolute(rel));
}

/** The workspace's real path, or a refusal a person can act on. */
export async function workspaceRoot(workspace) {
  if (typeof workspace !== "string" || workspace === "") fail("NO_WORKSPACE", "This call has no workspace. Open it from a project or a chat.");
  try {
    return await realpath(workspace);
  } catch {
    return fail("NO_WORKSPACE", "The workspace directory does not exist on this machine.");
  }
}

/**
 * `name` (relative to the workspace, `/`-separated) as a real path inside it. With `missing`, a path
 * that does not exist yet is allowed as long as its parent resolves inside the workspace.
 */
export async function fencedPath(workspace, name, { missing = false } = {}) {
  const root = await workspaceRoot(workspace);
  if (typeof name !== "string" || name.includes("\0")) fail("INVALID_PATH", "A workspace-relative path is required.");
  if (name === "" || name === ".") return root;
  if (isAbsolute(name) || /^[a-zA-Z]:/.test(name)) fail("INVALID_PATH", "Use a path relative to the workspace, not an absolute one.");
  const candidate = resolve(root, name);
  if (!inside(root, candidate)) fail("PATH_OUTSIDE_WORKSPACE", "That path is outside this workspace.");
  let real;
  try {
    real = await realpath(candidate);
  } catch (error) {
    if (!missing || error.code !== "ENOENT") fail("NOT_FOUND", `${name} does not exist in this workspace.`);
    real = join(await realpath(dirname(candidate)).catch(() => fail("NOT_FOUND", `${dirname(name)} does not exist in this workspace.`)), basename(candidate));
  }
  if (!inside(root, real)) fail("PATH_OUTSIDE_WORKSPACE", "That path leads outside this workspace through a link.");
  return real;
}

/**
 * Create `name` (workspace-relative) and any missing parents, **one component at a time**, each
 * checked on its real path before the next is made. A recursive `mkdir` of the joined path would
 * follow a link planted halfway down and create directories outside the workspace before any check
 * ran; this refuses at the first component that resolves outside, having created nothing there.
 */
export async function fencedMkdir(workspace, name) {
  const root = await workspaceRoot(workspace);
  if (typeof name !== "string" || name === "" || name.includes("\0") || isAbsolute(name) || /^[a-zA-Z]:/.test(name)) {
    fail("INVALID_PATH", "Use a directory path relative to the workspace.");
  }
  const parts = name.split(/[\\/]+/).filter((part) => part !== "" && part !== ".");
  if (parts.some((part) => part === "..")) fail("PATH_OUTSIDE_WORKSPACE", "That path is outside this workspace.");
  let current = root;
  for (const part of parts) {
    const next = join(current, part);
    await mkdir(next).catch((error) => { if (error.code !== "EEXIST") throw error; });
    const real = await realpath(next);
    if (!inside(root, real)) fail("PATH_OUTSIDE_WORKSPACE", `${name} leads outside this workspace through a link.`);
    if (!(await stat(real)).isDirectory()) fail("INVALID_PATH", `${toWorkspaceRelative(root, real)} is not a directory.`);
    current = real;
  }
  return current;
}

/**
 * A text file, refused when it is larger than `max` bytes. Every project file these plugins read
 * is small -- a `.uproject`, a `Build.cs`, an `.ini` -- so a huge one is not one to parse in memory.
 */
export async function readText(path, max = 8 * 1024 * 1024) {
  // One handle for the size check and the read, and never more than `max + 1` bytes asked of it: a
  // file that grows, or is swapped, between a `stat` and a `readFile` would otherwise be read whole.
  const handle = await open(path, "r");
  try {
    const size = (await handle.stat()).size;
    if (size > max) fail("FILE_TOO_LARGE", `${basename(path)} is ${size} bytes, more than the ${max} this reads.`);
    const bytes = Buffer.alloc(Math.min(size, max) + 1);
    let filled = 0;
    while (filled < bytes.length) {
      const { bytesRead } = await handle.read(bytes, filled, bytes.length - filled, filled);
      if (bytesRead === 0) break;
      filled += bytesRead;
    }
    if (filled > max) fail("FILE_TOO_LARGE", `${basename(path)} grew past the ${max} bytes this reads while it was read.`);
    return bytes.subarray(0, filled).toString("utf8");
  } finally {
    await handle.close();
  }
}

/** `absolute` relative to the workspace root, `/`-separated; `.` for the root itself. */
export function toWorkspaceRelative(root, absolute) {
  const rel = relative(root, absolute);
  return rel === "" ? "." : rel.split(sep).join("/");
}

/**
 * Directories a walk of an Unreal tree never enters: generated output (often tens of thousands of
 * files), version-control metadata and package caches. `Saved` is skipped too -- crash and log
 * readers go to it by name rather than finding it by walking.
 */
export const SKIP_DIRS = new Set([
  "binaries", "intermediate", "saved", "deriveddatacache", ".git", ".svn", ".vs", ".idea", ".vscode",
  "node_modules", ".cadre", "build", "dist", "target", "__pycache__",
]);

/**
 * Every file under `dir` for which `accept(name)` holds, as absolute paths, depth-first, skipping
 * {@link SKIP_DIRS} and symlinks. `limit` bounds the entries *visited* (not matched), so a workspace
 * that is a whole drive costs a bounded amount of work and says so through `truncated`.
 */
export async function walk(dir, accept, { limit = 50_000, maxDepth = 12, skip = SKIP_DIRS } = {}) {
  const files = [];
  let visited = 0;
  let truncated = false;
  async function visit(current, depth) {
    if (depth > maxDepth || truncated) return;
    let handle;
    try { handle = await opendir(current); } catch { return; }
    for await (const entry of handle) {
      visited += 1;
      if (visited > limit) { truncated = true; break; }
      if (entry.isSymbolicLink()) continue;
      const path = join(current, entry.name);
      if (entry.isDirectory()) {
        if (!skip.has(entry.name.toLowerCase())) await visit(path, depth + 1);
      } else if (entry.isFile() && accept(entry.name, path)) {
        files.push(path);
      }
    }
  }
  await visit(dir, 0);
  files.sort();
  return { files, truncated };
}

/**
 * The Unreal projects in a workspace: every `.uproject`, with the id the other tools take (its
 * workspace-relative path) and what the file says about itself. A malformed `.uproject` is listed
 * with its error rather than dropped, because "the project file does not parse" is the answer a
 * person needs, not a missing row.
 */
export async function listProjects(workspace) {
  const root = await workspaceRoot(workspace);
  const { files, truncated } = await walk(root, (name) => name.toLowerCase().endsWith(".uproject"), { maxDepth: 6 });
  const projects = [];
  for (const file of files) {
    const id = toWorkspaceRelative(root, file);
    const entry = { id, name: basename(file).replace(/\.uproject$/i, ""), path: id, directory: toWorkspaceRelative(root, dirname(file)) };
    try {
      const descriptor = parseLenientJson(await readText(file));
      entry.engineAssociation = typeof descriptor.EngineAssociation === "string" ? descriptor.EngineAssociation : "";
      entry.modules = Array.isArray(descriptor.Modules) ? descriptor.Modules.map((m) => m?.Name).filter((n) => typeof n === "string") : [];
      entry.hasCode = entry.modules.length > 0;
      if (typeof descriptor.Description === "string" && descriptor.Description) entry.description = descriptor.Description;
    } catch (error) {
      entry.error = `The project file does not parse: ${error.message}`;
    }
    projects.push(entry);
  }
  return { projects, truncated };
}

/**
 * One project by the id {@link listProjects} gave it: the `.uproject` path inside the workspace.
 * An omitted id is accepted when the workspace holds exactly one project, which is the common case
 * and saves an agent a round trip; with several it is refused and the choices are named.
 */
export async function resolveProject(workspace, projectId) {
  const root = await workspaceRoot(workspace);
  if (projectId === undefined || projectId === null || projectId === "") {
    const { projects } = await listProjects(workspace);
    if (projects.length === 1) return resolveProject(workspace, projects[0].id);
    if (projects.length === 0) fail("NO_PROJECT", "There is no .uproject in this workspace.");
    fail("AMBIGUOUS_PROJECT", `This workspace has ${projects.length} Unreal projects; pass projectId, one of: ${projects.map((p) => p.id).join(", ")}.`);
  }
  if (typeof projectId !== "string" || !projectId.toLowerCase().endsWith(".uproject")) {
    fail("INVALID_PROJECT", "projectId is the workspace-relative path of a .uproject file, as list_projects returns it.");
  }
  const file = await fencedPath(workspace, projectId);
  if (!(await stat(file)).isFile()) fail("INVALID_PROJECT", `${projectId} is not a file.`);
  let descriptor;
  try {
    descriptor = parseLenientJson(await readText(file));
  } catch (error) {
    fail("INVALID_PROJECT", `${projectId} does not parse: ${error.message}`);
  }
  return {
    id: toWorkspaceRelative(root, file),
    name: basename(file).replace(/\.uproject$/i, ""),
    file,
    dir: dirname(file),
    root,
    descriptor,
  };
}
