import assert from "node:assert/strict";
import { mkdtemp, mkdir, readdir, readFile, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, test } from "node:test";
import { LEGACY_STORAGE_DIR, STORAGE_DIR, migrateLegacyStore } from "./storage.mjs";

const roots = [];
async function workspace() {
  const root = await mkdtemp(join(tmpdir(), "cadre-asset-storage-"));
  roots.push(root);
  return root;
}
afterEach(async () => {
  await Promise.all(roots.splice(0).map((root) => rm(root, { recursive: true, force: true })));
});

async function legacyStore(root, project = "proj-1") {
  await mkdir(join(root, LEGACY_STORAGE_DIR, "projects", project), { recursive: true });
  await writeFile(join(root, LEGACY_STORAGE_DIR, "index.json"), '{"formatVersion":1,"projects":[]}\n');
  await writeFile(join(root, LEGACY_STORAGE_DIR, "projects", project, "project.json"), "{}\n");
}

// "junction" is what Windows can create without privileges; POSIX ignores the type.
const link = (target, path) => symlink(target, path, "junction");

test("moves a legacy store into .cadre and removes the emptied .dsh", async () => {
  const root = await workspace();
  await legacyStore(root);

  assert.deepEqual(await migrateLegacyStore(root), ["projects", "index.json"]);

  assert.equal(await readFile(join(root, STORAGE_DIR, "index.json"), "utf8"), '{"formatVersion":1,"projects":[]}\n');
  assert.deepEqual(await readdir(join(root, STORAGE_DIR, "projects")), ["proj-1"]);
  assert.deepEqual(await readdir(root), [".cadre"]);
});

test("is a no-op for a workspace that never had a legacy store", async () => {
  const root = await workspace();
  assert.deepEqual(await migrateLegacyStore(root), []);
  assert.deepEqual(await readdir(root), []);
});

test("moves into a .cadre/asset-studio the client already created for upload staging", async () => {
  const root = await workspace();
  await legacyStore(root);
  await mkdir(join(root, STORAGE_DIR, ".import-tmp"), { recursive: true });

  assert.deepEqual(await migrateLegacyStore(root), ["projects", "index.json"]);

  assert.deepEqual((await readdir(join(root, STORAGE_DIR))).sort(), [".import-tmp", "index.json", "projects"]);
  assert.deepEqual(await readdir(root), [".cadre"]);
});

test("leaves the whole legacy store alone when the target already holds either entry", async () => {
  for (const present of ["index.json", "projects"]) {
    const root = await workspace();
    await legacyStore(root, "proj-old");
    if (present === "projects") await mkdir(join(root, STORAGE_DIR, "projects", "proj-new"), { recursive: true });
    else { await mkdir(join(root, STORAGE_DIR), { recursive: true }); await writeFile(join(root, STORAGE_DIR, "index.json"), "new\n"); }

    assert.deepEqual(await migrateLegacyStore(root), [], present);

    // Neither half moved: the legacy store is intact, and the target has only what it had.
    assert.deepEqual((await readdir(join(root, LEGACY_STORAGE_DIR))).sort(), ["index.json", "projects"], present);
    assert.deepEqual(await readdir(join(root, STORAGE_DIR)), [present], present);
  }
});

test("leaves other tenants of .dsh alone", async () => {
  const root = await workspace();
  await legacyStore(root);
  await writeFile(join(root, ".dsh", "other.json"), "{}\n");

  await migrateLegacyStore(root);

  assert.deepEqual(await readdir(join(root, ".dsh")), ["other.json"]);
});

test("does not follow a link planted at the legacy store, and moves nothing that is a link", async () => {
  const elsewhere = await workspace();
  await mkdir(join(elsewhere, "projects"));
  await writeFile(join(elsewhere, "index.json"), "{}\n");

  const linkedRoot = await workspace();
  await mkdir(join(linkedRoot, ".dsh"));
  await link(elsewhere, join(linkedRoot, LEGACY_STORAGE_DIR));
  assert.deepEqual(await migrateLegacyStore(linkedRoot), []);
  assert.deepEqual((await readdir(elsewhere)).sort(), ["index.json", "projects"]);
  assert.deepEqual(await readdir(linkedRoot), [".dsh"]);

  const linkedIndex = await workspace();
  await mkdir(join(linkedIndex, LEGACY_STORAGE_DIR, "projects"), { recursive: true });
  await symlink(join(elsewhere, "index.json"), join(linkedIndex, LEGACY_STORAGE_DIR, "index.json"));
  assert.deepEqual(await migrateLegacyStore(linkedIndex), []);
  assert.deepEqual((await readdir(join(linkedIndex, LEGACY_STORAGE_DIR))).sort(), ["index.json", "projects"]);
});

test("does not follow a link planted at the target", async () => {
  const elsewhere = await workspace();
  for (const linked of [".cadre", STORAGE_DIR]) {
    const root = await workspace();
    await legacyStore(root);
    if (linked !== ".cadre") await mkdir(join(root, ".cadre"));
    await link(elsewhere, join(root, linked));

    assert.deepEqual(await migrateLegacyStore(root), [], linked);

    assert.deepEqual((await readdir(join(root, LEGACY_STORAGE_DIR))).sort(), ["index.json", "projects"], linked);
    assert.deepEqual(await readdir(elsewhere), [], linked);
  }
});

test("puts a moved projects directory back when the index cannot follow", async () => {
  const root = await workspace();
  await legacyStore(root);
  const { rename } = await import("node:fs/promises");
  const calls = [];
  const failingIndex = async (from, to) => {
    calls.push([from, to]);
    if (from.endsWith("index.json")) { const error = new Error("disk full"); error.code = "ENOSPC"; throw error; }
    return rename(from, to);
  };

  await assert.rejects(migrateLegacyStore(root, { rename: failingIndex }), { code: "ENOSPC" });

  // projects went over, index failed, projects came back: the legacy store is whole and the target is empty.
  assert.equal(calls.length, 3);
  assert.deepEqual((await readdir(join(root, LEGACY_STORAGE_DIR))).sort(), ["index.json", "projects"]);
  assert.deepEqual(await readdir(join(root, LEGACY_STORAGE_DIR, "projects")), ["proj-1"]);
  assert.deepEqual(await readdir(join(root, STORAGE_DIR)), []);
});
