import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { BUILTIN_RECIPES, emptyLibrary, editEntry, importLibrary, importSkill, prepareRun, recipesForFailure, type Library } from "./model.js";
const create = (library: Library, kind: string, patch: Record<string, unknown>) => editEntry(library, { kind, ...patch }, () => `id-${library.entries.length}`);
test("import refuses genre names that collide after normalization without changing the library", () => {
  const library = emptyLibrary();
  assert.throws(() => importLibrary(library, JSON.stringify({ version: 1, entries: [{ kind: "flow", title: "Flow", body: "Instructions", focuses: { puzzle: "First", "puzzle\n": "Second" } }] }), () => "id"), /distinct/);
  assert.deepEqual(library.entries, []);
});
test("the opaque export frame declares its required download permission", () => {
  const manifest = JSON.parse(readFileSync(new URL("./manifest.json", import.meta.url), "utf8")) as { permissions: string[] };
  assert.ok(manifest.permissions.includes("downloads"));
});
test("non-string imported kinds cannot become invisible saved items", () => {
  const library = emptyLibrary();
  assert.throws(() => importLibrary(library, JSON.stringify({ version: 1, entries: [{ kind: ["lesson"], title: "Hidden", body: "Unreachable" }] }), () => "id"));
  assert.deepEqual(library.entries, []);
});
test("snapshots freeze the selected genre and enabled skill text across later edits", () => {
  const library = emptyLibrary();
  create(library, "flow", { title: "Test flow", body: "Check the playable", focuses: { puzzle: "Keep the rules readable" } });
  create(library, "skill", { title: "Camera", body: "Keep motion stable", description: "Camera changes", enabled: true });
  create(library, "skill", { title: "Hidden", body: "DO NOT INCLUDE", description: "Off", enabled: false });
  create(library, "lesson", { title: "User lesson", body: "Preserve my old finding" });
  const run = prepareRun(library, { flowId: "id-0", genre: "puzzle", task: "Improve the board", project: "/games/board" }, () => "run-1");
  assert.match(run.prompt, /Keep the rules readable/); assert.match(run.prompt, /Keep motion stable/);
  assert.match(run.prompt, /Preserve my old finding/); assert.doesNotMatch(run.prompt, /DO NOT INCLUDE/);
  library.entries[0]!.body = "EDITED";
  assert.doesNotMatch(run.prompt, /EDITED/); assert.equal(run.flow.body, "Check the playable");
  assert.equal(run.status, "prepared");
});
test("recipe retrieval requires a failure, scopes projects and never changes lessons or statistics", () => {
  const library = emptyLibrary();
  create(library, "recipe", { title: "Ground contact", body: "Inspect the contact", tags: ["ground", "contact"], check: "feet-grounded" });
  create(library, "recipe", { title: "Other game", body: "PRIVATE", tags: ["ground", "contact"], project: "/games/other", check: "feet-grounded" });
  create(library, "recipe", { title: "Retired", body: "OLD", tags: ["ground", "contact"], retired: true });
  const before = JSON.stringify(library);
  assert.deepEqual(recipesForFailure(library, { defect: "ground", project: "/games/a" }), []);
  assert.equal(recipesForFailure(library, { defect: "ground contact", project: "/games/a" }).length, 1);
  assert.equal(recipesForFailure(library, { check: "feet-grounded", project: "/games/a" }).length, 1);
  assert.deepEqual(recipesForFailure(library, { project: "/games/a" }), []);
  assert.equal(JSON.stringify(library), before);
});
test("imports append independently and preserve every existing user lesson", () => {
  const library = emptyLibrary(); create(library, "lesson", { title: "Prior lesson", body: "Never erase me" });
  const before = structuredClone(library.entries[0]);
  importLibrary(library, JSON.stringify({ version: 1, entries: [{ kind: "lesson", title: "Imported", body: "Keep this too" }] }), () => "new-id");
  assert.deepEqual(library.entries[0], before); assert.equal(library.entries.length, 2);
  assert.throws(() => importLibrary(library, '{"version":2}', () => "x"), /version/);
  const saved = JSON.stringify(library);
  assert.throws(() => importLibrary(library, JSON.stringify({ version: 1, entries: [{ kind: "lesson", title: "Good", body: "one" }, { kind: "script" }] }), () => "x"));
  assert.equal(JSON.stringify(library), saved);
});
test("Markdown skill imports retain references and reject executable or hidden paths", () => {
  const main = "---\nname: camera\ndescription: Camera work\n---\nRead references/camera.md";
  const skill = importSkill([{ path: "camera/SKILL.md", body: main }, { path: "camera/references/camera.md", body: "Stable framing" }]);
  assert.equal(skill.files?.["references/camera.md"], "Stable framing"); assert.equal(skill.title, "camera");
  for (const path of ["camera/scripts/run.sh", "camera/../secret.md", "camera/.private.md"]) {
    assert.throws(() => importSkill([{ path: "camera/SKILL.md", body: main }, { path, body: "bad" }]));
  }
  assert.throws(() => importSkill([{ path: "SKILL.md", body: main.replace("description: Camera work", "description: x\nallowed-tools: Bash") }]), /front matter/);
});
test("exported backups restore frozen snapshots as well as authored content", () => {
  const first = emptyLibrary(); create(first, "lesson", { title: "A lesson", body: "Persist this" });
  const run = prepareRun(first, { flowId: "builtin-playable", project: "/games/a", task: "Try the input" }, () => "original");
  const restored = emptyLibrary(); let id = 0;
  importLibrary(restored, JSON.stringify(first), () => `import-${++id}`);
  assert.equal(restored.runs[0]?.prompt, run.prompt); assert.equal(restored.entries[0]?.body, "Persist this");
  assert.notEqual(restored.runs[0]?.id, run.id);
});
test("starter recipes enter frozen prompts only for an explicit matching failure", () => {
  const library = emptyLibrary(), input = { flowId: "builtin-playable", project: "/games/a", task: "Improve the input" };
  const normal = prepareRun(library, input, () => "normal");
  assert.equal(normal.recipes.length, 0);
  for (const recipe of BUILTIN_RECIPES) assert.ok(!normal.prompt.includes(recipe.body));
  const failed = prepareRun(library, { ...input, check: "input-feedback" }, () => "failed");
  assert.deepEqual(failed.recipes.map(recipe => recipe.id), ["builtin-input-feedback"]);
  assert.ok(failed.prompt.includes(BUILTIN_RECIPES[0]!.body));
  assert.ok(!failed.prompt.includes(BUILTIN_RECIPES[1]!.body));
});
