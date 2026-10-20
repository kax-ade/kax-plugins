/**
 * What a `*.Build.cs` (module rules) or `*.Target.cs` (target rules) says, read as text.
 *
 * These are C# and UBT compiles them; nothing here does. The parts an agent needs are a small,
 * regular subset -- `XDependencyModuleNames.Add("A")` / `.AddRange(new string[] { … })`, a handful of
 * `Name = Value;` settings, and whether a line sits inside an `if` -- and that subset is read
 * exactly, with comments removed first so a commented-out dependency is not reported as one. A
 * dependency computed at run time (a variable, a loop) is not a string literal and is not reported;
 * {@link parseRules} says so in `dynamic` rather than pretending the list is complete.
 */
import { lineAt, stringLiterals, stripComments } from "./text.mjs";

/** The module lists a Build.cs fills, in the order a person reads them. */
export const MODULE_LISTS = [
  "PublicDependencyModuleNames",
  "PrivateDependencyModuleNames",
  "DynamicallyLoadedModuleNames",
  "PublicIncludePathModuleNames",
  "PrivateIncludePathModuleNames",
  "CircularlyReferencedDependentModules",
];
/** The lists a Target.cs fills. */
export const TARGET_LISTS = ["ExtraModuleNames"];

/**
 * Split stripped C# into statements, each with the `if`/`else` headers of the blocks it sits in.
 * Braces inside parentheses -- `AddRange(new string[] { "A" })` -- belong to the statement, not to a
 * block, which is the one piece of structure a regex over the file would get wrong.
 */
function statements(stripped) {
  const out = [];
  const stack = [];
  let buf = "";
  let start = -1;
  let parens = 0;
  for (let i = 0; i < stripped.length; i += 1) {
    const c = stripped[i];
    if (c === '"' || c === "'") {
      // Strings were kept by `stripComments`; copy one whole so a `;` or `{` inside it is inert.
      const quote = c;
      let j = i + 1;
      while (j < stripped.length && stripped[j] !== quote && stripped[j] !== "\n") j += stripped[j] === "\\" ? 2 : 1;
      if (start < 0) start = i;
      buf += stripped.slice(i, j + 1);
      i = j;
      continue;
    }
    if (c === "(") parens += 1;
    if (c === ")") parens = Math.max(0, parens - 1);
    if (parens === 0 && c === "{") {
      stack.push(conditionOf(buf));
      buf = ""; start = -1;
      continue;
    }
    if (parens === 0 && c === "}") {
      stack.pop();
      buf = ""; start = -1;
      continue;
    }
    if (parens === 0 && c === ";") {
      if (buf.trim()) out.push({ text: buf.trim(), offset: start, conditions: stack.filter(Boolean) });
      buf = ""; start = -1;
      continue;
    }
    if (start < 0 && !/\s/.test(c)) start = i;
    buf += c;
  }
  return out;
}

/** The condition a block header opens, or `null` for a block that is not a condition (a class, a method). */
function conditionOf(header) {
  const text = header.replace(/\s+/g, " ").trim();
  const m = /^(?:else\s+)?(if|else if)\s*\((.*)\)\s*$/.exec(text) ?? /^(else)$/.exec(text);
  if (!m) return null;
  return text.startsWith("else") ? text : `if (${m[2]})`;
}

/** An inline `if (cond) Statement;`, split into its condition and statement. */
function inlineCondition(text) {
  const m = /^(?:else\s+)?if\s*\(/.exec(text);
  if (!m) return { condition: undefined, body: text };
  let depth = 0;
  for (let i = m[0].length - 1; i < text.length; i += 1) {
    if (text[i] === "(") depth += 1;
    else if (text[i] === ")") {
      depth -= 1;
      if (depth === 0) return { condition: text.slice(0, i + 1).replace(/\s+/g, " "), body: text.slice(i + 1).trim() };
    }
  }
  return { condition: undefined, body: text };
}

/**
 * `{ className, base, lists, settings, dynamic }` for one rules file.
 *
 * `lists[name]` is `[{ name, line, conditions? }]` -- one entry per module named, with the 1-based
 * line it is on and, when it is added inside `if` blocks, those conditions (so
 * `if (Target.bBuildEditor) { … "UnrealEd" … }` reads as an editor-only dependency). `settings` are
 * the simple assignments (`PCHUsage`, `Type`, `bUseUnity`, …) as written. `dynamic` lists the adds
 * whose argument was not a string literal.
 */
export function parseRules(source, listNames = [...MODULE_LISTS, ...TARGET_LISTS]) {
  const stripped = stripComments(source);
  const cls = /class\s+(\w+)\s*:\s*(\w+)/.exec(stripped);
  const lists = Object.fromEntries(listNames.map((name) => [name, []]));
  const settings = {};
  const dynamic = [];
  const addRe = new RegExp(`\\b(${listNames.join("|")})\\s*\\.\\s*(AddRange|Add)\\s*\\(([\\s\\S]*)\\)\\s*$`);
  for (const statement of statements(stripped)) {
    const { condition, body } = inlineCondition(statement.text);
    const conditions = condition ? [...statement.conditions, condition] : statement.conditions;
    const add = addRe.exec(body);
    if (add) {
      const names = stringLiterals(add[3]);
      if (names.length === 0) dynamic.push({ list: add[1], line: lineAt(source, statement.offset), text: body.replace(/\s+/g, " ") });
      let searchFrom = statement.offset;
      for (const name of names) {
        // The line of the literal itself, so an AddRange over several lines reports each name's own.
        const at = stripped.indexOf(`"${name}"`, searchFrom);
        if (at >= 0) searchFrom = at + name.length;
        const entry = { name, line: lineAt(source, at >= 0 ? at : statement.offset) };
        if (conditions.length) entry.conditions = conditions;
        lists[add[1]].push(entry);
      }
      continue;
    }
    const assign = /^(?:this\.)?(\w+)\s*=\s*([^=][\s\S]*)$/.exec(body);
    if (assign && conditions.length === 0 && !/^(?:var|string|bool|int)$/.test(assign[1])) {
      settings[assign[1]] = assign[2].replace(/\s+/g, " ").trim();
    }
  }
  return {
    className: cls?.[1],
    base: cls?.[2],
    lists,
    settings,
    ...(dynamic.length ? { dynamic } : {}),
  };
}

/** `ModuleRules` read off a Build.cs: the module's name is its file's, by UBT's own rule. */
export function parseModuleRules(source, fileName) {
  const rules = parseRules(source, MODULE_LISTS);
  const name = fileName.replace(/\.Build\.cs$/i, "");
  const dependencies = {};
  for (const list of MODULE_LISTS) if (rules.lists[list].length) dependencies[list] = rules.lists[list];
  return {
    name,
    ...(rules.className && rules.className !== name ? { classMismatch: rules.className } : {}),
    dependencies,
    settings: rules.settings,
    ...(rules.settings.Type ? { moduleType: rules.settings.Type.replace(/^ModuleType\./, "") } : {}),
    ...(rules.dynamic ? { dynamic: rules.dynamic } : {}),
  };
}

/** `TargetRules` read off a Target.cs: `Game`, `Editor`, `Client`, `Server` or `Program`. */
export function parseTargetRules(source, fileName) {
  const rules = parseRules(source, TARGET_LISTS);
  const name = fileName.replace(/\.Target\.cs$/i, "");
  const type = /TargetType\.(\w+)/.exec(rules.settings.Type ?? "")?.[1];
  return {
    name,
    ...(type ? { type } : {}),
    extraModules: rules.lists.ExtraModuleNames.map((entry) => entry.name),
    settings: rules.settings,
  };
}
