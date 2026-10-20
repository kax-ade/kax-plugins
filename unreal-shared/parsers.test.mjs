import assert from "node:assert/strict";
import { test } from "node:test";
import { mergeIniLayers, parseIni } from "./ini.mjs";
import { parseModuleRules, parseTargetRules } from "./rules.mjs";
import { parseLenientJson, stringLiterals, stripComments } from "./text.mjs";
import { hostPlatform, parseInstallIni, parseLauncherInstalled, parseRegQuery, spawnSpec } from "./engine.mjs";

const BUILD_CS = `// Copyright
using UnrealBuildTool;

public class Game : ModuleRules
{
	public Game(ReadOnlyTargetRules Target) : base(Target)
	{
		PCHUsage = PCHUsageMode.UseExplicitOrSharedPCHs;
		bUseUnity = false;

		PublicDependencyModuleNames.AddRange(new string[] { "Core", "CoreUObject",
			"Engine" });
		PrivateDependencyModuleNames.Add("Slate"); // trailing comment "NotThis"
		// PrivateDependencyModuleNames.Add("CommentedOut");
		/* PublicDependencyModuleNames.Add("BlockCommented"); */
		string url = "http://example.com/a;b{c}";
		if (Target.bBuildEditor)
		{
			PrivateDependencyModuleNames.AddRange(new string[] { "UnrealEd" });
			if (Target.Platform == UnrealTargetPlatform.Win64) { PublicDependencyModuleNames.Add("WinOnly"); }
		}
		else
		{
			DynamicallyLoadedModuleNames.Add("RuntimeOnly");
		}
		if (Target.Type == TargetRules.TargetType.Server) PrivateDependencyModuleNames.Add("ServerInline");
		PrivateDependencyModuleNames.AddRange(["CollectionExpr", @"Verbatim"]);
		PrivateDependencyModuleNames.AddRange(ExtraModules);
	}
}
`;

test("a Build.cs: every literal add with its line, conditions, and nothing commented out", () => {
  const rules = parseModuleRules(BUILD_CS, "Game.Build.cs");
  assert.equal(rules.name, "Game");
  const names = (list) => rules.dependencies[list].map((d) => d.name);
  assert.deepEqual(names("PublicDependencyModuleNames"), ["Core", "CoreUObject", "Engine", "WinOnly"]);
  assert.deepEqual(names("PrivateDependencyModuleNames"), ["Slate", "UnrealEd", "ServerInline", "CollectionExpr", "Verbatim"]);
  assert.deepEqual(names("DynamicallyLoadedModuleNames"), ["RuntimeOnly"]);
  const engine = rules.dependencies.PublicDependencyModuleNames.find((d) => d.name === "Engine");
  assert.equal(engine.line, 12, "a name on the second line of an AddRange is reported on its own line");
  assert.equal(rules.dependencies.PublicDependencyModuleNames[0].conditions, undefined);
  assert.deepEqual(rules.dependencies.PublicDependencyModuleNames[3].conditions, ["if (Target.bBuildEditor)", "if (Target.Platform == UnrealTargetPlatform.Win64)"]);
  assert.deepEqual(rules.dependencies.DynamicallyLoadedModuleNames[0].conditions, ["else"]);
  assert.deepEqual(rules.dependencies.PrivateDependencyModuleNames[2].conditions, ["if (Target.Type == TargetRules.TargetType.Server)"]);
  assert.equal(rules.settings.PCHUsage, "PCHUsageMode.UseExplicitOrSharedPCHs");
  assert.equal(rules.settings.bUseUnity, "false");
  assert.equal(rules.dynamic.length, 1, "AddRange(ExtraModules) is reported as not readable, not silently dropped");
});

test("a Target.cs: its type and the modules it adds", () => {
  const target = parseTargetRules(`public class GameEditorTarget : TargetRules {
    public GameEditorTarget(TargetInfo Target) : base(Target) {
      Type = TargetType.Editor;
      DefaultBuildSettings = BuildSettingsVersion.Latest;
      ExtraModuleNames.AddRange(new string[] { "Game", "GameEditor" });
    }
  }`, "GameEditor.Target.cs");
  assert.deepEqual({ name: target.name, type: target.type, extra: target.extraModules }, { name: "GameEditor", type: "Editor", extra: ["Game", "GameEditor"] });
});

test("stripComments keeps offsets, newlines and string contents", () => {
  const source = 'a("//x"); // gone\nb(/* gone */"/*y*/");';
  const stripped = stripComments(source);
  assert.equal(stripped.length, source.length);
  assert.equal(stripped.split("\n").length, 2);
  assert.ok(stripped.includes('"//x"') && stripped.includes('"/*y*/"'));
  assert.ok(!stripped.includes("gone"));
  assert.deepEqual(stringLiterals('Add("A"), @"B""C", "D\\"E"'), ["A", 'B"C', 'D"E']);
});

test("parseLenientJson accepts the comments and trailing commas Unreal descriptors carry", () => {
  const value = parseLenientJson('\uFEFF{\n // a comment\n "Modules": [ { "Name": "Game", }, ],\n "Url": "http://x/y",\n}');
  assert.deepEqual(value, { Modules: [{ Name: "Game" }], Url: "http://x/y" });
});

