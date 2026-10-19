/**
 * Finding the Unreal Engine a project builds with, and the tools inside it.
 *
 * # Where engines are registered
 *
 * - **Launcher installs** are listed in `LauncherInstalled.dat` (JSON, `AppName` `UE_5.7`), and on
 *   Windows also under `HKLM\SOFTWARE\EpicGames\Unreal Engine\<major.minor>`. A project names one by
 *   `EngineAssociation: "5.7"`.
 * - **Source builds** register under a GUID: `HKCU\Software\Epic Games\Unreal Engine\Builds` on
 *   Windows, `Install.ini` `[Installations]` on macOS and Linux. A project names one by that GUID.
 * - **An empty association** means the project lives inside an engine source tree; the engine is
 *   the nearest ancestor with `Engine/Build/Build.version`.
 *
 * The plugin's `enginePath` setting overrides all of it. Discovery only reads: it writes nothing and
 * never launches an engine.
 *
 * # Why the .NET binaries and not the batch files
 *
 * `Build.bat` and `RunUAT.bat` are thin wrappers over `UnrealBuildTool.exe` and
 * `AutomationTool.exe`, and Node refuses to spawn a `.bat` without a shell (CVE-2024-27980). Both
 * executables ship in every UE 5 install, so they are run directly; a batch file is a fallback, run
 * through `cmd.exe` with arguments that cannot carry a metacharacter (see {@link spawnSpec}).
 */
import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fail } from "./workspace.mjs";

const IS_WINDOWS = process.platform === "win32";
const IS_MAC = process.platform === "darwin";

/** The UBT platform name for the machine this runs on. */
export function hostPlatform(platform = process.platform) {
  return platform === "win32" ? "Win64" : platform === "darwin" ? "Mac" : "Linux";
}

/** The directory under `Engine/Binaries` this host's executables live in. */
const BINARIES = IS_WINDOWS ? "Win64" : IS_MAC ? "Mac" : "Linux";
const EXE = IS_WINDOWS ? ".exe" : "";

function run(file, args) {
  return new Promise((done) => {
    execFile(file, args, { windowsHide: true, timeout: 10_000, maxBuffer: 4 * 1024 * 1024 }, (error, stdout) => done(error ? "" : String(stdout)));
  });
}

/** `{ version, major, minor, patch, changelist, branch }` from `Engine/Build/Build.version`, or `undefined`. */
export async function readEngineVersion(root) {
  try {
    const raw = JSON.parse(await readFile(join(root, "Engine", "Build", "Build.version"), "utf8"));
    const major = Number(raw.MajorVersion); const minor = Number(raw.MinorVersion); const patch = Number(raw.PatchVersion ?? 0);
    if (!Number.isFinite(major) || !Number.isFinite(minor)) return undefined;
    return { version: `${major}.${minor}.${patch}`, major, minor, patch, changelist: raw.Changelist, branch: raw.BranchName, licensee: raw.IsLicenseeVersion === 1 };
  } catch {
    return undefined;
  }
}

/** The `[Installations]` entries of an `Install.ini`: `{ GUID: path }`. */
export function parseInstallIni(text) {
  const out = {};
  let inSection = false;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (line.startsWith("[")) { inSection = line.toLowerCase() === "[installations]"; continue; }
    if (!inSection || !line.includes("=")) continue;
    const at = line.indexOf("=");
    out[line.slice(0, at).trim()] = line.slice(at + 1).trim();
  }
  return out;
}

/** The `UE_x.y` engines `LauncherInstalled.dat` lists. */
export function parseLauncherInstalled(text) {
  try {
    const list = JSON.parse(text).InstallationList;
    if (!Array.isArray(list)) return [];
    return list.filter((e) => typeof e?.AppName === "string" && /^UE_\d+\.\d+$/.test(e.AppName) && typeof e.InstallLocation === "string")
      .map((e) => ({ association: e.AppName.slice(3), root: e.InstallLocation }));
  } catch {
    return [];
  }
}

