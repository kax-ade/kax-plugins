import assert from "node:assert/strict";
import { after, before, test } from "node:test";
import { makeFixture, request } from "../unreal-shared/test-support.mjs";
import { handlers } from "./handlers.mjs";

let fx;
before(async () => { fx = await makeFixture(); });
after(async () => { await fx.cleanup(); });
const call = (op, params) => handlers[op](request(fx, op, params));

test("list_projects finds the .uproject and the engine its setting points at", async () => {
  const { projects } = await call("project.list");
  assert.equal(projects.length, 1);
  assert.equal(projects[0].id, "Game/Game.uproject");
  assert.equal(projects[0].engine.version, "5.7.4");
  assert.equal(projects[0].engine.via, "setting");
});

test("a lone project needs no projectId; a wrong one is refused", async () => {
  const { targets } = await call("target.list");
  assert.deepEqual(targets.map((t) => [t.name, t.type]), [["Game", "Game"], ["GameEditor", "Editor"]]);
  await assert.rejects(call("target.list", { projectId: "../outside.uproject" }), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
  await assert.rejects(call("target.list", { projectId: "Game/Game.txt" }), (e) => e.code === "INVALID_PROJECT");
});

test("list_modules: the project's and its plugins', never Intermediate's", async () => {
  const { modules } = await call("module.list");
  assert.deepEqual(modules.map((m) => `${m.owner}:${m.name}`).sort(), ["Tools:ToolsEditor", "project:Game", "project:GameUtil"]);
  const util = modules.find((m) => m.name === "GameUtil");
  assert.equal(util.undeclared, true, "GameUtil has a Build.cs but the .uproject does not list it");
});

test("module_dependencies resolves each name and names every problem with its line", async () => {
  const result = await call("module.dependencies", { module: "Game" });
  const deps = Object.fromEntries(Object.values(result.dependencies).flat().map((d) => [d.name, d]));
  assert.equal(deps.Core.location, "engine");
  assert.equal(deps.GameUtil.location, "project");
  assert.equal(deps.UnrealEd.conditions[0], "if (Target.bBuildEditor)");
  assert.equal(deps.NoSuchModule.location, "missing");
  assert.equal(deps.FooRuntime.location, "engine-plugin");
  assert.equal(deps.FooRuntime.pluginEnabled, false);
  assert.equal(deps.slatecore.actualName, "SlateCore");
  const problems = result.problems.map((p) => [p.severity, p.module]);
  assert.deepEqual(problems.sort(), [["error", "NoSuchModule"], ["warning", "BarRuntime"], ["warning", "FooRuntime"], ["warning", "slatecore"]].sort(),
    "Bar is enabled by default but the .uproject disables it, so its module is a problem too");
  assert.ok(result.problems.every((p) => Number.isInteger(p.line)));
  assert.deepEqual(result.dependents.map((d) => d.name), ["ToolsEditor"]);
});

test("module_dependencies with transitive follows project modules", async () => {
  const result = await call("module.dependencies", { module: "ToolsEditor", transitive: true });
  assert.deepEqual(result.transitiveProjectModules.map((m) => m.name), ["Game", "GameUtil"]);
});

test("an unknown module is refused with suggestions", async () => {
  await assert.rejects(call("module.dependencies", { module: "Gam" }), (e) => e.code === "MODULE_NOT_FOUND" && /Game/.test(e.message));
});

test("find_module: engine, engine plugin (and whether it is on), and similar names", async () => {
  assert.equal((await call("module.find", { name: "SlateCore" })).match.location, "engine");
  const foo = await call("module.find", { name: "FooRuntime" });
  assert.deepEqual({ plugin: foo.match.plugin, on: foo.match.pluginEnabledInProject }, { plugin: "Foo", on: false });
  const bar = await call("module.find", { name: "BarRuntime" });
  assert.equal(bar.match.pluginEnabledInProject, false, "enabled by default, but this project turns it off");
  const baz = await call("module.find", { name: "BazRuntime" });
  assert.equal(baz.match.pluginEnabledInProject, true, "enabled by default and not mentioned: on");
  const near = await call("module.find", { name: "Slate" });
  assert.ok(near.similar.some((m) => m.name === "SlateCore"));
  assert.equal((await call("module.find", { name: "Nope" })).match, undefined);
});

test("list_plugins: the project's own, engine references, and a missing one", async () => {
  const { plugins } = await call("plugin.list");
  const byName = Object.fromEntries(plugins.map((p) => [p.name, p]));
  assert.equal(byName.Tools.location, "project");
  assert.equal(byName.Missing.location, "missing");
  assert.equal(byName.Bar.location, "engine");
  assert.equal(byName.Bar.reference.enabled, false);
  const problems = await call("plugin.list", { filter: "problems" });
  assert.deepEqual(problems.plugins.map((p) => p.name), ["Missing"]);
});

test("config_get layers engine and project files, and keeps who did what", async () => {
  const map = await call("config.get", { section: "/Script/EngineSettings.GameMapsSettings", key: "gamedefaultmap" });
  assert.deepEqual(map.values, ["/Game/Maps/Main"]);
  assert.deepEqual(map.history.map((h) => h.source), ["engine:BaseEngine.ini", "project:DefaultEngine.ini"]);
  const log = await call("config.get", { section: "Core.Log", key: "LogTemp" });
  assert.deepEqual(log.values, ["Verbose"]);
  const sections = await call("config.get", {});
  assert.ok(sections.sections.some((s) => s.section === "Core.Log"));
  const section = await call("config.get", { section: "core.log" });
  assert.deepEqual(section.values, { LogTemp: "Verbose" });
  await assert.rejects(call("config.get", { category: "../Engine" }), (e) => e.code === "INVALID_PARAMS");
  // Asked in the wrong category: not found, and told where it is.
  const wrong = await call("config.get", { category: "Game", section: "/Script/EngineSettings.GameMapsSettings", key: "GameDefaultMap" });
  assert.equal(wrong.found, false);
  assert.deepEqual(wrong.foundInCategories, ["Engine"]);
  assert.match(wrong.hint, /category: "Engine"/);
});

test("an oversized project file is refused by size, not read into memory (review #8)", async () => {
  const { open, readFile, writeFile } = await import("node:fs/promises");
  const { join } = await import("node:path");
  const buildCs = join(fx.workspace, "Game", "Source", "GameUtil", "GameUtil.Build.cs");
  const original = await readFile(buildCs, "utf8");
  // Sparse: 9 MiB on paper, a few bytes on disk.
  const handle = await open(buildCs, "r+");
  await handle.truncate(9 * 1024 * 1024);
  await handle.close();
  try {
    const { modules } = await call("module.list");
    const util = modules.find((m) => m.name === "GameUtil");
    assert.match(util.error, /more than the \d+ this reads/);
  } finally {
    await writeFile(buildCs, original);
  }
});

test("project_summary gathers the rest for a panel", async () => {
  const summary = await call("project.summary");
  assert.equal(summary.engine.version, "5.7.4");
  assert.deepEqual(summary.plugins.missing, ["Missing"]);
  assert.deepEqual(summary.plugins.disabled, ["Bar"]);
});
