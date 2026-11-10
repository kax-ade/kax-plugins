import { test } from "node:test";
import assert from "node:assert/strict";
import { folderName, parseManifest, starterFiles, visibleGames, type GameManifestV1, type Starter } from "./model.js";
const manifest: GameManifestV1 = { version: 1, id: "game-1", title: "Rain <garden>", engine: "godot", notes: "NOTES.md", references: [], origin: { kind: "adopted" } };
test("shared G11 manifest retains its stable identity and archive provenance", () => {
  const idea = { ...manifest, origin: { kind: "idea", ideaId: "idea-1", archive: ".cadre-idea.json" } }; assert.deepEqual(parseManifest(JSON.stringify(idea)), idea);
});
test("manifest rejects unsupported versions, invalid identities and escaping paths", () => {
  for (const changed of [{ version: 2 }, { id: "../../escape" }, { notes: "../NOTES.md" }, { notes: "/outside" }, { origin: { kind: "idea", ideaId: "i", archive: "../archive" } }, { references: [{ id: "r", path: "C:/secret", caption: "x" }] }]) assert.throws(() => parseManifest(JSON.stringify({ ...manifest, ...changed })));
});
test("all four starters are original dependency-free file sets with shared manifest", () => {
  for (const starter of ["godot-2d", "godot-3d", "web-2d", "web-3d"] as Starter[]) {
    const files = starterFiles(starter, manifest); assert.ok(files["NOTES.md"]); assert.deepEqual(JSON.parse(files[".cadre-game.json"]!), manifest);
    assert.equal(Object.keys(files).some(path => path.includes("..") || path.startsWith("/")), false);
    assert.equal(Object.values(files).some(value => /https?:\/\//.test(value)), false);
    if (starter.startsWith("godot")) { assert.ok(files["main.tscn"]!.includes(starter.endsWith("3d") ? "Node3D" : "Node2D")); assert.ok(files["main.gd"]); }
    else { assert.ok(files["index.html"]!.includes("Rain &lt;garden&gt;")); assert.ok(files["game.js"]!.includes(starter.endsWith("3d") ? 'getContext("webgl")' : 'getContext("2d")')); }
  }
});
test("fresh folder names cannot contain user path segments", () => { assert.equal(folderName("../../Rain garden", "id-one"), "Rain-garden-id-one"); assert.equal(folderName("游戏", "id-two"), "game-id-two"); });
test("search includes paths, pinning is stable, and unlisted cards are separate", () => {
  const games = [{ id: "a", path: "/games/a", title: "First", engine: "web" as const, pinned: false, unlisted: false }, { id: "b", path: "/garden/b", title: "Second", engine: "godot" as const, pinned: true, unlisted: false }, { id: "c", path: "/old/c", title: "Third", engine: "web" as const, pinned: true, unlisted: true }];
  assert.deepEqual(visibleGames({ revision: 1, games }, "").map(game => game.id), ["b", "a"]); assert.deepEqual(visibleGames({ revision: 1, games }, "garden").map(game => game.id), ["b"]); assert.deepEqual(visibleGames({ revision: 1, games }, "", true).map(game => game.id), ["c"]);
});
