/**
 * `cadre.unreal-assets`: Unreal assets exported to GLB, glTF or FBX by **the editor's own
 * exporters**, so they can be looked at in the existing 3D previewer (`cadre.3d-previewer`) instead
 * of a second renderer (gear-cadre-plugins#15, Tier 2).
 *
 * An export is a logged run of `editor/export.py` in the editor's Python commandlet -- or, with
 * `renderer: true`, in the editor off screen, because two things need a renderer the commandlet does
 * not have: baking a material into glTF textures, and FBX of a skeletal mesh or animation (the
 * exporter builds a skinned component, which asserts without one and kills the run). Files land in the project's `Saved/CadreExports/`, flat, by
 * asset name: inside the workspace, so the previewer's own workspace scan lists them, and in
 * `Saved/`, which source control ignores. The editor reads the assets; nothing here parses or writes a `.uasset`.
 */
import { lstat, readdir, realpath, stat } from "node:fs/promises";
import { basename, dirname, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { readScriptOutput, startEditorScript } from "../unreal-shared/editor-script.mjs";
import { resolveEngine } from "../unreal-shared/engine.mjs";
import { localPluginFiles } from "../unreal-shared/project.mjs";
import { runHandlers } from "../unreal-shared/run-handlers.mjs";
import { listRuns, runsDir } from "../unreal-shared/runs.mjs";
import { fail, fencedMkdir, inside, resolveProject, toWorkspaceRelative, walk, workspaceRoot } from "../unreal-shared/workspace.mjs";

export const KINDS = ["asset-export"];
export const FORMATS = ["glb", "gltf", "fbx"];
/** `/Game/Props/SM_Chair`, or the object path `/Game/Props/SM_Chair.SM_Chair` the editor copies. */
const ASSET_PATH = /^\/[A-Za-z0-9_][A-Za-z0-9_-]*(?:\/[A-Za-z0-9_][A-Za-z0-9_ .-]*)+$/;
const MAX_ASSETS = 50;
const EXPORT_DIR = ["Saved", "CadreExports"];
const HERE = dirname(fileURLToPath(import.meta.url));
const EXPORT_SCRIPT = join(HERE, "editor", "export.py");
const params = (request) => request.body?.params ?? {};
/** A path as a map key: the script reports Windows paths, which compare case-insensitively. */
const fileKey = (path) => (process.platform === "win32" ? resolve(path).toLowerCase() : resolve(path));

/** A package path from what a person or the editor may paste: the object-name suffix dropped. */
export function packagePath(value) {
  if (typeof value !== "string" || !ASSET_PATH.test(value) || value.includes("..")) return undefined;
  const last = value.lastIndexOf("/");
  const dot = value.indexOf(".", last);
  return dot === -1 ? value : value.slice(0, dot);
}

/**
 * The name each asset is written under: the asset's own, flat in the export directory, with `-2`,
 * `-3`... when two assets in one call share one. The script adds the extension once it knows the
 * class: the format's, `.png` for a texture, and for glTF `<stem>/<stem>.gltf` -- a directory of
 * its own, because glTF brings its buffers and images beside it.
 */
export function exportStems(assets) {
  const used = new Map();
  return assets.map((asset) => {
    const name = asset.slice(asset.lastIndexOf("/") + 1);
    const key = name.toLowerCase();
    const n = (used.get(key) ?? 0) + 1;
    used.set(key, n);
    return { asset, stem: n === 1 ? name : `${name}-${n}` };
  });
}

/** The content roots: `/Game` is `Content/`, and each of the project's own plugins mounts at `/<Plugin>`. */
async function contentRoots(project) {
  const roots = [{ mount: "/Game", dir: join(project.dir, "Content") }];
  for (const file of await localPluginFiles(project)) {
    roots.push({ mount: `/${basename(file).replace(/\.uplugin$/i, "")}`, dir: join(dirname(file), "Content") });
  }
  return roots;
}

async function prepare(request) {
  const project = await resolveProject(request.workspace, params(request).projectId);
  const engine = await resolveEngine(project, request.body?.config ?? {});
  return { project, engine };
}

export const handlers = {
  async "assets.find"(request) {
    const p = params(request);
    const project = await resolveProject(request.workspace, p.projectId);
    const query = typeof p.query === "string" ? p.query.toLowerCase() : "";
    const folder = typeof p.folder === "string" ? p.folder.replace(/\/+$/, "") : "";
    const limit = Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, 1000)) : 100;
    const found = [];
    let truncated = false;
    for (const root of await contentRoots(project)) {
      const { files, truncated: cut } = await walk(root.dir, (name) => /\.(uasset|umap)$/i.test(name), { maxDepth: 16, skip: new Set([".git", "__externalactors__", "__externalobjects__"]) });
      truncated ||= cut;
      for (const file of files) {
        const path = `${root.mount}/${relative(root.dir, file).split(sep).join("/").replace(/\.(uasset|umap)$/i, "")}`;
        if (folder && !(path === folder || path.startsWith(`${folder}/`))) continue;
        if (query && !path.toLowerCase().includes(query)) continue;
        found.push({ asset: path, ...(/\.umap$/i.test(file) ? { level: true } : {}) });
      }
    }
    return {
      projectId: project.id,
      assets: found.slice(0, limit),
      total: found.length,
      ...(found.length > limit || truncated ? { truncated: true } : {}),
      note: "Paths come from the files under Content/; an asset's class is known once it is exported (export_assets reports it).",
    };
  },

  async "assets.export"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Exporting starts the editor on the project and writes files into it; it needs write access to this workspace.");
    const p = params(request);
    const format = p.format ?? "glb";
    if (!FORMATS.includes(format)) fail("INVALID_PARAMS", `format is ${FORMATS.join(", ")}.`);
    if (!Array.isArray(p.assets) || p.assets.length === 0 || p.assets.length > MAX_ASSETS) fail("INVALID_PARAMS", `assets is a list of 1 to ${MAX_ASSETS} content paths, like /Game/Props/SM_Chair.`);
    const assets = p.assets.map(packagePath);
    const bad = p.assets.filter((_, i) => !assets[i]);
    if (bad.length) fail("INVALID_PARAMS", `Not content paths: ${bad.slice(0, 5).map((b) => JSON.stringify(b)).join(", ")}. Use paths like /Game/Props/SM_Chair (find_assets lists them).`);
    const renderer = p.renderer === true;
    const { project, engine } = await prepare(request);
    const outRel = toWorkspaceRelative(project.root, join(project.dir, ...EXPORT_DIR));
    const out = await fencedMkdir(request.workspace, outRel);
    const items = exportStems(assets).map(({ asset, stem }) => ({ asset, format, base: join(out, stem) }));
    // The editor writes where it is told and follows links on the way: a target that is already a
    // link -- `X.glb`, or the `X/` directory a glTF goes into -- could send it out of the workspace.
    for (const { base } of items) {
      for (const target of [base, ...["glb", "gltf", "fbx", "png"].map((ext) => `${base}.${ext}`)]) {
        if ((await lstat(target).catch(() => undefined))?.isSymbolicLink()) {
          fail("PATH_OUTSIDE_WORKSPACE", `${toWorkspaceRelative(project.root, target)} is a link; remove it before exporting there.`);
        }
      }
    }
    const run = await startEditorScript(request.workspace, {
      project, engine, kind: "asset-export", script: EXPORT_SCRIPT, mode: renderer ? "editor" : "commandlet",
      label: `Export ${assets.length === 1 ? assets[0] : `${assets.length} assets`} to ${format}${renderer ? " (renderer)" : ""}`,
      input: { items, mode: renderer ? "editor" : "commandlet" },
      details: { format, count: assets.length, renderer, outDir: outRel },
    });
    return {
      run,
      outDir: outRel,
      next: `Poll unreal_assets__export_status with runId ${run.id} (${renderer ? "about half a minute: the editor starts off screen" : "seconds"}), then unreal_assets__export_result for the files, which open in the 3D Asset Studio.`,
    };
  },

  async "exports.list"(request) {
    const p = params(request);
    const project = await resolveProject(request.workspace, p.projectId);
    const dir = join(project.dir, ...EXPORT_DIR);
    const runs = (await listRuns(await runsDir(request.workspace), { kind: "asset-export" })).filter((r) => r.projectId === project.id);
    // Newest run first, so a file exported twice is attributed to the export that wrote it last.
    const source = new Map();
    for (const run of runs) {
      const output = await readScriptOutput(request.workspace, run).catch(() => undefined);
      for (const entry of output?.assets ?? []) {
        if (!entry.ok || !entry.file) continue;
        // Keyed by the real path, which is what the listing below walks: the editor names a file by the
        // path it opened the project through.
        const key = fileKey(await realpath(entry.file).catch(() => entry.file));
        if (!source.has(key)) source.set(key, { asset: entry.asset, class: entry.class, runId: run.id, materialsBaked: output.materialsBaked });
      }
    }
    const files = [];
    // Listed only where it really is inside the workspace, and no link under it is followed.
    const real = await realpath(dir).catch(() => undefined);
    const entries = real && inside(await workspaceRoot(request.workspace), real) ? await readdir(real, { withFileTypes: true }).catch(() => []) : [];
    for (const entry of entries) {
      if (entry.isSymbolicLink()) continue;
      const path = entry.isDirectory() ? join(dir, entry.name, `${entry.name}.gltf`) : join(dir, entry.name);
      if (!(await lstat(path).catch(() => undefined))?.isFile()) continue;
      const info = await stat(path);
      files.push({ file: toWorkspaceRelative(project.root, path), bytes: info.size, modified: new Date(info.mtimeMs).toISOString(), ...(source.get(fileKey(path)) ?? {}) });
    }
    files.sort((a, b) => b.modified.localeCompare(a.modified));
    return { projectId: project.id, outDir: toWorkspaceRelative(project.root, dir), files };
  },

  async "export.result"(request) {
    const p = params(request);
    const runs = await listRuns(await runsDir(request.workspace), { kind: "asset-export" });
    const run = p.runId ? runs.find((r) => r.id === p.runId) : runs[0];
    if (!run) fail("NO_EXPORT", "No export yet. Start one with unreal_assets__export_assets.");
    const output = await readScriptOutput(request.workspace, run);
    const root = (await resolveProject(request.workspace, run.projectId).catch(() => undefined))?.root;
    return {
      run: { id: run.id, state: run.state },
      mode: output.mode,
      materialsBaked: output.materialsBaked,
      ...(output.materialsBaked || !output.assets.some((a) => a.ok && (a.format === "glb" || a.format === "gltf")) ? {} : { note: "Materials were not baked: glTF carries what each material's textures give directly. Export again with renderer: true for the look the editor renders." }),
      // The root is a real path; the editor names the file by the path it opened the project through,
      // which may run through a link (macOS's `/var` is one), so the file is resolved before it is made
      // relative. A file already gone keeps the path the editor gave.
      assets: await Promise.all(output.assets.map(async ({ trace, ...entry }) => ({
        ...entry,
        ...(root && entry.file ? { file: toWorkspaceRelative(root, await realpath(entry.file).catch(() => entry.file)) } : {}),
        ...(trace && !entry.ok ? { trace } : {}),
      }))),
    };
  },

  ...runHandlers(KINDS),
};
