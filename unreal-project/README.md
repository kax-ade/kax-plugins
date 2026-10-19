# Unreal Project

An Unreal Engine project's ground truth, for agents and for the Summary panel: its targets,
modules and their dependencies, plugins, and config, read from `.uproject`, `Source/**/*.Build.cs`,
`Source/*.Target.cs`, `Plugins/**/*.uplugin` and `Config/*.ini`, and checked against the engine the
project builds with. Nothing here runs the editor, compiles, or writes a file.

It is the first of the Unreal plugins (gear-cadre-plugins#15) because every other one, and every
agent question about the project, needs it: an agent that guesses at module names writes
`PublicDependencyModuleNames` entries that fail a twenty-minute build; one that can look a name up
does not. The package also ships the **`unreal-cpp` skill** -- the UHT, module and include rules
that prevent most failed builds -- which the agent loads when it writes Unreal C++.

## Tools

The agent sees each as `unreal_project__<name>`. All are read-only.

| Tool | Method | What it answers |
| --- | --- | --- |
| `engines` | `status` | Engines installed here (launcher and registered source builds), with their tools |
| `list_projects` | `project.list` | `.uproject` files in the workspace, with the `projectId` every Unreal tool takes |
| `project_summary` | `project.summary` | Engine, targets, modules, and enabled / disabled / missing plugins |
| `list_targets` | `target.list` | `*.Target.cs`: name, type, extra modules |
| `list_modules` | `module.list` | Every `Build.cs` in the project and its plugins; undeclared modules marked |
| `module_dependencies` | `module.dependencies` | One module's dependencies with lines and `if` conditions, each resolved; `problems` is what UBT would reject |
| `find_module` | `module.find` | Where a module name lives, whether its engine plugin is enabled, similar names |
| `list_plugins` | `plugin.list` | Project plugins and `.uproject` references, resolved against the engine |
| `config_get` | `config.get` | A config value with the engine's layering (`+ - . !`) applied, and which file and line set it |

`projectId` is the `.uproject`'s workspace-relative path; it may be omitted when the workspace
holds one project. Every path a caller names is fenced to the workspace on its real path (a link
pointing outside is refused), because `data:files` is not served (`PluginPermission` in
`@cadre/protocol`).

## How it reads

- **Engines** come from `LauncherInstalled.dat`, `HKLM\SOFTWARE\EpicGames\Unreal Engine`,
  `HKCU\Software\Epic Games\Unreal Engine\Builds` (Windows) or `Install.ini` (macOS, Linux). A
  project's `EngineAssociation` picks one; an empty association means the engine source tree the
  project sits in. The **Engine path** setting overrides both.
- **Build.cs / Target.cs** are read as text with comments removed first, so a commented-out
  dependency is not reported. A dependency added from a variable is listed under `dynamic` instead of
  being guessed at.
- **The engine index** (every engine module and plugin by name) is a walk that stops at each module
  directory and enters a plugin only through its `Source/`: about five thousand directories and
  under a second for a full UE 5.7 install, held for the life of the service.
- **Config** follows the engine's layering: `Base.ini`, `Base<Category>.ini`, the project's
  `Default<Category>.ini`, then the platform's files when `platform` is given.

## Panel

A compact Summary section: the project (a picker when the workspace has several), its engine, its
targets and modules, plugin counts, and any plugin the `.uproject` enables that is installed nowhere.

## Settings

| Key | Meaning |
| --- | --- |
| `enginePath` | An engine root (the folder holding `Engine/`) to use for every project instead of its `EngineAssociation` |

## Tests

`pnpm test` here runs this package's handler tests against a generated project and fake engine,
the shared parser, run and environment tests in `../unreal-shared`, and the panel's jsdom tests. No
Unreal install is needed for any of them.