/** `reg query` output as `{ name: value }` for every `REG_SZ` value line, keyed by the key it sits under. */
export function parseRegQuery(text) {
  const keys = {};
  let current;
  for (const raw of text.split(/\r?\n/)) {
    if (/^HKEY_/i.test(raw)) { current = raw.trim(); keys[current] = keys[current] ?? {}; continue; }
    const match = /^\s+(.+?)\s+REG_(?:EXPAND_)?SZ\s+(.*)$/.exec(raw);
    if (match && current) keys[current][match[1]] = match[2].trim();
  }
  return keys;
}

async function registeredEngines() {
  const found = [];
  if (IS_WINDOWS) {
    const programData = process.env.ProgramData ?? "C:\\ProgramData";
    found.push(...parseLauncherInstalled(await readFile(join(programData, "Epic", "UnrealEngineLauncher", "LauncherInstalled.dat"), "utf8").catch(() => "")));
    const hklm = parseRegQuery(await run("reg", ["query", "HKLM\\SOFTWARE\\EpicGames\\Unreal Engine", "/s"]));
    for (const [key, values] of Object.entries(hklm)) {
      const version = /\\(\d+\.\d+)$/.exec(key);
      if (version && values.InstalledDirectory) found.push({ association: version[1], root: values.InstalledDirectory });
    }
    const builds = parseRegQuery(await run("reg", ["query", "HKCU\\Software\\Epic Games\\Unreal Engine\\Builds"]));
    for (const values of Object.values(builds)) {
      for (const [guid, path] of Object.entries(values)) found.push({ association: guid, root: path, source: true });
    }
  } else {
    const home = homedir();
    const launcher = IS_MAC
      ? join(home, "Library", "Application Support", "Epic", "UnrealEngineLauncher", "LauncherInstalled.dat")
      : join(home, ".config", "Epic", "UnrealEngineLauncher", "LauncherInstalled.dat");
    found.push(...parseLauncherInstalled(await readFile(launcher, "utf8").catch(() => "")));
    const ini = IS_MAC
      ? join(home, "Library", "Application Support", "Epic", "UnrealEngine", "Install.ini")
      : join(home, ".config", "Epic", "UnrealEngine", "Install.ini");
    for (const [guid, path] of Object.entries(parseInstallIni(await readFile(ini, "utf8").catch(() => "")))) {
      found.push({ association: guid, root: path, source: true });
    }
    if (IS_MAC) {
      for (const minor of [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]) {
        const root = `/Users/Shared/Epic Games/UE_5.${minor}`;
        if (existsSync(root)) found.push({ association: `5.${minor}`, root });
      }
    }
  }
  return found;
}

let cache;
const CACHE_MS = 30_000;

/**
 * Every engine on this machine, de-duplicated by root, each with its version and which tools it
 * has. `enginePath` (the plugin setting) is listed first, as `association: "setting"`.
 */
export async function listEngines({ enginePath } = {}, now = Date.now()) {
  if (!enginePath && cache && now - cache.at < CACHE_MS) return cache.engines;
  const candidates = await registeredEngines();
  if (enginePath) candidates.unshift({ association: "setting", root: enginePath });
  const byRoot = new Map();
  for (const candidate of candidates) {
    const root = resolve(candidate.root.replace(/[\\/]+$/, ""));
    const key = IS_WINDOWS ? root.toLowerCase() : root;
    const existing = byRoot.get(key);
    if (existing) {
      if (!existing.associations.includes(candidate.association)) existing.associations.push(candidate.association);
      continue;
    }
    const version = await readEngineVersion(root);
    if (!version) continue;
    byRoot.set(key, { root, associations: [candidate.association], source: Boolean(candidate.source), ...version, tools: engineTools(root) });
  }
  const engines = [...byRoot.values()];
  if (!enginePath) cache = { at: now, engines };
  return engines;
}

/** Forget the cached engine list; tests and a changed setting call this. */
export function clearEngineCache() { cache = undefined; }

const first = (paths) => paths.find((path) => existsSync(path));

