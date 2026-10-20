/**
 * `cadre.unreal-project`: an Unreal project's ground truth, read as text.
 *
 * Every other Unreal plugin and every agent question starts here (issue #15): an agent that guesses
 * at module names writes `PublicDependencyModuleNames` entries that fail a twenty-minute build; one
 * that can read the project's `Build.cs` files -- and look a name up in the engine it builds with --
 * does not. Nothing here runs the editor, compiles anything, or writes a file.
 *
 * One handler per service method, keyed by the method name the manifest declares. Each takes the
 * request the daemon sends (`./service.mjs` serves them): `workspace` (already authorised),
 * `body.params` (the call's or tool's arguments) and `body.config` (the plugin's settings).
 */
import { listEngines, resolveEngine } from "../unreal-shared/engine.mjs";
import { COMMON_CATEGORIES, loadConfig } from "../unreal-shared/ini.mjs";
import { MODULE_LISTS } from "../unreal-shared/rules.mjs";
import { engineIndex, listModules, listPlugins, listTargets, locateModule, pluginEnabled, searchModules } from "../unreal-shared/project.mjs";
import { fail, listProjects, resolveProject } from "../unreal-shared/workspace.mjs";

const str = (value, name, { optional = false, max = 256 } = {}) => {
  if (value === undefined || value === null || value === "") {
    if (optional) return undefined;
    fail("INVALID_PARAMS", `${name} is required.`);
  }
  if (typeof value !== "string" || value.length > max) fail("INVALID_PARAMS", `${name} must be a string of at most ${max} characters.`);
  return value;
};

/** The engine a project resolves to, or the reason it does not, without failing the whole call. */
async function engineOf(project, config) {
  try {
    return { engine: await resolveEngine(project, config) };
  } catch (error) {
    return { engineError: error.message };
  }
}

const engineSummary = (engine) => engine && { version: engine.version, root: engine.root, via: engine.via, source: engine.source || undefined };

async function context(request) {
  const params = request.body?.params ?? {};
  const config = request.body?.config ?? {};
  const project = await resolveProject(request.workspace, str(params.projectId, "projectId", { optional: true, max: 1024 }));
  return { params, config, project };
}

