/**
 * The environment an engine tool runs in.
 *
 * The daemon starts a plugin's Node service with a cleared environment and an allowlist of a dozen
 * names (`PATH`, `USERPROFILE`, `TEMP`, `SYSTEMROOT`, …; `crates/cadred/src/asset_studio/
 * supervisor.rs`) so a service never sees a provider secret. That is right for the service and
 * wrong for UnrealBuildTool, which finds Visual Studio through `ProgramFiles(x86)` (where
 * `vswhere.exe` lives) and `ProgramData`, writes under `LOCALAPPDATA`, and sizes its job pool from
 * `NUMBER_OF_PROCESSORS`. Without them a build on a machine with a working toolchain fails in its
 * first second: "No valid Visual C++ toolchain was found". Measured, UE 5.7.4, 2026-10-20.
 *
 * So a tool's environment is the service's, plus the standard Windows variables **derived** from
 * what the allowlist did pass and from the machine itself -- never copied from anywhere a secret
 * could be. A variable that is already set is left alone.
 */
import { execFileSync } from "node:child_process";
import { cpus, hostname, userInfo } from "node:os";
// Windows paths whatever the host: these defaults only exist for Windows, and the tests that check
// them run on Linux and macOS too, where the platform's own `join` would drop the drive.
import { win32 } from "node:path";

/** `reg query` for one value; `undefined` when it is not there. */
function registryValue(key, name) {
  try {
    const out = execFileSync("reg", ["query", key, "/v", name], { encoding: "utf8", windowsHide: true, timeout: 5000, stdio: ["ignore", "pipe", "ignore"] });
    const match = new RegExp(`^\\s+${name.replace(/[()]/g, "\\$&")}\\s+REG_(?:EXPAND_)?SZ\\s+(.+)$`, "m").exec(out);
    return match?.[1].trim();
  } catch {
    return undefined;
  }
}

/** Case-insensitive lookup, as Windows environment names are. */
function getEnv(env, name) {
  const key = Object.keys(env).find((k) => k.toLowerCase() === name.toLowerCase());
  return key === undefined ? undefined : env[key];
}

let cached;

/**
 * The Windows variables to add to `env` (only those it lacks). `probe` is injectable for tests; in
 * production it reads the registry for the Program Files locations, which is where Windows itself
 * takes them from.
 */
export function windowsDefaults(env, probe = registryValue) {
  const systemRoot = getEnv(env, "SystemRoot") ?? getEnv(env, "windir") ?? "C:\\Windows";
  const systemDrive = getEnv(env, "SystemDrive") ?? win32.parse(systemRoot).root.replace(/\\$/, "");
  const profile = getEnv(env, "USERPROFILE");
  const current = "HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion";
  const programFiles = probe(current, "ProgramFilesDir") ?? `${systemDrive}\\Program Files`;
  const programFilesX86 = probe(current, "ProgramFilesDir (x86)") ?? `${systemDrive}\\Program Files (x86)`;
  const defaults = {
    SystemDrive: systemDrive,
    SystemRoot: systemRoot,
    ProgramFiles: programFiles,
    "ProgramFiles(x86)": programFilesX86,
    ProgramW6432: programFiles,
    CommonProgramFiles: probe(current, "CommonFilesDir") ?? win32.join(programFiles, "Common Files"),
    "CommonProgramFiles(x86)": probe(current, "CommonFilesDir (x86)") ?? win32.join(programFilesX86, "Common Files"),
    ProgramData: probe("HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList", "ProgramData")?.replace(/%SystemDrive%/i, systemDrive) ?? `${systemDrive}\\ProgramData`,
    ALLUSERSPROFILE: `${systemDrive}\\ProgramData`,
    NUMBER_OF_PROCESSORS: String(Math.max(1, cpus().length)),
    PROCESSOR_ARCHITECTURE: process.arch === "arm64" ? "ARM64" : process.arch === "ia32" ? "x86" : "AMD64",
    OS: "Windows_NT",
    COMPUTERNAME: hostname().toUpperCase(),
  };
  try { defaults.USERNAME = userInfo().username; } catch { /* no user record: leave it unset */ }
  if (profile) {
    defaults.LOCALAPPDATA = win32.join(profile, "AppData", "Local");
    defaults.APPDATA = win32.join(profile, "AppData", "Roaming");
    const parsed = win32.parse(profile);
    defaults.HOMEDRIVE = parsed.root.replace(/\\$/, "");
    defaults.HOMEPATH = profile.slice(defaults.HOMEDRIVE.length);
  }
  const out = {};
  for (const [name, value] of Object.entries(defaults)) if (value !== undefined && getEnv(env, name) === undefined) out[name] = value;
  return out;
}

/**
 * `extra` on top of the variables a tool needs that this process's environment lacks. On anything
 * but Windows the allowlist already carries what the tools read (`HOME`, `PATH`, `TMPDIR`), so this
 * adds nothing there.
 */
export function toolEnvironment(extra = {}, env = process.env, platform = process.platform) {
  if (platform !== "win32") return { ...extra };
  cached ??= windowsDefaults(env);
  return { ...cached, ...extra };
}