/** The tools an engine root has, as absolute paths; a tool it lacks is absent. */
export function engineTools(root) {
  const engine = join(root, "Engine");
  const batch = join(engine, "Build", "BatchFiles");
  const tools = {
    ubt: first([
      join(engine, "Binaries", "DotNET", "UnrealBuildTool", `UnrealBuildTool${EXE}`),
      join(engine, "Binaries", "DotNET", `UnrealBuildTool${EXE}`),
      IS_WINDOWS ? join(batch, "Build.bat") : join(batch, IS_MAC ? "Mac" : "Linux", "Build.sh"),
    ]),
    uat: first([
      join(engine, "Binaries", "DotNET", "AutomationTool", `AutomationTool${EXE}`),
      IS_WINDOWS ? join(batch, "RunUAT.bat") : join(batch, "RunUAT.sh"),
    ]),
    editorCmd: first([
      join(engine, "Binaries", BINARIES, `UnrealEditor-Cmd${EXE}`),
      join(engine, "Binaries", BINARIES, `UE4Editor-Cmd${EXE}`),
      ...(IS_MAC ? [join(engine, "Binaries", "Mac", "UnrealEditor.app", "Contents", "MacOS", "UnrealEditor")] : []),
    ]),
    editor: first([
      join(engine, "Binaries", BINARIES, `UnrealEditor${EXE}`),
      ...(IS_MAC ? [join(engine, "Binaries", "Mac", "UnrealEditor.app", "Contents", "MacOS", "UnrealEditor")] : []),
      join(engine, "Binaries", BINARIES, `UE4Editor${EXE}`),
    ]),
    insights: first([
      join(engine, "Binaries", BINARIES, `UnrealInsights${EXE}`),
      ...(IS_MAC ? [join(engine, "Binaries", "Mac", "UnrealInsights.app", "Contents", "MacOS", "UnrealInsights")] : []),
    ]),
  };
  return Object.fromEntries(Object.entries(tools).filter(([, path]) => path !== undefined));
}

/** The nearest ancestor of `dir` that is an engine source tree, or `undefined`. */
async function enclosingEngine(dir) {
  let current = resolve(dir);
  for (;;) {
    if (await readEngineVersion(current)) return current;
    const parent = dirname(current);
    if (parent === current) return undefined;
    current = parent;
  }
}

/**
 * The engine a project builds with: the `enginePath` setting when it is set, else the one its
 * `EngineAssociation` names. A project associated with an engine this machine does not have is
 * refused with the engines it *does* have, so an agent can say which to install or associate.
 */
export async function resolveEngine(project, config = {}) {
  const enginePath = typeof config.enginePath === "string" && config.enginePath.trim() ? config.enginePath.trim() : undefined;
  if (enginePath) {
    const version = await readEngineVersion(enginePath);
    if (!version) fail("ENGINE_NOT_FOUND", `The Engine path setting (${enginePath}) is not an Unreal Engine root: it has no Engine/Build/Build.version.`);
    return { root: resolve(enginePath), associations: ["setting"], ...version, tools: engineTools(enginePath), via: "setting" };
  }
  const association = typeof project.descriptor?.EngineAssociation === "string" ? project.descriptor.EngineAssociation.trim() : "";
  if (association === "") {
    const root = await enclosingEngine(project.dir);
    if (root) return { root, associations: [""], ...(await readEngineVersion(root)), tools: engineTools(root), via: "enclosing source tree" };
  }
  const engines = await listEngines();
  const wanted = association.replace(/^\{|\}$/g, "").toLowerCase();
  const match = engines.find((e) => e.associations.some((a) => a.replace(/^\{|\}$/g, "").toLowerCase() === wanted))
    ?? (/^\d+\.\d+$/.test(association) ? engines.find((e) => `${e.major}.${e.minor}` === association && !e.source) : undefined);
  if (!match) {
    const have = engines.map((e) => `${e.version} (${e.associations.join(", ")})`).join("; ") || "none";
    fail("ENGINE_NOT_FOUND", association
      ? `${project.name} is associated with engine "${association}", which is not installed here. Installed: ${have}. Set the plugin's Engine path to build with another.`
      : `${project.name} has no EngineAssociation and is not inside an engine source tree. Installed: ${have}. Set the plugin's Engine path.`);
  }
  return { ...match, via: `EngineAssociation ${association}` };
}