test("ini operators layer the way the engine applies them, with the history kept", () => {
  const merged = mergeIniLayers([
    { source: "engine:BaseGame.ini", text: "[S]\nMap=/Engine/A\n+Dirs=(Path=\"/Game/A\")\n+Dirs=(Path=\"/Game/B\")\nList=1\n" },
    { source: "project:DefaultGame.ini", text: "; comment\n[S]\nMap=/Game/Main\n-Dirs=(Path=\"/Game/A\")\n+Dirs=(Path=\"/Game/B\")\n.Dirs=(Path=\"/Game/B\")\n!List=ClearArray\n+List=2\n[s]\nlate=yes\n" },
  ]);
  assert.deepEqual(merged.S.Map.values, ["/Game/Main"]);
  assert.deepEqual(merged.S.Dirs.values, ['(Path="/Game/B")', '(Path="/Game/B")'], "+ skips a duplicate, . adds it anyway, - removes");
  assert.deepEqual(merged.S.List.values, ["2"]);
  assert.deepEqual(merged.S.late.values, ["yes"], "sections compare case-insensitively");
  assert.deepEqual(merged.S.Map.history.map((h) => h.source), ["engine:BaseGame.ini", "project:DefaultGame.ini"]);
  assert.equal(parseIni("[S]\n!Key\n")[0].op, "clear");
});

test("engine registrations: launcher file, registry output and Install.ini", () => {
  const launcher = parseLauncherInstalled(JSON.stringify({ InstallationList: [
    { InstallLocation: "C:\\UE_5.7", AppName: "UE_5.7" },
    { InstallLocation: "C:\\UE_5.7", AppName: "QuixelBridge_5.7" },
  ] }));
  assert.deepEqual(launcher, [{ association: "5.7", root: "C:\\UE_5.7" }]);
  const reg = parseRegQuery("\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\EpicGames\\Unreal Engine\\5.7\r\n    InstalledDirectory    REG_SZ    C:\\Program Files\\Epic Games\\UE_5.7\r\n");
  assert.equal(reg["HKEY_LOCAL_MACHINE\\SOFTWARE\\EpicGames\\Unreal Engine\\5.7"].InstalledDirectory, "C:\\Program Files\\Epic Games\\UE_5.7");
  assert.deepEqual(parseInstallIni("[Other]\nx=y\n[Installations]\n{ABC}=/home/me/UnrealEngine\n"), { "{ABC}": "/home/me/UnrealEngine" });
  assert.equal(hostPlatform("win32"), "Win64");
  assert.equal(hostPlatform("darwin"), "Mac");
});

test("spawnSpec runs an executable directly and refuses to feed cmd a metacharacter", () => {
  // The quote goes after `=`, where Unreal's FParse::Value looks for it.
  assert.deepEqual(spawnSpec("C:\\UE\\UnrealEditor-Cmd.exe", ["C:\\a b\\x.uproject", "-ExecCmds=Automation RunTests Game.Math", "-nullrhi", "-ReportExportPath=C:\\r d\\"], "win32"),
    { command: "C:\\UE\\UnrealEditor-Cmd.exe", args: ['"C:\\a b\\x.uproject"', '-ExecCmds="Automation RunTests Game.Math"', "-nullrhi", '-ReportExportPath="C:\\r d\\\\"'], windowsVerbatimArguments: true, argv0: "C:\\UE\\UnrealEditor-Cmd.exe" });
  // Verbatim arguments leave the executable unquoted in the command line; a path with a space
  // (every launcher install, under Program Files) would split there. argv0 carries it quoted.
  assert.equal(spawnSpec("C:\\Program Files\\Epic Games\\UE_5.7\\UnrealBuildTool.exe", [], "win32").argv0, '"C:\\Program Files\\Epic Games\\UE_5.7\\UnrealBuildTool.exe"');
  assert.throws(() => spawnSpec("C:\\UE\\UnrealEditor-Cmd.exe", ['-ExecCmds=Quit"; calc'], "win32"), /quote/);
  assert.deepEqual(spawnSpec("/ue/UnrealEditor-Cmd", ["-ExecCmds=Automation RunTests X"], "linux").args, ["-ExecCmds=Automation RunTests X"]);
  const bat = spawnSpec("C:\\UE\\Build.bat", ["Game", "-Project=C:\\a b\\x.uproject"], "win32");
  assert.equal(bat.windowsVerbatimArguments, true);
  assert.equal(bat.args.at(-1), '""C:\\UE\\Build.bat" "Game" "-Project=C:\\a b\\x.uproject""');
  for (const bad of ["a&calc", "a|b", "%PATH%", 'a"b', "a^b", "a\nb"]) {
    assert.throws(() => spawnSpec("C:\\UE\\Build.bat", [bad], "win32"), /would interpret/);
  }
  assert.equal(spawnSpec("/ue/Build.sh", ["a&b"], "linux").command, "/ue/Build.sh");
});
