/**
 * Test-only: a throwaway workspace holding an Unreal project, and a fake engine root beside it.
 *
 * The fake engine has what the plugins read -- `Build.version`, a few modules and plugins, a config
 * layer -- and its tool executables are **Node itself** under the tools' names. A start call
 * therefore really spawns a process (which fails at once: Node is handed a UBT command line), and a
 * test reads the command line the plugin built out of the run's `meta.json`. No Unreal needed, so
 * this runs in CI.
 *
 * Not part of any package: the build copies only the shared files a service imports.
 */
import { copyFile, link, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

const EXE = process.platform === "win32" ? ".exe" : "";
const BIN = process.platform === "win32" ? "Win64" : process.platform === "darwin" ? "Mac" : "Linux";

async function put(path, text) {
  await mkdir(dirname(path), { recursive: true });
  await writeFile(path, text);
}

async function nodeAs(path) {
  await mkdir(dirname(path), { recursive: true });
  await link(process.execPath, path).catch(() => copyFile(process.execPath, path));
}

const moduleRules = (name, body = "") => `using UnrealBuildTool;\npublic class ${name} : ModuleRules\n{\n\tpublic ${name}(ReadOnlyTargetRules Target) : base(Target)\n\t{\n${body}\t}\n}\n`;

/**
 * `{ root, workspace, engineRoot, projectId, config, cleanup }`. `config` is the plugin settings a
 * call carries, pointing `enginePath` at the fake engine.
 */
export async function makeFixture({ editorBuilt = false } = {}) {
  const root = await mkdtemp(join(tmpdir(), "cadre-unreal-"));
  const workspace = join(root, "ws");
  const engineRoot = join(root, "FakeEngine");
  const project = join(workspace, "Game");

  await put(join(engineRoot, "Engine", "Build", "Build.version"), JSON.stringify({ MajorVersion: 5, MinorVersion: 7, PatchVersion: 4, Changelist: 1, BranchName: "++UE5+Release-5.7" }));
  for (const name of ["Core", "CoreUObject", "Engine", "InputCore", "Slate", "SlateCore", "UnrealEd"]) {
    await put(join(engineRoot, "Engine", "Source", name === "UnrealEd" ? "Editor" : "Runtime", name, `${name}.Build.cs`), moduleRules(name));
  }
  await put(join(engineRoot, "Engine", "Plugins", "Runtime", "Foo", "Foo.uplugin"), JSON.stringify({ FriendlyName: "Foo Runtime", EnabledByDefault: false, Modules: [{ Name: "FooRuntime", Type: "Runtime" }] }));
  await put(join(engineRoot, "Engine", "Plugins", "Runtime", "Foo", "Source", "FooRuntime", "FooRuntime.Build.cs"), moduleRules("FooRuntime"));
  await put(join(engineRoot, "Engine", "Plugins", "Bar", "Bar.uplugin"), JSON.stringify({ FriendlyName: "Bar", EnabledByDefault: true, Modules: [{ Name: "BarRuntime" }] }));
  await put(join(engineRoot, "Engine", "Plugins", "Bar", "Source", "BarRuntime", "BarRuntime.Build.cs"), moduleRules("BarRuntime"));
  await put(join(engineRoot, "Engine", "Plugins", "Baz", "Baz.uplugin"), JSON.stringify({ FriendlyName: "Baz", EnabledByDefault: true, Modules: [{ Name: "BazRuntime" }] }));
  await put(join(engineRoot, "Engine", "Plugins", "Baz", "Source", "BazRuntime", "BazRuntime.Build.cs"), moduleRules("BazRuntime"));
  await put(join(engineRoot, "Engine", "Config", "BaseEngine.ini"), "[/Script/EngineSettings.GameMapsSettings]\nGameDefaultMap=/Engine/Maps/Default\n\n[Core.Log]\nLogTemp=Log\n");
  await nodeAs(join(engineRoot, "Engine", "Binaries", "DotNET", "UnrealBuildTool", `UnrealBuildTool${EXE}`));
  await nodeAs(join(engineRoot, "Engine", "Binaries", "DotNET", "AutomationTool", `AutomationTool${EXE}`));
  await nodeAs(join(engineRoot, "Engine", "Binaries", BIN, `UnrealEditor-Cmd${EXE}`));
  await nodeAs(join(engineRoot, "Engine", "Binaries", BIN, `UnrealInsights${EXE}`));
  await nodeAs(join(engineRoot, "Engine", "Binaries", BIN, `UnrealEditor${EXE}`));

  await put(join(project, "Game.uproject"), `{
\t"FileVersion": 3,
\t"EngineAssociation": "5.7",
\t"Modules": [ { "Name": "Game", "Type": "Runtime", "LoadingPhase": "Default" }, ],
\t"Plugins": [ { "Name": "Missing", "Enabled": true }, { "Name": "Bar", "Enabled": false } ],
}\n`);
  await put(join(project, "Source", "Game.Target.cs"), "public class GameTarget : TargetRules { public GameTarget(TargetInfo Target) : base(Target) { Type = TargetType.Game; ExtraModuleNames.Add(\"Game\"); } }\n");
  await put(join(project, "Source", "GameEditor.Target.cs"), "public class GameEditorTarget : TargetRules { public GameEditorTarget(TargetInfo Target) : base(Target) { Type = TargetType.Editor; ExtraModuleNames.Add(\"Game\"); } }\n");
  await put(join(project, "Source", "Game", "Game.Build.cs"), moduleRules("Game", [
    "\t\tPublicDependencyModuleNames.AddRange(new string[] { \"Core\", \"CoreUObject\", \"Engine\" });\n",
    "\t\tPrivateDependencyModuleNames.AddRange(new string[] { \"slatecore\", \"FooRuntime\", \"BarRuntime\", \"NoSuchModule\", \"GameUtil\" });\n",
    "\t\tif (Target.bBuildEditor) { PrivateDependencyModuleNames.Add(\"UnrealEd\"); }\n",
  ].join("")));
  await put(join(project, "Source", "GameUtil", "GameUtil.Build.cs"), moduleRules("GameUtil", "\t\tPublicDependencyModuleNames.Add(\"Core\");\n"));
  await put(join(project, "Plugins", "Tools", "Tools.uplugin"), JSON.stringify({ FriendlyName: "Game Tools", VersionName: "1.0", Modules: [{ Name: "ToolsEditor", Type: "Editor" }] }));
  await put(join(project, "Plugins", "Tools", "Source", "ToolsEditor", "ToolsEditor.Build.cs"), moduleRules("ToolsEditor", "\t\tPrivateDependencyModuleNames.Add(\"Game\");\n"));
  await put(join(project, "Config", "DefaultEngine.ini"), "[/Script/EngineSettings.GameMapsSettings]\nGameDefaultMap=/Game/Maps/Main\n\n[Core.Log]\n!LogTemp=ClearArray\n+LogTemp=Verbose\n");
  // Generated output that a walk must not enter.
  await put(join(project, "Intermediate", "Source", "Ignored", "Ignored.Build.cs"), moduleRules("Ignored"));
  if (editorBuilt) await put(join(project, "Binaries", BIN, "GameEditor.target"), "{}");

  return {
    root, workspace, engineRoot, projectId: "Game/Game.uproject",
    config: { enginePath: engineRoot },
    cleanup: () => rm(root, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 }),
  };
}

/** A request as the daemon sends one. */
export function request(fixture, op, params = {}, { canWrite = true } = {}) {
  return { op, workspace: fixture.workspace, can_write: canWrite, body: { params, config: fixture.config } };
}

/** A run's `meta.json`: the command line the plugin built. */
export async function runMeta(fixture, runId) {
  return JSON.parse(await readFile(join(fixture.workspace, ".cadre", "unreal", "runs", runId, "meta.json"), "utf8"));
}
