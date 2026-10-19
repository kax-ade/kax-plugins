/**
 * `cadre.unreal-build`: UnrealBuildTool and `RunUAT BuildCookRun`, run headlessly as logged runs.
 *
 * A start method returns a run at once; the build goes on in a detached runner
 * (`unreal-shared/runner.mjs`) and is read back with `run.status`, `run.errors` and `run.log`.
 * `run.errors` is the deliverable (issue #15): the log reduced to `file:line:col` records.
 *
 * One heavy operation per project at a time -- a build, a cook and a test pass all lock the same
 * binaries -- so a second start is refused with the run already holding the project.
 */
import { join } from "node:path";
import { hostPlatform, requireTool, resolveEngine, spawnSpec } from "../unreal-shared/engine.mjs";
import { toolEnvironment } from "../unreal-shared/environment.mjs";
import { listTargets, defaultTarget } from "../unreal-shared/project.mjs";
import { runHandlers } from "../unreal-shared/run-handlers.mjs";
import { listRuns, runsDir, startRun, isActive } from "../unreal-shared/runs.mjs";
import { fail, fencedPath, resolveProject, toWorkspaceRelative } from "../unreal-shared/workspace.mjs";

export const KINDS = ["build", "cook", "package"];
export const CONFIGURATIONS = ["Debug", "DebugGame", "Development", "Shipping", "Test"];
const IDENT = /^[A-Za-z][A-Za-z0-9_]{0,63}$/;
const MAP = /^\/?[A-Za-z0-9_][A-Za-z0-9_/.-]{0,255}$/;

const params = (request) => request.body?.params ?? {};
const config = (request) => request.body?.config ?? {};

function requireWrite(request) {
  if (!request.can_write) fail("FORBIDDEN", "Starting a build needs write access to this workspace.");
}

function pick(value, name, allowed, fallback) {
  if (value === undefined || value === null || value === "") return fallback;
  const match = allowed.find((a) => a.toLowerCase() === String(value).toLowerCase());
  if (!match) fail("INVALID_PARAMS", `${name} must be one of ${allowed.join(", ")}.`);
  return match;
}

function ident(value, name, fallback) {
  if (value === undefined || value === null || value === "") return fallback;
  if (typeof value !== "string" || !IDENT.test(value)) fail("INVALID_PARAMS", `${name} must be a name like Win64 or ${name === "target" ? "MyGameEditor" : "Linux"}.`);
  return value;
}

async function prepare(request) {
  const p = params(request);
  const project = await resolveProject(request.workspace, p.projectId);
  const engine = await resolveEngine(project, config(request));
  return { p, project, engine };
}

async function start(request, { kind, label, tool, args, project, engine, details }) {
  const spec = spawnSpec(tool, args);
  const run = await startRun(request.workspace, {
    kind, label, projectId: project.id, command: spec.command, args: spec.args, argv0: spec.argv0, windowsVerbatimArguments: spec.windowsVerbatimArguments,
    cwd: project.dir, exclusive: `project:${project.id}`,
    env: toolEnvironment({ UE_CADRE_RUN: "1" }),
    details: { engineRoot: engine.root, engineVersion: engine.version, ...details },
  });
  return { run, next: `Poll build_status with runId ${run.id} every 20-60 seconds; read build_errors when it finishes. Do not start it again while it runs.` };
}

/** BuildCookRun's common arguments: the project, the platform and configuration, never Perforce, no prompts. */
function uatBase(project, platform, configuration) {
  return ["BuildCookRun", `-project=${project.file}`, "-noP4", `-platform=${platform}`, `-clientconfig=${configuration}`, "-unattended", "-utf8output"];
}

function maps(value) {
  if (value === undefined) return [];
  if (!Array.isArray(value) || value.length > 64 || !value.every((m) => typeof m === "string" && MAP.test(m))) {
    fail("INVALID_PARAMS", "maps is a list of map names or /Game/... paths.");
  }
  return value.length ? [`-map=${value.join("+")}`] : [];
}

