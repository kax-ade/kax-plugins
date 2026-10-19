import assert from "node:assert/strict";
import { test } from "node:test";
import { toolEnvironment, windowsDefaults } from "./environment.mjs";

// What the daemon's allowlist passes a Node service on Windows (`ALLOWED_ENV_NAMES` in
// crates/cadred/src/asset_studio/supervisor.rs), and nothing else.
const ALLOWLISTED = {
  PATH: "C:\\Windows\\system32;C:\\Windows",
  USERPROFILE: "C:\\Users\\dev",
  TEMP: "C:\\Users\\dev\\AppData\\Local\\Temp",
  TMP: "C:\\Users\\dev\\AppData\\Local\\Temp",
  SYSTEMROOT: "C:\\WINDOWS",
  WINDIR: "C:\\WINDOWS",
  COMSPEC: "C:\\WINDOWS\\system32\\cmd.exe",
  PATHEXT: ".COM;.EXE;.BAT;.CMD",
};

test("the variables UBT needs to find Visual Studio are rebuilt from what the allowlist passed", () => {
  const added = windowsDefaults(ALLOWLISTED, () => undefined);
  assert.equal(added["ProgramFiles(x86)"], "C:\\Program Files (x86)", "vswhere.exe lives under it");
  assert.equal(added.ProgramFiles, "C:\\Program Files");
  assert.equal(added.ProgramData, "C:\\ProgramData");
  assert.equal(added.LOCALAPPDATA, "C:\\Users\\dev\\AppData\\Local");
  assert.equal(added.APPDATA, "C:\\Users\\dev\\AppData\\Roaming");
  assert.equal(added.SystemDrive, "C:");
  assert.ok(Number(added.NUMBER_OF_PROCESSORS) >= 1);
  assert.equal(added.OS, "Windows_NT");
});

test("the registry's locations win over the derived ones, and nothing already set is replaced", () => {
  const registry = { ProgramFilesDir: "D:\\Apps", "ProgramFilesDir (x86)": "D:\\Apps (x86)" };
  const added = windowsDefaults({ ...ALLOWLISTED, ProgramData: "E:\\Data", localappdata: "E:\\Local" }, (_key, name) => registry[name]);
  assert.equal(added.ProgramFiles, "D:\\Apps");
  assert.equal(added["ProgramFiles(x86)"], "D:\\Apps (x86)");
  assert.equal(added.CommonProgramFiles, "D:\\Apps\\Common Files");
  assert.equal(added.ProgramData, undefined, "set already: left alone");
  assert.equal(added.LOCALAPPDATA, undefined, "names compare case-insensitively, as Windows does");
});

test("off Windows a tool gets only what the caller adds", () => {
  assert.deepEqual(toolEnvironment({ A: "1" }, ALLOWLISTED, "linux"), { A: "1" });
  assert.equal(toolEnvironment({}, ALLOWLISTED, "win32").OS, "Windows_NT");
});

test("no secret-shaped variable is ever produced", () => {
  const added = windowsDefaults({ ...ALLOWLISTED }, () => undefined);
  for (const name of Object.keys(added)) assert.doesNotMatch(name, /KEY|TOKEN|SECRET|PASS/i);
});
