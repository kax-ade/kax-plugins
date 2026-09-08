import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, writeFile, rm, access } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { capture } from "./service.mjs";

test("capture failure closes its server and leaves no pretend reference", async () => {
  const dir = await mkdtemp(join(tmpdir(), "cadre-capture-"));
  try {
    const target = join(dir, "frame.png");
    await writeFile(join(dir, "index.html"), "<h1>Game</h1>");
    await assert.rejects(capture(dir, target, "not-an-endpoint"), /Invalid URL/);
    await assert.rejects(access(target));
  } finally { await rm(dir, { recursive: true }); }
});
