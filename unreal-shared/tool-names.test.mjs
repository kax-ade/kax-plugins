import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

// The agent sees each tool as `<plugin>__<name>` (`crates/cadred/src/agent_tools/mod.rs`), and the
// Unreal tools point at one another by those names in their answers, hints, skill and prompts: "poll
// unreal_build__build_status". A name that does not exist sends an agent looking for a tool it cannot
// call -- which a live session found once ("test_results"). So every mention is checked against the
// manifests here.
const PLUGINS = fileURLToPath(new URL("..", import.meta.url));
const PACKAGES = readdirSync(PLUGINS).filter((d) => d.startsWith("unreal-") && d !== "unreal-shared" && statSync(join(PLUGINS, d, "manifest.json"), { throwIfNoEntry: false })).sort();

function declaredTools() {
  const names = new Set();
  for (const dir of PACKAGES) {
    const manifest = JSON.parse(readFileSync(join(PLUGINS, dir, "manifest.json"), "utf8"));
    const part = manifest.id.replace(/^cadre\./, "").replace(/[.-]/g, "_");
    for (const c of manifest.contributions) for (const t of c.tools ?? []) names.add(`${part}__${t.name}`);
  }
  return names;
}

function textFiles(dir) {
  const out = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (["node_modules", "dist", "fixtures"].includes(name)) continue;
    if (statSync(path).isDirectory()) out.push(...textFiles(path));
    else if (/\.(mjs|ts|json|md)$/.test(name) && !/\.test\./.test(name)) out.push(path);
  }
  return out;
}

test("every unreal_*__* tool a package mentions is a tool some package declares", () => {
  const declared = declaredTools();
  assert.ok(declared.size >= 25, `${declared.size} tools declared`);
  const unknown = [];
  for (const dir of [...PACKAGES, "unreal-shared"]) {
    for (const file of textFiles(join(PLUGINS, dir))) {
      for (const [mention] of readFileSync(file, "utf8").matchAll(/\bunreal_[a-z_]+?__[a-z_]+\b/g)) {
        if (!declared.has(mention)) unknown.push(`${file.slice(PLUGINS.length)}: ${mention}`);
      }
    }
  }
  assert.deepEqual(unknown, []);
});
