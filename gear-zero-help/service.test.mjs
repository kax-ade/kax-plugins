import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, writeFile, rm, access } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { capture, watchLanguageReads } from "./service.mjs";
import { runInNewContext } from "node:vm";

test("lang detection requires an executed read of the incoming query", () => {
  const context = { URLSearchParams: class extends URLSearchParams {}, window: {}, location: { search: "?lang=en" } };
  runInNewContext(`(${watchLanguageReads.toString()})()`, context);
  const incoming = new context.URLSearchParams("lang=en");
  assert.equal(context.window.__gearZeroLangRead, false, "an entry or declaration cannot pass");
  incoming.get("other");
  new context.URLSearchParams("lang=zh").get("lang");
  assert.equal(context.window.__gearZeroLangRead, false, "unrelated reads cannot pass");
  assert.equal(incoming.get("lang"), "en", "the probe preserves the original return value");
  assert.equal(context.window.__gearZeroLangRead, true);
});

test("capture failure closes its server and leaves no pretend reference", async () => {
  const dir = await mkdtemp(join(tmpdir(), "cadre-capture-"));
  try {
    const target = join(dir, "frame.png");
    await writeFile(join(dir, "index.html"), "<h1>Game</h1>");
    await assert.rejects(capture(dir, target, "not-an-endpoint"), /Invalid URL/);
    await assert.rejects(access(target));
  } finally { await rm(dir, { recursive: true }); }
});
