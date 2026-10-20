/**
 * `cadre.unreal-content-audit`: ship-blocking content defects -- oversized and unstreamable
 * textures, meshes with one LOD for many triangles, long uncompressed sounds, leftover redirectors,
 * and assets nothing references -- found by **the editor's own reading** of the project.
 *
 * An audit is a logged run of the editor's Python commandlet (`editor/audit.py`, through
 * `unreal-shared/editor-script.mjs`): it reads the asset registry and writes a JSON report into the
 * run's directory. The read tools answer from the newest finished audit, so an agent asks about
 * textures, then about references, without starting the editor twice. `.uasset` is never parsed here
 * (gear-cadre-plugins#15); fixing redirectors is the engine's own `ResavePackages -fixupredirects`.
 */
import { basename, dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { readScriptOutput, startEditorScript } from "../unreal-shared/editor-script.mjs";
import { requireTool, resolveEngine, spawnSpec } from "../unreal-shared/engine.mjs";
import { toolEnvironment } from "../unreal-shared/environment.mjs";
import { loadConfig } from "../unreal-shared/ini.mjs";
import { localPluginFiles } from "../unreal-shared/project.mjs";
import { runHandlers } from "../unreal-shared/run-handlers.mjs";
import { listRuns, runsDir, startRun } from "../unreal-shared/runs.mjs";
import { fail, resolveProject } from "../unreal-shared/workspace.mjs";

export const KINDS = ["audit", "fix-redirectors"];
const CHECKS = ["textures", "meshes", "sounds", "redirectors", "unreferenced"];
const CONTENT_PATH = /^\/[A-Za-z0-9_][A-Za-z0-9_/-]{0,255}$/;
const HERE = dirname(fileURLToPath(import.meta.url));
/** Beside `handlers.mjs` in the checkout; under `service/` in a built package -- the same relative place. */
const AUDIT_SCRIPT = join(HERE, "editor", "audit.py");

const params = (request) => request.body?.params ?? {};

async function prepare(request) {
  const project = await resolveProject(request.workspace, params(request).projectId);
  const engine = await resolveEngine(project, request.body?.config ?? {});
  return { project, engine };
}

/** `DirectoriesToAlwaysCook` from the project's packaging settings: content loaded by path, never "unreferenced". */
async function alwaysCook(project, engine) {
  const { merged } = await loadConfig({ engineRoot: engine.root, projectDir: project.dir, category: "Game" });
  const values = merged["/Script/UnrealEd.ProjectPackagingSettings"]?.DirectoriesToAlwaysCook?.values ?? [];
  return values.map((v) => /Path="([^"]+)"/.exec(v)?.[1]).filter(Boolean);
}

/** The newest finished audit of the project, read; a refusal that says how to get one when there is none. */
async function latestAudit(request) {
  const p = params(request);
  const dir = await runsDir(request.workspace);
  const runs = await listRuns(dir, { kind: "audit" });
  const project = await resolveProject(request.workspace, p.projectId).catch(() => undefined);
  const run = p.runId ? runs.find((r) => r.id === p.runId) : runs.find((r) => r.state === "succeeded" && (!project || r.projectId === project.id));
  if (!run) fail("NO_AUDIT", "No finished content audit yet. Start one with unreal_content_audit__run_audit and poll unreal_content_audit__audit_status.");
  return { run, report: await readScriptOutput(request.workspace, run) };
}

const page = (list, p, fallback = 50) => {
  const limit = Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, 1000)) : fallback;
  const filter = typeof p.path === "string" ? p.path : undefined;
  const filtered = filter ? list.filter((x) => x.path.startsWith(filter)) : list;
  return { items: filtered.slice(0, limit), total: filtered.length, ...(filtered.length > limit ? { truncated: filtered.length - limit } : {}) };
};

const mib = (bytes) => Math.round((bytes / (1024 * 1024)) * 10) / 10;