export const handlers = {
  async status(request) {
    const { project, engine } = await prepare(request);
    const targets = await listTargets(project);
    const dir = await runsDir(request.workspace);
    const runs = (await listRuns(dir)).filter((r) => r.projectId === project.id);
    const active = runs.find(isActive);
    return {
      projectId: project.id,
      engine: { version: engine.version, root: engine.root, via: engine.via, tools: Object.keys(engine.tools) },
      platform: hostPlatform(),
      targets: targets.map((t) => ({ name: t.name, type: t.type })),
      defaultTarget: defaultTarget(targets, project, "Editor"),
      configurations: CONFIGURATIONS,
      ...(active ? { activeRun: active } : {}),
      lastRun: runs.find((r) => KINDS.includes(r.kind) && !isActive(r)),
    };
  },

  async "build.start"(request) {
    requireWrite(request);
    const { p, project, engine } = await prepare(request);
    const targets = await listTargets(project);
    const target = ident(p.target, "target", defaultTarget(targets, project, "Editor"));
    if (targets.length && !targets.some((t) => t.name === target)) {
      fail("UNKNOWN_TARGET", `${project.name} has no target ${target}. Its targets: ${targets.map((t) => `${t.name} (${t.type ?? "?"})`).join(", ")}.`);
    }
    const platform = ident(p.platform, "platform", hostPlatform());
    const configuration = pick(p.configuration, "configuration", CONFIGURATIONS, "Development");
    const mode = pick(p.mode, "mode", ["build", "rebuild", "clean"], "build");
    const args = [target, platform, configuration, `-Project=${project.file}`, "-WaitMutex", "-NoHotReloadFromIDE"];
    if (mode === "rebuild") args.push("-Rebuild");
    if (mode === "clean") args.push("-Clean");
    const verb = mode === "build" ? "Build" : mode === "rebuild" ? "Rebuild" : "Clean";
    return start(request, {
      kind: "build", label: `${verb} ${target} ${platform} ${configuration}`, tool: requireTool(engine, "ubt"), args, project, engine,
      details: { target, platform, configuration, mode },
    });
  },

  async "cook.start"(request) {
    requireWrite(request);
    const { p, project, engine } = await prepare(request);
    const platform = ident(p.platform, "platform", hostPlatform() === "Win64" ? "Win64" : hostPlatform());
    const configuration = pick(p.configuration, "configuration", CONFIGURATIONS, "Development");
    const args = [...uatBase(project, platform, configuration), "-cook", "-skipstage", ...maps(p.maps)];
    if (p.iterative === true) args.push("-iterate");
    return start(request, {
      kind: "cook", label: `Cook ${project.name} for ${platform}`, tool: requireTool(engine, "uat"), args, project, engine,
      details: { platform, configuration, maps: p.maps ?? [] },
    });
  },

  async "package.start"(request) {
    requireWrite(request);
    const { p, project, engine } = await prepare(request);
    const platform = ident(p.platform, "platform", hostPlatform());
    const configuration = pick(p.configuration, "configuration", CONFIGURATIONS, "Development");
    // The archive lands inside the workspace, under the project's Saved/ unless the caller names a
    // workspace-relative directory -- never anywhere a caller could point outside it.
    const archiveRel = p.archiveDirectory ?? `${toWorkspaceRelative(project.root, project.dir)}/Saved/CadrePackages/${platform}-${configuration}`.replace(/^\.\//, "");
    const archive = await fencedPath(request.workspace, archiveRel, { missing: true }).catch(async (error) => {
      if (error.code === "NOT_FOUND") {
        const { mkdir } = await import("node:fs/promises");
        await mkdir(join(project.root, archiveRel), { recursive: true });
        return fencedPath(request.workspace, archiveRel);
      }
      throw error;
    });
    const args = [...uatBase(project, platform, configuration), "-build", "-cook", "-stage", "-pak", "-archive", `-archivedirectory=${archive}`, ...maps(p.maps)];
    if (p.shipping === true || configuration === "Shipping") args.push("-prereqs", "-distribution");
    if (p.iterative === true) args.push("-iterate");
    return start(request, {
      kind: "package", label: `Package ${project.name} for ${platform} ${configuration}`, tool: requireTool(engine, "uat"), args, project, engine,
      details: { platform, configuration, archiveDirectory: toWorkspaceRelative(project.root, archive) },
    });
  },

  ...runHandlers(KINDS),
};
