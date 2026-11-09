import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, mkdir, writeFile, symlink, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { snapshot } from "./snapshot.mjs";
async function fixture(t) {
  const root = await mkdtemp(join(tmpdir(), "cadre-phone-"));
  await mkdir(join(root, "dist"));
  await writeFile(join(root, "dist/index.html"), "<canvas></canvas>");
  t.after(() => rm(root, { recursive: true, force: true }));
  return root;
}
test("freezes bytes and revision; source edits cannot change the captured export", async (t) => {
  const root = await fixture(t),
    one = await snapshot(root, { directory: "dist", entry: "index.html" });
  await writeFile(join(root, "dist/index.html"), "changed");
  assert.equal(one.files.get("index.html").toString(), "<canvas></canvas>");
  assert.notEqual(
    (await snapshot(root, { directory: "dist", entry: "index.html" })).revision,
    one.revision,
  );
});
test("refuses workspace roots, traversal, secret names, links and outside public exports", async (t) => {
  const root = await fixture(t);
  for (const directory of [".", "..", "/tmp", "dist/../dist", ".git", "src"])
    await assert.rejects(snapshot(root, { directory, entry: "index.html" }));
  await writeFile(join(root, "dist/.env"), "secret");
  await assert.rejects(
    snapshot(root, { directory: "dist", entry: "index.html" }),
  );
  await rm(join(root, "dist/.env"));
  await symlink("/etc/passwd", join(root, "dist/data.txt"));
  await assert.rejects(
    snapshot(root, { directory: "dist", entry: "index.html" }),
  );
});
test("contains a redirected public directory rather than following links", async (t) => {
  const root = await fixture(t);
  await symlink(join(root, "dist"), join(root, "public"));
  await assert.rejects(
    snapshot(root, { directory: "public", entry: "index.html" }),
  );
});

test("private JSON names are not admitted merely because their extension is public",async t=>{const root=await fixture(t);await writeFile(join(root,'dist/config-secret.json'),'{}');await assert.rejects(snapshot(root,{directory:'dist',entry:'index.html'}),{code:'UNSAFE_BUILD'})});