/** The tool `name` of `engine`, or a refusal naming what is missing. */
export function requireTool(engine, name) {
  const path = engine.tools?.[name];
  if (!path) {
    const label = { ubt: "UnrealBuildTool", uat: "AutomationTool (RunUAT)", editorCmd: "UnrealEditor-Cmd", editor: "UnrealEditor", insights: "UnrealInsights" }[name] ?? name;
    fail("TOOL_NOT_FOUND", `The engine at ${engine.root} has no ${label}. A source build may need it built first.`);
  }
  return path;
}

/** Characters `cmd.exe` would act on even inside quotes, or that would end the quoting. */
const CMD_UNSAFE = /["%!\r\n^&|<>]/;

/**
 * One argument as Unreal's command line wants it on Windows: `-Key="value with spaces"`.
 *
 * Unreal does not read `argv`; it reads the raw command line and `FParse::Value` takes a `-Key=`
 * value up to the next space **unless the value itself starts with a quote**. Node's own quoting
 * wraps the whole token (`"-ExecCmds=Automation RunTests X"`), which Unreal reads as `Automation`.
 * So the quote goes after the `=`. .NET tools (UBT, UAT) read the same text through the C runtime
 * rules, which strip those quotes, so one spelling serves both. A `"` inside an argument is refused:
 * there is no quoting of it both parsers agree on, and nothing these plugins pass needs one.
 */
export function windowsArgument(arg) {
  if (/["\r\n]/.test(arg)) fail("UNSAFE_ARGUMENT", `An argument contains a quote or a line break: ${JSON.stringify(arg)}.`);
  if (!/[\s]/.test(arg) && arg !== "") return arg;
  const keyed = /^(-[^=\s]+=)(.*)$/.exec(arg);
  const quoted = keyed ? `${keyed[1]}"${keyed[2]}"` : `"${arg}"`;
  // A trailing backslash would escape the closing quote under the C runtime rules.
  return quoted.replace(/(\\+)"$/, (_, slashes) => `${slashes}${slashes}"`);
}

/**
 * How to spawn `file` with `args` without a shell interpreting them.
 *
 * An executable is spawned directly; on Windows its arguments are quoted the way Unreal reads them
 * ({@link windowsArgument}) and passed verbatim. A Windows batch file cannot be spawned directly
 * (Node refuses without a shell), so it goes through `cmd.exe /d /s /c "…"` -- and an argument that
 * contains a character `cmd` would interpret is refused rather than escaped, because escaping for
 * `cmd` is a known source of injection and nothing these plugins pass needs one.
 */
export function spawnSpec(file, args, platform = process.platform) {
  if (platform === "win32" && /\.(bat|cmd)$/i.test(file)) {
    for (const arg of [file, ...args]) {
      if (CMD_UNSAFE.test(arg)) fail("UNSAFE_ARGUMENT", `An argument for ${file} contains a character the Windows command shell would interpret: ${JSON.stringify(arg)}.`);
    }
    const line = [file, ...args].map((arg) => `"${arg}"`).join(" ");
    return { command: process.env.ComSpec ?? "cmd.exe", args: ["/d", "/s", "/c", `"${line}"`], windowsVerbatimArguments: true };
  }
  // Verbatim arguments make Node write the executable into the command line as given -- unquoted --
  // so `C:\Program Files\…\UnrealBuildTool.exe` would split at the space and the tool would read
  // `Files\…` as its first argument. `argv0` carries the quoted spelling instead.
  if (platform === "win32") return { command: file, args: args.map(windowsArgument), windowsVerbatimArguments: true, argv0: windowsArgument(file) };
  return { command: file, args, windowsVerbatimArguments: false };
}
