/**
 * An Unreal project as text: its targets, modules, plugins and their dependencies, read from
 * `.uproject`, `Source/**`, `Plugins/**` and -- for anything the project names but does not contain --
 * the engine it builds with. No editor runs and no file is written.
 */
import { opendir, readFile } from "node:fs/promises";
import { basename, dirname, join, relative, sep } from "node:path";
import { parseModuleRules, parseTargetRules } from "./rules.mjs";
import { parseLenientJson } from "./text.mjs";
import { SKIP_DIRS, toWorkspaceRelative, walk } from "./workspace.mjs";

const rel = (from, to) => relative(from, to).split(sep).join("/");

/** Every `*.Target.cs` under the project's `Source/`, parsed. */
export async function listTargets(project) {
  const { files } = await walk(join(project.dir, "Source"), (name) => /\.Target\.cs$/i.test(name), { maxDepth: 2 });
  const targets = [];
  for (const file of files) {
    try {
      targets.push({ ...parseTargetRules(await readFile(file, "utf8"), basename(file)), file: toWorkspaceRelative(project.root, file) });
    } catch (error) {
      targets.push({ name: basename(file).replace(/\.Target\.cs$/i, ""), file: toWorkspaceRelative(project.root, file), error: error.message });
    }
  }
  return targets;
}

/**
 * The target a build of `kind` means when none is named: `Editor` -> the project's Editor target, and
 * so on. Falls back to the `.uproject`'s name (+ `Editor`), which is UBT's own default.
 */
export function defaultTarget(targets, project, kind = "Editor") {
  const byType = targets.find((t) => t.type === kind);
  if (byType) return byType.name;
  return kind === "Editor" ? `${project.name}Editor` : project.name;
}

/** A `.uplugin` read: its name, what it says it is, its modules and the plugins it needs. */
async function readPlugin(file) {
  const descriptor = parseLenientJson(await readFile(file, "utf8"));
  return {
    name: basename(file).replace(/\.uplugin$/i, ""),
    friendlyName: descriptor.FriendlyName,
    version: descriptor.VersionName,
    category: descriptor.Category,
    description: descriptor.Description,
    enabledByDefault: descriptor.EnabledByDefault,
    modules: Array.isArray(descriptor.Modules) ? descriptor.Modules.map((m) => ({ name: m.Name, type: m.Type, loadingPhase: m.LoadingPhase })) : [],
    plugins: Array.isArray(descriptor.Plugins) ? descriptor.Plugins.map((p) => ({ name: p.Name, enabled: p.Enabled !== false, ...(p.Optional ? { optional: true } : {}) })) : [],
    ...(descriptor.EngineVersion ? { engineVersion: descriptor.EngineVersion } : {}),
  };
}

/**
 * The modules a project contains: `Source/**` and every project plugin's `Source/**`. Each has its
 * owner (`project` or the plugin's name), what the descriptor declares about it (`type`,
 * `loadingPhase`) and its parsed dependencies.
 */
export async function listModules(project) {
  const owners = [{ owner: "project", dir: join(project.dir, "Source"), descriptor: project.descriptor }];
  for (const plugin of await localPluginFiles(project)) {
    try {
      owners.push({ owner: basename(plugin).replace(/\.uplugin$/i, ""), dir: join(dirname(plugin), "Source"), descriptor: parseLenientJson(await readFile(plugin, "utf8")) });
    } catch { /* listed, with its error, by listPlugins */ }
  }
  const modules = [];
  for (const { owner, dir, descriptor } of owners) {
    const { files } = await walk(dir, (name) => /\.Build\.cs$/i.test(name), { maxDepth: 6 });
    const declared = new Map((Array.isArray(descriptor?.Modules) ? descriptor.Modules : []).map((m) => [String(m?.Name ?? "").toLowerCase(), m]));
    for (const file of files) {
      const name = basename(file).replace(/\.Build\.cs$/i, "");
      const entry = { name, owner, file: toWorkspaceRelative(project.root, file), directory: toWorkspaceRelative(project.root, dirname(file)) };
      const d = declared.get(name.toLowerCase());
      if (d) Object.assign(entry, { type: d.Type, loadingPhase: d.LoadingPhase });
      else entry.undeclared = true;
      try {
        Object.assign(entry, parseModuleRules(await readFile(file, "utf8"), basename(file)));
      } catch (error) {
        entry.error = error.message;
      }
      modules.push(entry);
    }
  }
  return modules;
}