export const handlers = {
  async "audit.start"(request) {
    if (!request.can_write) fail("FORBIDDEN", "An audit starts the editor on the project's code and content; it needs write access to this workspace.");
    const p = params(request);
    const { project, engine } = await prepare(request);
    const root = p.root ?? "/Game";
    if (typeof root !== "string" || !CONTENT_PATH.test(root)) fail("INVALID_PARAMS", "root is a content path like /Game or /Game/Characters.");
    // The project's own content only: /Game, and the project's own plugins' mounts -- not /Engine or
    // an installed plugin, which are not this workspace's.
    const mounts = ["Game", ...(await localPluginFiles(project)).map((file) => basename(file).replace(/\.uplugin$/i, ""))];
    if (!mounts.some((m) => root.toLowerCase() === `/${m.toLowerCase()}` || root.toLowerCase().startsWith(`/${m.toLowerCase()}/`))) {
      fail("INVALID_PARAMS", `root is under the project's own content: ${mounts.map((m) => `/${m}`).join(", ")}.`);
    }
    const checks = p.checks ?? CHECKS;
    if (!Array.isArray(checks) || checks.length === 0 || !checks.every((c) => CHECKS.includes(c))) fail("INVALID_PARAMS", `checks is a list from ${CHECKS.join(", ")}.`);
    const number = (value, name, lo, hi) => {
      if (value === undefined) return undefined;
      if (typeof value !== "number" || !Number.isFinite(value) || value < lo || value > hi) fail("INVALID_PARAMS", `${name} is a number from ${lo} to ${hi}.`);
      return value;
    };
    const run = await startEditorScript(request.workspace, {
      project, engine, kind: "audit", label: `Audit ${root} (${checks.join(", ")})`, script: AUDIT_SCRIPT,
      input: {
        root, checks,
        maxTextureSize: number(p.maxTextureSize, "maxTextureSize", 64, 16384),
        lodTriangleThreshold: number(p.lodTriangleThreshold, "lodTriangleThreshold", 1, 10_000_000),
        audioSecondsThreshold: number(p.audioSecondsThreshold, "audioSecondsThreshold", 0, 3600),
        alwaysCook: await alwaysCook(project, engine).catch(() => []),
      },
      details: { root, checks },
    });
    return { run, next: `Poll unreal_content_audit__audit_status with runId ${run.id}; when it has succeeded, read unreal_content_audit__texture_budget, unreal_content_audit__find_unreferenced and unreal_content_audit__redirectors.` };
  },

  async "audit.summary"(request) {
    const { run, report } = await latestAudit(request);
    // The whole category's counts, which the script keeps beside the at-most-2000 items it lists
    // (an older report without them is counted from its list).
    const count = (name) => report.counts?.[name] ?? { total: report[name].length, withProblems: report[name].filter((x) => x.problems?.length).length, kept: report[name].length };
    const capped = Object.entries(report.counts ?? {}).filter(([, c]) => c.kept < c.total).map(([name, c]) => `${name}: ${c.kept} of ${c.total} listed`);
    return {
      run: { id: run.id, finishedAt: run.finishedAt, root: report.root, engine: report.engine },
      assets: report.assetCount,
      ...(report.textureTotals ? { textures: { count: report.textureTotals.count, totalMiB: mib(report.textureTotals.bytes), withProblems: report.textureTotals.withProblems } } : {}),
      ...(report.meshes ? { meshes: { count: count("meshes").total, withProblems: count("meshes").withProblems } } : {}),
      ...(report.sounds ? { sounds: { count: count("sounds").total, withProblems: count("sounds").withProblems } } : {}),
      ...(report.redirectors ? { redirectors: count("redirectors").total } : {}),
      ...(report.unreferenced ? { unreferenced: count("unreferenced").total } : {}),
      ...(capped.length ? { capped: `The audit lists at most 2000 of a kind, the largest or first: ${capped.join("; ")}. Audit a narrower root for the rest.` } : {}),
    };
  },

  async "audit.textures"(request) {
    const p = params(request);
    const { run, report } = await latestAudit(request);
    if (!report.textures) fail("NOT_AUDITED", "That audit did not check textures; run one with checks including \"textures\".");
    // A budget: every texture, biggest first, by default; onlyProblems narrows it to the flagged ones.
    const list = p.onlyProblems === true ? report.textures.filter((t) => t.problems.length) : report.textures;
    const paged = page(list, p, 30);
    // Over every texture when the script counted them all; an older report has only its list.
    const byGroup = {};
    if (report.textureTotals.bytesByLodGroup) for (const [group, bytes] of Object.entries(report.textureTotals.bytesByLodGroup)) byGroup[group] = mib(bytes);
    else for (const t of report.textures) byGroup[t.lodGroup ?? "none"] = Math.round(((byGroup[t.lodGroup ?? "none"] ?? 0) + t.bytes / (1024 * 1024)) * 10) / 10;
    return {
      runId: run.id,
      totalMiB: mib(report.textureTotals.bytes),
      count: report.textureTotals.count,
      withProblems: report.textureTotals.withProblems,
      mibByLodGroup: byGroup,
      textures: paged.items.map((t) => ({ ...t, mib: mib(t.bytes) })),
      ...(paged.truncated ? { truncated: paged.truncated } : {}),
      ...(report.counts?.textures && report.counts.textures.kept < report.counts.textures.total ? { capped: `Only the largest ${report.counts.textures.kept} of ${report.counts.textures.total} textures are listed; the totals cover all of them.` } : {}),
      note: "Sizes are the GPU memory of the mip chain estimated from dimensions, pixel format, and a cube's six faces or an array's or volume's layers (estimated: true where the format or layer count was unknown), not the cooked size on disk.",
    };
  },

  async "audit.meshes"(request) {
    const p = params(request);
    const { run, report } = await latestAudit(request);
    if (!report.meshes) fail("NOT_AUDITED", "That audit did not check meshes.");
    const list = p.onlyProblems === false ? report.meshes : report.meshes.filter((m) => m.problems.length);
    return { runId: run.id, ...(({ items, ...rest }) => ({ meshes: items, ...rest }))(page(list, p)) };
  },

  async "audit.sounds"(request) {
    const p = params(request);
    const { run, report } = await latestAudit(request);
    if (!report.sounds) fail("NOT_AUDITED", "That audit did not check sounds.");
    const list = p.onlyProblems === false ? report.sounds : report.sounds.filter((s) => s.problems.length);
    return { runId: run.id, ...(({ items, ...rest }) => ({ sounds: items, ...rest }))(page(list, p)) };
  },

  async "audit.unreferenced"(request) {
    const p = params(request);
    const { run, report } = await latestAudit(request);
    if (!report.unreferenced) fail("NOT_AUDITED", "That audit did not check references.");
    return { runId: run.id, note: report.unreferencedNote, ...(({ items, ...rest }) => ({ assets: items, ...rest }))(page(report.unreferenced, p)) };
  },

  async "audit.redirectors"(request) {
    const p = params(request);
    const { run, report } = await latestAudit(request);
    if (!report.redirectors) fail("NOT_AUDITED", "That audit did not check redirectors.");
    return {
      runId: run.id,
      ...(({ items, ...rest }) => ({ redirectors: items, ...rest }))(page(report.redirectors, p)),
      ...(report.redirectors.length ? { next: "unreal_content_audit__fix_redirectors resaves their referencers and removes them (it asks first)." } : {}),
    };
  },

  async "redirectors.fix"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Fixing redirectors resaves packages; it needs write access to this workspace.");
    const { project, engine } = await prepare(request);
    const spec = spawnSpec(requireTool(engine, "editorCmd"), [project.file, "-run=ResavePackages", "-fixupredirects", "-autocheckout", "-projectonly", "-unattended", "-nopause", "-nullrhi", "-nosplash", "-NoSound", "-stdout"]);
    const run = await startRun(request.workspace, {
      kind: "fix-redirectors", label: `Fix redirectors in ${project.name}`, projectId: project.id, cwd: project.dir,
      command: spec.command, args: spec.args, argv0: spec.argv0, windowsVerbatimArguments: spec.windowsVerbatimArguments,
      env: toolEnvironment(), exclusive: `project:${project.id}`, details: { engineRoot: engine.root },
    });
    return { run, next: `Poll unreal_content_audit__audit_status with runId ${run.id}; run an audit again afterwards to confirm.` };
  },

  ...runHandlers(KINDS),
};
