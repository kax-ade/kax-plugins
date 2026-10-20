import assert from "node:assert/strict";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { runsDir, startRun } from "../unreal-shared/runs.mjs";
import { makeFixture, request, runMeta } from "../unreal-shared/test-support.mjs";
import { handlers } from "./handlers.mjs";

// fixtures/audit-report.json is what editor/audit.py wrote for a UE 5.7.4 project holding an 8192²
// texture, a non-power-of-two one, a one-LOD mesh, a sound and an unreferenced texture.
let fx;
before(async () => { fx = await makeFixture(); });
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

/** A finished audit whose output is `report`, as if the editor had written it. */
async function recordedAudit(report) {
  const run = await startRun(fx.workspace, {
    kind: "audit", label: "Recorded audit", projectId: fx.projectId, cwd: fx.workspace,
    command: async (runPath) => {
      await writeFile(join(runPath, "output.json"), JSON.stringify(report));
      return { command: process.execPath, args: ["-e", ""] };
    },
  });
  await settle(run.id);
  return run;
}

test("before any audit, every read tool says how to get one", async () => {
  await assert.rejects(call("audit.textures", {}), (e) => e.code === "NO_AUDIT" && /unreal_content_audit__run_audit/.test(e.message));
});

test("run_audit: the Python commandlet, the script, parameters in the run's input file", async () => {
  // The project's packaging settings name a directory always cooked: never "unreferenced".
  await mkdir(join(fx.workspace, "Game", "Config"), { recursive: true });
  await writeFile(join(fx.workspace, "Game", "Config", "DefaultGame.ini"), "[/Script/UnrealEd.ProjectPackagingSettings]\n+DirectoriesToAlwaysCook=(Path=\"/Game/Data\")\n");
  const { run, next } = await call("audit.start", { root: "/Game/Art", maxTextureSize: 2048 });
  assert.match(next, /unreal_content_audit__audit_status/);
  const meta = await runMeta(fx, run.id);
  const args = plain(meta);
  assert.ok(args.includes("-run=pythonscript"));
  assert.ok(args.some((a) => a.startsWith("-script=") && a.endsWith("audit.py")));
  assert.ok(args.includes("-nullrhi") && args.includes("-EnablePlugins=PythonScriptPlugin"));
  assert.match(meta.env.CADRE_UE_IN, /input\.json$/);
  assert.match(meta.env.CADRE_UE_OUT, /output\.json$/);
  const input = JSON.parse(await readFile(meta.env.CADRE_UE_IN, "utf8"));
  assert.deepEqual({ root: input.root, max: input.maxTextureSize, cook: input.alwaysCook }, { root: "/Game/Art", max: 2048, cook: ["/Game/Data"] });
  await settle(run.id);
});

test("run_audit refuses bad parameters and a caller without write access", async () => {
  await assert.rejects(call("audit.start", { root: "C:/Windows" }), (e) => e.code === "INVALID_PARAMS");
  await assert.rejects(call("audit.start", { checks: ["textures", "everything"] }), (e) => e.code === "INVALID_PARAMS");
  await assert.rejects(call("audit.start", { maxTextureSize: 1e9 }), (e) => e.code === "INVALID_PARAMS");
  await assert.rejects(call("audit.start", {}, { canWrite: false }), (e) => e.code === "FORBIDDEN");
  await assert.rejects(call("redirectors.fix", {}, { canWrite: false }), (e) => e.code === "FORBIDDEN");
});

test("the read tools answer from the newest finished audit", async () => {
  const report = JSON.parse(await readFile(new URL("./fixtures/audit-report.json", import.meta.url), "utf8"));
  await recordedAudit(report);
  const summary = await call("audit.summary", {});
  assert.deepEqual({ textures: summary.textures.count, flagged: summary.textures.withProblems, unreferenced: summary.unreferenced }, { textures: 4, flagged: 2, unreferenced: 2 });
  const budget = await call("audit.textures", {});
  assert.equal(budget.textures[0].path, "/Game/Audit/Textures/T_Huge", "biggest first");
  assert.equal(budget.textures[0].mib, 42.7);
  assert.equal(budget.textures.length, 4, "a budget lists every texture by default");
  assert.deepEqual((await call("audit.textures", { onlyProblems: true })).textures.map((t) => t.path), ["/Game/Audit/Textures/T_Huge", "/Game/Audit/Textures/T_NonPow2"]);
  assert.deepEqual((await call("audit.unreferenced", {})).assets.map((a) => a.path), ["/Game/Audit/Sounds/S_Tone", "/Game/Audit/Textures/T_Orphan"]);
  assert.equal((await call("audit.unreferenced", { path: "/Game/Audit/Textures" })).assets.length, 1);
  assert.equal((await call("audit.meshes", {})).meshes[0].problems[0], "one LOD for 48 triangles");
});

test("redirectors are listed with their referencers, and a fix is offered", async () => {
  await recordedAudit({ root: "/Game", assetCount: 2, checks: ["redirectors"], redirectors: [
    { path: "/Game/Old/T_Moved", referencers: ["/Game/Materials/M_A"], target: "/Game/New/T_Moved.T_Moved" },
  ] });
  const answer = await call("audit.redirectors", {});
  assert.equal(answer.redirectors[0].target, "/Game/New/T_Moved.T_Moved");
  assert.match(answer.next, /unreal_content_audit__fix_redirectors/);
  await assert.rejects(call("audit.textures", {}), (e) => e.code === "NOT_AUDITED", "the newest audit did not check textures");
});

test("fix_redirectors runs the engine's ResavePackages commandlet on the project only", async () => {
  const { run } = await call("redirectors.fix", {});
  const args = plain(await runMeta(fx, run.id));
  for (const flag of ["-run=ResavePackages", "-fixupredirects", "-projectonly"]) assert.ok(args.includes(flag), flag);
  await settle(run.id);
  void runsDir;
});

test("review fixes: the root is the project's own content; a capped list still reports its whole count", async () => {
  for (const root of ["/Engine", "/Engine/Basic", "/SomeInstalledPlugin"]) {
    await assert.rejects(call("audit.start", { root }), (e) => e.code === "INVALID_PARAMS" && /\/Game/.test(e.message), root);
  }
  const textures = Array.from({ length: 3 }, (_, i) => ({ path: `/Game/T${i}`, class: "Texture2D", width: 64, height: 64, format: "DXT1", mips: true, bytes: 1048576, estimated: false, lodGroup: "TEXTUREGROUP_World", problems: [] }));
  await recordedAudit({
    root: "/Game", assetCount: 5003, checks: ["textures", "redirectors"], textures,
    textureTotals: { count: 5000, bytes: 5000 * 1048576, withProblems: 0, bytesByLodGroup: { TEXTUREGROUP_World: 5000 * 1048576 } },
    redirectors: [{ path: "/Game/R0", referencers: [], target: "/Game/X" }],
    counts: { textures: { total: 5000, withProblems: 0, kept: 3 }, redirectors: { total: 2500, withProblems: 0, kept: 1 } },
  });
  const summary = await call("audit.summary", {});
  assert.equal(summary.redirectors, 2500, "the whole count, not the listed one");
  assert.match(summary.capped, /redirectors: 1 of 2500 listed/);
  const budget = await call("audit.textures", {});
  assert.equal(budget.mibByLodGroup.TEXTUREGROUP_World, 5000, "every texture's bytes, not only the listed ones'");
  assert.match(budget.capped, /3 of 5000/);
});