/** The `.uplugin` files under the project's `Plugins/`, one per plugin directory. */
export async function localPluginFiles(project) {
  const { files } = await walk(join(project.dir, "Plugins"), (name) => /\.uplugin$/i.test(name), {
    maxDepth: 6,
    skip: new Set([...SKIP_DIRS, "source", "content", "resources", "config", "shaders"]),
  });
  return files;
}

/**
 * Every plugin the project has or names: its own (`Plugins/**`), and the ones its `.uproject`
 * enables or disables -- resolved against the engine, so a reference to a plugin that is installed
 * nowhere reads `location: "missing"`, which is a build failure waiting to happen.
 */
export async function listPlugins(project, engineIndex) {
  const plugins = new Map();
  for (const file of await localPluginFiles(project)) {
    try {
      const info = await readPlugin(file);
      plugins.set(info.name.toLowerCase(), { ...info, location: "project", file: toWorkspaceRelative(project.root, file) });
    } catch (error) {
      const name = basename(file).replace(/\.uplugin$/i, "");
      plugins.set(name.toLowerCase(), { name, location: "project", file: toWorkspaceRelative(project.root, file), error: `Does not parse: ${error.message}` });
    }
  }
  const references = Array.isArray(project.descriptor?.Plugins) ? project.descriptor.Plugins : [];
  for (const ref of references) {
    if (typeof ref?.Name !== "string") continue;
    const key = ref.Name.toLowerCase();
    const reference = { enabled: ref.Enabled !== false, ...(ref.Optional ? { optional: true } : {}),
      ...(ref.TargetAllowList ?? ref.WhitelistTargets ? { targets: ref.TargetAllowList ?? ref.WhitelistTargets } : {}),
      ...(ref.PlatformAllowList ?? ref.WhitelistPlatforms ? { platforms: ref.PlatformAllowList ?? ref.WhitelistPlatforms } : {}) };
    const existing = plugins.get(key);
    if (existing) { existing.reference = reference; continue; }
    const engine = engineIndex?.plugins.get(key);
    plugins.set(key, engine
      ? { name: engine.name, location: engine.location, friendlyName: engine.friendlyName, category: engine.category, file: engine.file, reference }
      : { name: ref.Name, location: engineIndex ? "missing" : "unresolved", reference });
  }
  return [...plugins.values()].sort((a, b) => a.name.localeCompare(b.name));
}

const engineIndexes = new Map();

/**
 * The engine's modules and plugins by name: `{ modules: Map<lower, {name, file, plugin?}>, plugins:
 * Map<lower, {name, file, location}> }`.
 *
 * A directory holding a `*.Build.cs` is a module and is not descended (modules do not nest), and a
 * plugin directory is descended only into its `Source/` -- which is what keeps a full UE 5.7 tree to
 * about five thousand directories and well under a second. Held per engine root and changelist, so
 * it is built once per service process.
 */
