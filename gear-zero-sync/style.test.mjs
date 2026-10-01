// The Gear Zero frames take their palette from CADRE (the init's `tokens` and every
// `cadre-plugin-bridge.tokens` push), not from a copy of their own. Held here because
// `gear-zero-shared/` is not a package and runs no tests; this package builds from it.
import assert from "node:assert/strict";
import { readdir, readFile } from "node:fs/promises";
import { test } from "node:test";

const plugins = new URL("../", import.meta.url);
const shared = new URL("gear-zero-shared/style.css", plugins);
/** A literal colour: a hex value or a colour function. System colours and `var()` are not literals. */
const LITERAL = /#[0-9a-f]{3,8}\b|\b(?:oklch|oklab|lch|lab|rgba?|hsla?|hwb)\(/gi;
/** The colours CADRE pushes (`PLUGIN_FRAME_TOKEN_NAMES.colors` in gear-cadre's `pluginTokens.ts`). */
const HOST_COLORS = ["background", "foreground", "card", "card-foreground", "primary", "primary-foreground",
  "secondary", "secondary-foreground", "muted", "muted-foreground", "accent", "accent-foreground", "border",
  "input", "ring", "color-ok", "color-warn"];

async function rootBlock() {
  const css = await readFile(shared, "utf8");
  const start = css.indexOf(":root {");
  const end = css.indexOf("\n}\n", start);
  assert.ok(start >= 0 && end > start, "style.css opens with a :root block");
  return { css, root: css.slice(start, end), rest: css.slice(end) };
}

const declarations = (block) => new Map([...block.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/(--[a-z0-9-]+)\s*:\s*([^;]+);/g)].map(([, name, value]) => [name, value.trim()]));

test("the shared stylesheet carries no private palette for a token CADRE pushes", async () => {
  const declared = declarations((await rootBlock()).root);
  for (const name of HOST_COLORS) {
    const value = declared.get(`--${name}`);
    if (value === undefined) continue;
    // A host that sends no tokens gets the platform's system colours, never a copy of a CADRE palette.
    assert.equal(value.match(LITERAL), null, `--${name} is a literal colour (${value}); the host's token replaces it`);
  }
});

test("the frame's own colour names derive from the host's tokens", async () => {
  const declared = declarations((await rootBlock()).root);
  for (const name of ["--success", "--success-soft", "--sidebar", "--shadow-subtle"]) {
    const value = declared.get(name);
    assert.ok(value, `${name} is still declared: the rules below use it`);
    assert.match(value, /var\(--/, `${name} is derived from a host token`);
    assert.equal(value.match(LITERAL), null, `${name} has a colour of its own (${value})`);
  }
});

test("no rule outside :root paints a literal colour, which would ignore the host's theme", async () => {
  const { rest } = await rootBlock();
  assert.deepEqual(rest.match(LITERAL) ?? [], []);
  // `white` on `var(--primary)` is unreadable under a theme whose primary is light (Gear Zero dark).
  assert.deepEqual(rest.match(/(?<![-\w])(?:white|black)(?![-\w])/gi) ?? [], []);
});

test("every frame that loads the stylesheet follows the host theme", async () => {
  // Discovered rather than listed, so a new entry that imports the stylesheet is held to this too.
  const entries = [];
  for (const dir of await readdir(plugins, { withFileTypes: true })) {
    if (!dir.isDirectory() || dir.name.startsWith(".") || dir.name === "node_modules") continue;
    for (const file of await readdir(new URL(`${dir.name}/`, plugins))) {
      if (!/\.(?:ts|tsx)$/.test(file)) continue;
      const source = await readFile(new URL(`${dir.name}/${file}`, plugins), "utf8");
      if (/import\s+["'][^"']*gear-zero-shared\/style\.css["']/.test(source)) entries.push([`${dir.name}/${file}`, source]);
    }
  }
  assert.ok(entries.length >= 3, `found the entries that load the stylesheet: ${entries.map(([name]) => name)}`);
  for (const [name, source] of entries) {
    assert.match(source, /followHostTheme\(bridge\)/, `${name} loads the token-less stylesheet but never applies the host's tokens`);
  }
});
