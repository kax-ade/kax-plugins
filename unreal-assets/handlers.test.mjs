import assert from "node:assert/strict";
import { mkdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { startRun } from "../unreal-shared/runs.mjs";
import { makeFixture, request, runMeta } from "../unreal-shared/test-support.mjs";
import { exportStems, handlers, packagePath } from "./handlers.mjs";

// fixtures/export-*.json are what editor/export.py wrote on UE 5.7.4 for a static mesh, the template
// mannequin, one of its animations, a level, a texture, a material, a DataTable and a missing path --
// to glb in the commandlet, and to fbx in the commandlet (where skinned FBX is refused).
let fx;
before(async () => {
  fx = await makeFixture();
  const content = join(fx.workspace, "Game", "Content");
  for (const file of ["Props/SM_Chair.uasset", "Props/Old/SM_Chair.uasset", "Maps/Main.umap", "Characters/SKM_Hero.uasset"]) {
    await mkdir(join(content, file, ".."), { recursive: true });
    await writeFile(join(content, file), "");
  }
  // One of the project's own plugins mounts its content at /<Plugin>.
  await mkdir(join(fx.workspace, "Game", "Plugins", "Kit", "Content", "Meshes"), { recursive: true });
  await writeFile(join(fx.workspace, "Game", "Plugins", "Kit", "Kit.uplugin"), JSON.stringify({ FriendlyName: "Kit" }));
  await writeFile(join(fx.workspace, "Game", "Plugins", "Kit", "Content", "Meshes", "SM_Bolt.uasset"), "");
});
after(async () => { await fx.cleanup(); });
const call = (op, params, options) => handlers[op](request(fx, op, params, options));
const plain = (meta) => meta.args.map((a) => a.replace(/="(.*)"$/, "=$1").replace(/^"(.*)"$/, "$1"));

async function settle(runId) {
  for (let i = 0; i < 100; i += 1) {
    const { run } = await call("run.status", { runId });
    if (!["starting", "running", "cancelling"].includes(run.state)) return run;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("run did not finish");
}

/** A finished export whose output is a recorded one, its files written where it says. */
async function recordedExport(name, { through = fx.workspace } = {}) {
  const out = join(through, "Game", "Saved", "CadreExports");
  const output = JSON.parse((await readFile(new URL(`./fixtures/${name}`, import.meta.url), "utf8")).replaceAll("{OUT}", out.replaceAll("\\", "/")));
  await mkdir(out, { recursive: true });
  for (const entry of output.assets) if (entry.ok) await writeFile(entry.file, Buffer.alloc(entry.bytes));
  const run = await startRun(fx.workspace, {
    kind: "asset-export", label: "Recorded", projectId: fx.projectId, cwd: fx.workspace,
    command: async (runPath) => {
      await writeFile(join(runPath, "output.json"), JSON.stringify(output));
      return { command: process.execPath, args: ["-e", ""] };
    },
  });
  await settle(run.id);
  return run;
}

test("asset paths: package paths and object paths accepted, anything else refused", () => {
  assert.equal(packagePath("/Game/Props/SM_Chair"), "/Game/Props/SM_Chair");
  assert.equal(packagePath("/Game/Props/SM_Chair.SM_Chair"), "/Game/Props/SM_Chair");
  assert.equal(packagePath("/Kit/Meshes/SM_Bolt"), "/Kit/Meshes/SM_Bolt");
  for (const bad of ["Game/Props/SM_Chair", "/Game", "/Game/../x", "C:/Game/x", "/Game/a;b", 7]) assert.equal(packagePath(bad), undefined, String(bad));
});

test("export names: the asset's own, with -2, -3 for a repeated name in one call", () => {
  assert.deepEqual(exportStems(["/Game/Props/SM_Chair", "/Game/Props/Old/SM_Chair", "/Game/Maps/Main", "/Kit/sm_chair"]).map((x) => x.stem), ["SM_Chair", "SM_Chair-2", "Main", "sm_chair-3"]);
});

test("find_assets: Content/ and the project's plugins, by substring and folder; levels marked", async () => {
  const all = await call("assets.find", {});
  assert.deepEqual(all.assets.map((a) => a.asset).sort(), ["/Game/Characters/SKM_Hero", "/Game/Maps/Main", "/Game/Props/Old/SM_Chair", "/Game/Props/SM_Chair", "/Kit/Meshes/SM_Bolt"]);
  assert.equal(all.assets.find((a) => a.asset === "/Game/Maps/Main").level, true);
  assert.deepEqual((await call("assets.find", { query: "chair" })).assets.map((a) => a.asset), ["/Game/Props/Old/SM_Chair", "/Game/Props/SM_Chair"]);
  assert.deepEqual((await call("assets.find", { folder: "/Game/Props/Old/" })).assets.map((a) => a.asset), ["/Game/Props/Old/SM_Chair"]);
  // A folder is a whole path component: /Game/Prop is not /Game/Props.
  assert.equal((await call("assets.find", { folder: "/Game/Prop" })).total, 0);
});

test("export_assets: the commandlet by default; the editor off screen, without XGE, for renderer", async () => {
  const { run, outDir, next } = await call("assets.export", { assets: ["/Game/Props/SM_Chair.SM_Chair", "/Game/Props/Old/SM_Chair"] });
  assert.equal(outDir, "Game/Saved/CadreExports");
  assert.match(next, /unreal_assets__export_status/);
  const meta = await runMeta(fx, run.id);
  const args = plain(meta);
  assert.ok(args.includes("-run=pythonscript") && args.includes("-nullrhi"));
  assert.ok(args.some((a) => a.startsWith("-script=") && a.endsWith("export.py")));
  const input = JSON.parse(await readFile(meta.env.CADRE_UE_IN, "utf8"));
  assert.equal(input.mode, "commandlet");
  assert.deepEqual(input.items.map((i) => [i.asset, i.format, i.base.replaceAll("\\", "/").split("/").slice(-4).join("/")]), [
    ["/Game/Props/SM_Chair", "glb", "Game/Saved/CadreExports/SM_Chair"],
    ["/Game/Props/Old/SM_Chair", "glb", "Game/Saved/CadreExports/SM_Chair-2"],
  ]);
  await settle(run.id);

  const baked = await call("assets.export", { assets: ["/Game/Characters/SKM_Hero"], format: "fbx", renderer: true });
  const bakedArgs = plain(await runMeta(fx, baked.run.id));
  assert.ok(bakedArgs.some((a) => a.startsWith("-ExecutePythonScript=") && a.endsWith("export.py")));
  assert.ok(bakedArgs.includes("-RenderOffScreen") && bakedArgs.includes("-noxgeshadercompile"));
  assert.ok(!bakedArgs.includes("-nullrhi") && !bakedArgs.includes("-run=pythonscript"));
  assert.equal(JSON.parse(await readFile((await runMeta(fx, baked.run.id)).env.CADRE_UE_IN, "utf8")).mode, "editor");
  await settle(baked.run.id);
});

test("export_assets refuses bad input before starting anything", async () => {
  for (const bad of [{}, { assets: [] }, { assets: ["Game/x"] }, { assets: ["/Game/x"], format: "obj" }, { assets: Array.from({ length: 51 }, (_, i) => `/Game/A${i}`) }]) {
    await assert.rejects(call("assets.export", bad), (e) => e.code === "INVALID_PARAMS", JSON.stringify(bad).slice(0, 80));
  }
  await assert.rejects(call("assets.export", { assets: ["/Game/x"] }, { canWrite: false }), (e) => e.code === "FORBIDDEN");
});

test("the export directory is never created through a link out of the workspace", async () => {
  const f2 = await makeFixture();
  try {
    const outside = join(f2.root, "outside");
    await mkdir(outside);
    await mkdir(join(f2.workspace, "Game", "Saved"), { recursive: true });
    let linked = true;
    await symlink(outside, join(f2.workspace, "Game", "Saved", "CadreExports"), "junction").catch(() => { linked = false; });
    if (!linked) return;
    await assert.rejects(handlers["assets.export"](request(f2, "assets.export", { assets: ["/Game/x"] })), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
  } finally {
    await f2.cleanup();
  }
});

test("export_result and list_exports: what was written, what was refused and why", async () => {
  await recordedExport("export-fbx.json");
  await recordedExport("export-glb.json");
  const result = await call("export.result", {});
  assert.equal(result.materialsBaked, false);
  assert.match(result.note, /renderer: true/);
  const byAsset = Object.fromEntries(result.assets.map((a) => [a.asset, a]));
  assert.equal(byAsset["/Game/Characters/Mannequins/Meshes/SKM_Manny_Simple"].file, "Game/Saved/CadreExports/SKM_Manny_Simple.glb");
  assert.equal(byAsset["/Game/Audit/Textures/T_Huge"].format, "png");
  assert.match(byAsset["/Game/Data/DT_ProbeItems"].error, /no glTF export/);
  assert.equal(byAsset["/Game/Nope/Missing"].file, undefined);

  // Runs list newest first: the glb export, then the fbx one before it.
  const fbx = (await call("run.list", {})).runs.filter((r) => r.label === "Recorded").at(-1);
  const fbxResult = await call("export.result", { runId: fbx.id });
  assert.match(fbxResult.assets.find((a) => a.class === "SkeletalMesh").error, /renderer: true/);
  assert.equal(fbxResult.note, undefined, "no baking note when nothing was glTF");

  const { files } = await call("exports.list", {});
  const glb = files.find((f) => f.file === "Game/Saved/CadreExports/SKM_Manny_Simple.glb");
  assert.equal(glb.asset, "/Game/Characters/Mannequins/Meshes/SKM_Manny_Simple");
  assert.equal(glb.class, "SkeletalMesh");
  assert.equal(files.find((f) => f.file.endsWith("SM_NoLOD.fbx")).asset, "/Game/Audit/Meshes/SM_NoLOD");
});

test("an editor that names its exports through a link to the workspace: still the workspace's files", async () => {
  // The editor reports a file by the path it opened the project through; the workspace root is a real
  // path. On macOS every temp directory is behind such a link (`/var`), so this held above too.
  const link = join(fx.root, "ws-link");
  await symlink(fx.workspace, link, "junction");
  try {
    await recordedExport("export-glb.json", { through: link });
    const result = await call("export.result", {});
    const glb = result.assets.find((a) => a.asset === "/Game/Characters/Mannequins/Meshes/SKM_Manny_Simple");
    assert.equal(glb.file, "Game/Saved/CadreExports/SKM_Manny_Simple.glb");
    const { files } = await call("exports.list", {});
    assert.equal(files.find((f) => f.file === "Game/Saved/CadreExports/SKM_Manny_Simple.glb").asset, "/Game/Characters/Mannequins/Meshes/SKM_Manny_Simple");
  } finally {
    await rm(link, { force: true });
  }
});

test("an export target or listed entry that is a link out of the workspace is refused or skipped", async () => {
  const outside = join(fx.root, "outside-exports");
  await mkdir(outside, { recursive: true });
  await writeFile(join(outside, "Secret.glb"), "not yours");
  const out = join(fx.workspace, "Game", "Saved", "CadreExports");
  await mkdir(out, { recursive: true });
  let linked = true;
  await symlink(outside, join(out, "SM_Linked"), "junction").catch(() => { linked = false; });
  if (!linked) return;
  // A glTF goes into SM_Linked/ -- which leads outside.
  await assert.rejects(call("assets.export", { assets: ["/Game/Props/SM_Linked"], format: "gltf" }), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
  const { files } = await call("exports.list", {});
  assert.ok(!files.some((f) => f.file.includes("SM_Linked") || f.file.includes("Secret")), JSON.stringify(files));
});