const handlers = {
  async status(request) {
    const config = request.body?.config ?? {};
    const engines = await listEngines(config);
    return {
      engines: engines.map((e) => ({ version: e.version, root: e.root, associations: e.associations, source: e.source || undefined, tools: Object.keys(e.tools) })),
      ...(config.enginePath ? { enginePath: config.enginePath } : {}),
    };
  },

  async "project.list"(request) {
    const config = request.body?.config ?? {};
    const { projects, truncated } = await listProjects(request.workspace);
    for (const entry of projects) {
      if (entry.error) continue;
      const project = await resolveProject(request.workspace, entry.id).catch(() => undefined);
      if (!project) continue;
      const { engine, engineError } = await engineOf(project, config);
      entry.engine = engine ? engineSummary(engine) : { error: engineError };
    }
    return { projects, ...(truncated ? { truncated: true } : {}) };
  },

  async "project.summary"(request) {
    const { config, project } = await context(request);
    const { engine, engineError } = await engineOf(project, config);
    const index = engine ? await engineIndex(engine) : undefined;
    const [targets, modules, plugins] = await Promise.all([listTargets(project), listModules(project), listPlugins(project, index)]);
    return {
      project: { id: project.id, name: project.name, engineAssociation: project.descriptor.EngineAssociation ?? "", description: project.descriptor.Description || undefined },
      engine: engine ? engineSummary(engine) : { error: engineError },
      targets: targets.map((t) => ({ name: t.name, type: t.type })),
      modules: modules.map((m) => ({ name: m.name, owner: m.owner, type: m.type })),
      plugins: {
        project: plugins.filter((p) => p.location === "project").map((p) => p.name),
        enabled: plugins.filter((p) => p.reference?.enabled).map((p) => p.name),
        disabled: plugins.filter((p) => p.reference && !p.reference.enabled).map((p) => p.name),
        missing: plugins.filter((p) => p.location === "missing" && p.reference?.enabled).map((p) => p.name),
      },
    };
  },

  async "target.list"(request) {
    const { project } = await context(request);
    return { projectId: project.id, targets: await listTargets(project) };
  },

  async "module.list"(request) {
    const { params, project } = await context(request);
    const modules = await listModules(project);
    const owner = str(params.owner, "owner", { optional: true });
    const filtered = owner ? modules.filter((m) => m.owner.toLowerCase() === owner.toLowerCase()) : modules;
    return {
      projectId: project.id,
      modules: filtered.map((m) => ({
        name: m.name, owner: m.owner, file: m.file, type: m.type, loadingPhase: m.loadingPhase,
        ...(m.undeclared ? { undeclared: true } : {}),
        ...(m.moduleType ? { moduleType: m.moduleType } : {}),
        dependencyCounts: Object.fromEntries(Object.entries(m.dependencies ?? {}).map(([list, deps]) => [list, deps.length])),
        ...(m.error ? { error: m.error } : {}),
      })),
    };
  },

  async "module.dependencies"(request) {
    const { params, config, project } = await context(request);
    const name = str(params.module, "module");
    const modules = await listModules(project);
    const module = modules.find((m) => m.name.toLowerCase() === name.toLowerCase());
    if (!module) {
      const suggestions = searchModules(name, modules, undefined, 10).map((m) => m.name);
      fail("MODULE_NOT_FOUND", `${project.name} has no module ${name}.${suggestions.length ? ` Did you mean: ${suggestions.join(", ")}?` : ""} Use unreal_project__find_module for engine modules.`);
    }
    const { engine, engineError } = await engineOf(project, config);
    const index = engine ? await engineIndex(engine) : undefined;
    const plugins = index ? await listPlugins(project, index) : [];
    const problems = [];
    const lists = {};
    for (const list of MODULE_LISTS) {
      const deps = module.dependencies?.[list];
      if (!deps?.length) continue;
      lists[list] = deps.map((dep) => {
        const where = locateModule(dep.name, modules, index);
        const entry = { name: dep.name, line: dep.line, ...(dep.conditions ? { conditions: dep.conditions } : {}) };
        if (!where) {
          if (index) {
            entry.location = "missing";
            const near = searchModules(dep.name, modules, index, 5).map((m) => m.name);
            problems.push({ severity: "error", module: dep.name, line: dep.line, message: `No module named ${dep.name} exists in this project or engine ${engine.version}; UBT will fail with "Could not find definition for module".${near.length ? ` Similar: ${near.join(", ")}.` : ""}` });
          } else entry.location = "unresolved";
          return entry;
        }
        entry.location = where.location;
        if (where.plugin) entry.plugin = where.plugin;
        if (!where.exact) {
          entry.actualName = where.name;
          problems.push({ severity: "warning", module: dep.name, line: dep.line, message: `${dep.name} is spelled ${where.name}; module names are case-sensitive on Linux and macOS.` });
        }
        if (where.location === "engine-plugin" && !pluginEnabled(where.plugin, plugins, index)) {
          const plugin = index.plugins.get(where.plugin.toLowerCase());
          entry.pluginEnabled = false;
          problems.push({ severity: "warning", module: dep.name, line: dep.line, message: `${dep.name} belongs to the engine plugin ${where.plugin}${plugin?.friendlyName ? ` (${plugin.friendlyName})` : ""}, which is not enabled for this project. Add { "Name": "${where.plugin}", "Enabled": true } to the .uproject's Plugins.` });
        }
        return entry;
      });
    }
    const dependents = modules
      .filter((m) => m.name !== module.name && Object.values(m.dependencies ?? {}).some((deps) => deps.some((d) => d.name.toLowerCase() === module.name.toLowerCase())))
      .map((m) => ({ name: m.name, owner: m.owner, lists: Object.entries(m.dependencies ?? {}).filter(([, deps]) => deps.some((d) => d.name.toLowerCase() === module.name.toLowerCase())).map(([list]) => list) }));
    let transitive;
    if (params.transitive === true) {
      transitive = [];
      const seen = new Set([module.name.toLowerCase()]);
      const queue = [module];
      while (queue.length) {
        const current = queue.shift();
        for (const list of ["PublicDependencyModuleNames", "PrivateDependencyModuleNames"]) {
          for (const dep of current.dependencies?.[list] ?? []) {
            const key = dep.name.toLowerCase();
            if (seen.has(key)) continue;
            seen.add(key);
            const own = modules.find((m) => m.name.toLowerCase() === key);
            if (own) { transitive.push({ name: own.name, via: current.name }); queue.push(own); }
          }
        }
      }
    }
    return {
      projectId: project.id,
      module: { name: module.name, owner: module.owner, file: module.file, type: module.type, settings: module.settings, ...(module.dynamic ? { dynamic: module.dynamic } : {}) },
      dependencies: lists,
      dependents,
      ...(transitive ? { transitiveProjectModules: transitive } : {}),
      problems,
      ...(engineError ? { engineError } : {}),
    };
  },

  async "module.find"(request) {
    const params = request.body?.params ?? {};
    const config = request.body?.config ?? {};
    const name = str(params.name, "name", { max: 128 });
    const project = await resolveProject(request.workspace, str(params.projectId, "projectId", { optional: true, max: 1024 }));
    const modules = await listModules(project);
    const engine = await resolveEngine(project, config);
    const index = await engineIndex(engine);
    const exact = locateModule(name, modules, index);
    const plugins = exact?.plugin ? await listPlugins(project, index) : [];
    return {
      engine: engineSummary(engine),
      ...(exact ? { match: { ...exact, ...(exact.plugin ? { pluginEnabledInProject: pluginEnabled(exact.plugin, plugins, index) } : {}) } } : {}),
      similar: searchModules(name, modules, index, 15).filter((m) => m.name !== exact?.name),
    };
  },

  async "plugin.list"(request) {
    const { params, config, project } = await context(request);
    const { engine, engineError } = await engineOf(project, config);
    const plugins = await listPlugins(project, engine ? await engineIndex(engine) : undefined);
    const filter = str(params.filter, "filter", { optional: true });
    const shown = filter === "project" ? plugins.filter((p) => p.location === "project")
      : filter === "referenced" ? plugins.filter((p) => p.reference)
        : filter === "problems" ? plugins.filter((p) => p.error || (p.location === "missing" && p.reference?.enabled))
          : plugins;
    return { projectId: project.id, plugins: shown, ...(engineError ? { engineError } : {}) };
  },

  async "config.get"(request) {
    const { params, config, project } = await context(request);
    const category = str(params.category, "category", { optional: true, max: 64 }) ?? "Engine";
    if (!/^[A-Za-z][A-Za-z0-9]*$/.test(category)) fail("INVALID_PARAMS", `category is a config name like ${COMMON_CATEGORIES.slice(0, 4).join(", ")}.`);
    const platform = str(params.platform, "platform", { optional: true, max: 32 });
    if (platform !== undefined && !/^[A-Za-z][A-Za-z0-9]*$/.test(platform)) fail("INVALID_PARAMS", "platform is a platform name like Windows, Mac, Linux, Android or IOS.");
    const section = str(params.section, "section", { optional: true, max: 512 });
    const key = str(params.key, "key", { optional: true, max: 256 });
    const { engine, engineError } = await engineOf(project, config);
    const loaded = await loadConfig({ engineRoot: engine?.root, projectDir: project.dir, category, platform });
    const base = { projectId: project.id, category, ...(platform ? { platform } : {}), layers: loaded.layers, ...(loaded.unread ? { unreadLayers: loaded.unread } : {}), ...(engineError ? { engineError: `Engine layers skipped: ${engineError}` } : {}) };
    if (!section) {
      const search = str(params.search, "search", { optional: true, max: 128 })?.toLowerCase();
      const sections = Object.entries(loaded.merged)
        .filter(([name]) => !search || name.toLowerCase().includes(search))
        .map(([name, keys]) => ({ section: name, keys: Object.keys(keys).length }));
      return { ...base, sections: sections.slice(0, 400), ...(sections.length > 400 ? { truncated: sections.length - 400 } : {}) };
    }
    const sectionEntry = Object.entries(loaded.merged).find(([name]) => name.toLowerCase() === section.toLowerCase());
    if (!sectionEntry) {
      // A section asked for in the wrong category is the usual reason for "not found" (an agent
      // reading GameMapsSettings from Game, when it lives in Engine), so the other categories are
      // searched and named: "not found" alone reads as "not set", which it may not be.
      const elsewhere = [];
      for (const other of COMMON_CATEGORIES.filter((c) => c.toLowerCase() !== category.toLowerCase())) {
        const merged = (await loadConfig({ engineRoot: engine?.root, projectDir: project.dir, category: other, platform })).merged;
        if (Object.keys(merged).some((name) => name.toLowerCase() === section.toLowerCase())) elsewhere.push(other);
      }
      return { ...base, section, found: false, values: {}, ...(elsewhere.length ? { foundInCategories: elsewhere, hint: `This section is in ${elsewhere.join(", ")}, not ${category}. Pass category: "${elsewhere[0]}".` } : {}) };
    }
    const [sectionName, keys] = sectionEntry;
    if (!key) {
      return { ...base, section: sectionName, found: true, values: Object.fromEntries(Object.entries(keys).map(([k, v]) => [k, v.values.length === 1 ? v.values[0] : v.values])) };
    }
    const keyEntry = Object.entries(keys).find(([name]) => name.toLowerCase() === key.toLowerCase());
    if (!keyEntry) return { ...base, section: sectionName, key, found: false };
    const [keyName, value] = keyEntry;
    return { ...base, section: sectionName, key: keyName, found: true, values: value.values, history: value.history };
  },
};

export { handlers };