export async function engineIndex(engine) {
  const key = `${engine.root}|${engine.changelist ?? ""}`;
  const cached = engineIndexes.get(key);
  if (cached) return cached;
  const modules = new Map();
  const plugins = new Map();
  const ignore = new Set(["binaries", "intermediate", "content", "resources", "shaders", "config", "docs", "extras", "saved", "deriveddatacache"]);
  async function visit(dir, depth, plugin) {
    if (depth > 9) return;
    let handle;
    try { handle = await opendir(dir); } catch { return; }
    const subdirs = [];
    let moduleFile; let pluginFile;
    for await (const entry of handle) {
      if (entry.isFile() && /\.Build\.cs$/i.test(entry.name)) moduleFile = entry.name;
      else if (entry.isFile() && /\.uplugin$/i.test(entry.name)) pluginFile = entry.name;
      else if (entry.isDirectory()) subdirs.push(entry.name);
    }
    if (moduleFile) {
      const name = moduleFile.replace(/\.Build\.cs$/i, "");
      const file = join(dir, moduleFile);
      const where = rel(engine.root, file);
      if (!modules.has(name.toLowerCase())) modules.set(name.toLowerCase(), { name, file: where, ...(plugin ? { plugin } : {}), thirdParty: /\/ThirdParty\//i.test(where) });
      return;
    }
    let owner = plugin;
    if (pluginFile) {
      owner = pluginFile.replace(/\.uplugin$/i, "");
      const where = rel(engine.root, join(dir, pluginFile));
      let friendlyName; let category; let enabledByDefault = false;
      try {
        const d = parseLenientJson(await readFile(join(dir, pluginFile), "utf8"));
        friendlyName = d.FriendlyName; category = d.Category; enabledByDefault = d.EnabledByDefault === true;
      } catch { /* the name is enough to resolve a reference */ }
      if (!plugins.has(owner.toLowerCase())) plugins.set(owner.toLowerCase(), { name: owner, file: where, location: /\/Marketplace\//i.test(where) ? "engine-marketplace" : "engine", friendlyName, category, enabledByDefault });
    }
    for (const sub of subdirs) {
      const lower = sub.toLowerCase();
      if (ignore.has(lower)) continue;
      if (pluginFile && lower !== "source") continue;
      await visit(join(dir, sub), depth + 1, owner);
    }
  }
  await visit(join(engine.root, "Engine", "Source"), 0, undefined);
  await visit(join(engine.root, "Engine", "Plugins"), 0, undefined);
  const index = { modules, plugins };
  engineIndexes.set(key, index);
  return index;
}

/**
 * Whether plugin `name` is on for this project: a project plugin always is (unless the `.uproject`
 * turns it off); an engine plugin is when the `.uproject` enables it, or when it is
 * `EnabledByDefault` and the `.uproject` does not disable it.
 */
export function pluginEnabled(name, plugins, index) {
  const lower = name.toLowerCase();
  const listed = plugins.find((p) => p.name.toLowerCase() === lower);
  if (listed?.reference) return listed.reference.enabled;
  if (listed?.location === "project") return true;
  return index?.plugins.get(lower)?.enabledByDefault === true;
}

/**
 * Where a module name comes from: this project, one of its plugins, the engine, or an engine plugin
 * (which then has to be enabled). Exact name first, then a case-insensitive and a substring match,
 * so a misspelt `"SlateCOre"` still finds its way to `SlateCore`.
 */
export function locateModule(name, projectModules, index) {
  const lower = name.toLowerCase();
  const own = projectModules.find((m) => m.name.toLowerCase() === lower);
  if (own) return { name: own.name, location: own.owner === "project" ? "project" : "project-plugin", plugin: own.owner === "project" ? undefined : own.owner, file: own.file, exact: own.name === name };
  const engine = index?.modules.get(lower);
  if (engine) return { name: engine.name, location: engine.plugin ? "engine-plugin" : "engine", plugin: engine.plugin, file: engine.file, thirdParty: engine.thirdParty, exact: engine.name === name };
  return undefined;
}

/** Up to `limit` module names that contain `query`, project first, for a "did you mean". */
export function searchModules(query, projectModules, index, limit = 20) {
  const lower = query.toLowerCase();
  const hits = [];
  for (const m of projectModules) if (m.name.toLowerCase().includes(lower)) hits.push({ name: m.name, location: m.owner === "project" ? "project" : "project-plugin", plugin: m.owner === "project" ? undefined : m.owner, file: m.file });
  for (const m of index?.modules.values() ?? []) {
    if (hits.length >= limit * 4) break;
    if (m.name.toLowerCase().includes(lower)) hits.push({ name: m.name, location: m.plugin ? "engine-plugin" : "engine", plugin: m.plugin, file: m.file });
  }
  hits.sort((a, b) => (a.name.toLowerCase() === lower ? -1 : b.name.toLowerCase() === lower ? 1 : a.name.length - b.name.length));
  return hits.slice(0, limit);
}
