/**
 * Unreal's config files, read the way the engine layers them.
 *
 * A key's effective value is not in any one file: `Engine/Config/BaseEngine.ini` sets it, the
 * project's `Config/DefaultEngine.ini` adds to or removes from it, a platform file adjusts it again.
 * Each line carries an operator that says how it combines with the layers below:
 *
 *   Key=Value    set: replace the key's value (its first, for an array)
 *   +Key=Value   add, unless that exact value is already there
 *   .Key=Value   add, even if it is
 *   -Key=Value   remove that exact value
 *   !Key=…       clear every value of the key
 *
 * {@link mergeIniLayers} applies them in order and keeps, per key, which file and line did what --
 * because "why is this setting what it is" is the question a person asks, and the answer is a chain.
 */
import { readText } from "./workspace.mjs";
import { join } from "node:path";

/** Every operation a config file contains, in order: `{ section, key, op, value, line }`. */
export function parseIni(text) {
  const ops = [];
  let section;
  const lines = (text.charCodeAt(0) === 0xfeff ? text.slice(1) : text).split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const raw = lines[i];
    const line = raw.trim();
    if (line === "" || line.startsWith(";") || line.startsWith("#")) continue;
    if (line.startsWith("[") && line.endsWith("]")) { section = line.slice(1, -1).trim(); continue; }
    if (section === undefined) continue;
    const at = line.indexOf("=");
    let key = at >= 0 ? line.slice(0, at).trim() : line;
    const value = at >= 0 ? line.slice(at + 1).trim() : "";
    let op = "set";
    const prefix = key[0];
    if (prefix === "+") op = "addUnique";
    else if (prefix === ".") op = "add";
    else if (prefix === "-") op = "remove";
    else if (prefix === "!") op = "clear";
    else if (prefix === "@" || prefix === "*") op = "meta";
    if (op !== "set") key = key.slice(1).trim();
    if (key === "") continue;
    ops.push({ section, key, op, value, line: i + 1 });
  }
  return ops;
}

/**
 * `layers` (`[{ source, text }]`, lowest first) combined into `{ [section]: { [key]: { values, history } } }`.
 * Keys compare case-insensitively, as the engine's do; the spelling kept is the first one seen.
 */
export function mergeIniLayers(layers) {
  const sections = new Map();
  const sectionNames = new Map();
  for (const layer of layers) {
    for (const op of parseIni(layer.text)) {
      if (op.op === "meta") continue;
      const sectionKey = op.section.toLowerCase();
      if (!sections.has(sectionKey)) { sections.set(sectionKey, new Map()); sectionNames.set(sectionKey, op.section); }
      const keys = sections.get(sectionKey);
      const keyId = op.key.toLowerCase();
      if (!keys.has(keyId)) keys.set(keyId, { key: op.key, values: [], history: [] });
      const entry = keys.get(keyId);
      if (op.op === "set") {
        if (entry.values.length === 0) entry.values.push(op.value);
        else entry.values[0] = op.value;
      } else if (op.op === "addUnique") {
        if (!entry.values.includes(op.value)) entry.values.push(op.value);
      } else if (op.op === "add") {
        entry.values.push(op.value);
      } else if (op.op === "remove") {
        const index = entry.values.indexOf(op.value);
        if (index >= 0) entry.values.splice(index, 1);
      } else if (op.op === "clear") {
        entry.values = [];
      }
      entry.history.push({ source: layer.source, line: op.line, op: op.op, value: op.value });
    }
  }
  const out = {};
  for (const [sectionKey, keys] of sections) {
    const section = {};
    for (const entry of keys.values()) section[entry.key] = { values: entry.values, history: entry.history };
    out[sectionNames.get(sectionKey)] = section;
  }
  return out;
}

/** The config categories a project has `Default*.ini` files for, plus the engine's usual ones. */
export const COMMON_CATEGORIES = ["Engine", "Game", "Input", "Editor", "EditorPerProjectUserSettings", "Scalability", "DeviceProfiles", "GameUserSettings", "Crypto"];

/**
 * The files that make up config `category` for a project, lowest first, as `{ source, path }`.
 * `source` is how the layer is named to a person: `engine:BaseEngine.ini`, `project:DefaultEngine.ini`.
 * A platform adds that platform's engine and project files on top.
 */
export function iniLayerPaths({ engineRoot, projectDir, category, platform }) {
  const layers = [];
  if (engineRoot) {
    layers.push({ source: "engine:Base.ini", path: join(engineRoot, "Engine", "Config", "Base.ini") });
    layers.push({ source: `engine:Base${category}.ini`, path: join(engineRoot, "Engine", "Config", `Base${category}.ini`) });
    if (platform) {
      layers.push({ source: `engine:${platform}/Base${platform}${category}.ini`, path: join(engineRoot, "Engine", "Config", platform, `Base${platform}${category}.ini`) });
      layers.push({ source: `engine:Platforms/${platform}/Base${platform}${category}.ini`, path: join(engineRoot, "Engine", "Platforms", platform, "Config", `Base${platform}${category}.ini`) });
    }
  }
  layers.push({ source: `project:Default${category}.ini`, path: join(projectDir, "Config", `Default${category}.ini`) });
  if (platform) {
    layers.push({ source: `project:${platform}/${platform}${category}.ini`, path: join(projectDir, "Config", platform, `${platform}${category}.ini`) });
    layers.push({ source: `project:Platforms/${platform}/${platform}${category}.ini`, path: join(projectDir, "Platforms", platform, "Config", `${platform}${category}.ini`) });
  }
  return layers;
}

/** Read and merge a category's layers; a layer that does not exist is skipped and listed as such. */
export async function loadConfig(options) {
  const layers = [];
  const missing = [];
  const unread = [];
  for (const layer of iniLayerPaths(options)) {
    try {
      layers.push({ source: layer.source, text: await readText(layer.path) });
    } catch (error) {
      // Absent is the ordinary case (most platform layers do not exist); anything else is a layer
      // that exists and was not applied, which changes the answer, so it is named.
      if (error.code === "ENOENT" || error.code === "ENOTDIR") missing.push(layer.source);
      else unread.push({ source: layer.source, error: error.message });
    }
  }
  return { merged: mergeIniLayers(layers), layers: layers.map((l) => l.source), missing, ...(unread.length ? { unread } : {}) };
}
