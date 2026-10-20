/**
 * The row structs and enums a project declares, read from its C++ headers as text.
 *
 * This is **not** a UHT reimplementation (gear-cadre-plugins#15 rules that out): it reads the one
 * regular shape a DataTable row has --
 *
 *   USTRUCT(BlueprintType) struct GAME_API FItemRow : public FTableRowBase { UPROPERTY(...) Type Name = Default; ... };
 *   UENUM(BlueprintType) enum class EItemRarity : uint8 { Common, Rare UMETA(DisplayName="Rare!"), ... };
 *
 * -- field names, their C++ types, and the `meta` clamps, which is what checking a CSV cell needs.
 * Anything it cannot read (a macro-generated field, a `#if`-guarded one) is simply absent, and a
 * validation against a missing field says "not in the struct" rather than guessing.
 */
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { stripComments } from "../unreal-shared/text.mjs";
import { walk } from "../unreal-shared/workspace.mjs";

/** The text between the brace at `open` and its partner. */
function braced(text, open) {
  let depth = 0;
  for (let i = open; i < text.length; i += 1) {
    if (text[i] === "{") depth += 1;
    else if (text[i] === "}") { depth -= 1; if (depth === 0) return text.slice(open + 1, i); }
  }
  return undefined;
}

/** `ClampMin="0"` and friends out of a `UPROPERTY(...)`'s `meta=(...)`. */
function metaOf(specifiers) {
  const meta = {};
  const m = /meta\s*=\s*\(([^)]*)\)/i.exec(specifiers);
  if (!m) return meta;
  for (const part of m[1].split(",")) {
    const kv = /^\s*(\w+)\s*(?:=\s*"?([^"]*)"?)?\s*$/.exec(part);
    if (kv) meta[kv[1]] = kv[2] ?? true;
  }
  return meta;
}

/** Every `UPROPERTY(...) Type Name [= default];` in a struct body. */
export function parseFields(body) {
  const fields = [];
  const re = /UPROPERTY\s*\(/g;
  let m;
  while ((m = re.exec(body)) !== null) {
    // The specifier list may nest parentheses (meta=(...)): walk to its partner.
    let depth = 1;
    let i = m.index + m[0].length;
    for (; i < body.length && depth > 0; i += 1) {
      if (body[i] === "(") depth += 1;
      else if (body[i] === ")") depth -= 1;
    }
    const specifiers = body.slice(m.index + m[0].length, i - 1);
    const end = body.indexOf(";", i);
    if (end < 0) break;
    const decl = body.slice(i, end).replace(/\s+/g, " ").trim();
    const d = /^(?<type>.+?)\s+(?<name>\w+)\s*(?:\[[^\]]*\])?\s*(?:=\s*(?<default>.+)|\{(?<brace>.*)\})?$/.exec(decl);
    if (d) {
      fields.push({
        name: d.groups.name,
        type: d.groups.type.replace(/\s*([<>,*&])\s*/g, "$1").replace(/^(?:mutable|const)\s+/, ""),
        ...(d.groups.default !== undefined ? { default: d.groups.default.trim() } : {}),
        meta: metaOf(specifiers),
      });
    }
    re.lastIndex = end;
  }
  return fields;
}

/** `UENUM` members, without their `UMETA(...)` and values; the names a CSV writes. */
export function parseEnumMembers(body) {
  return body.replace(/UMETA\s*\([^)]*\)/g, "").split(",").map((part) => part.replace(/=.*$/s, "").trim()).filter((name) => /^\w+$/.test(name));
}

/** `{ structs: Map<name, {name, parent, fields, file, line}>, enums: Map<name, {name, members, file}> }` for a header's text. */
export function parseHeader(source, file = "") {
  const text = stripComments(source);
  const structs = [];
  const enums = [];
  const structRe = /USTRUCT\s*\([^)]*\)\s*struct\s+(?:\w+_API\s+)?(?<name>F\w+)\s*(?::\s*public\s+(?<parent>\w+))?\s*\{/g;
  let m;
  while ((m = structRe.exec(text)) !== null) {
    const body = braced(text, m.index + m[0].length - 1);
    if (body === undefined) continue;
    structs.push({ name: m.groups.name, parent: m.groups.parent, fields: parseFields(body), file, line: text.slice(0, m.index).split("\n").length });
  }
  const enumRe = /UENUM\s*\([^)]*\)\s*enum\s+(?:class\s+)?(?<name>E\w+)\s*(?::\s*\w+)?\s*\{/g;
  while ((m = enumRe.exec(text)) !== null) {
    const body = braced(text, m.index + m[0].length - 1);
    if (body !== undefined) enums.push({ name: m.groups.name, members: parseEnumMembers(body), file });
  }
  return { structs, enums };
}

/** Every row struct (deriving from `FTableRowBase`, directly or through another row struct) and enum in a project's `Source/` and `Plugins/`. */
export async function projectSchemas(project) {
  const structs = new Map();
  const enums = new Map();
  for (const sub of ["Source", "Plugins"]) {
    const { files } = await walk(join(project.dir, sub), (name) => /\.h$/i.test(name), { maxDepth: 10, limit: 20_000 });
    for (const file of files) {
      let text;
      try { text = await readFile(file, "utf8"); } catch { continue; }
      if (!/USTRUCT|UENUM/.test(text) || text.length > 2 * 1024 * 1024) continue;
      const parsed = parseHeader(text, file);
      for (const s of parsed.structs) structs.set(s.name, s);
      for (const e of parsed.enums) enums.set(e.name, e);
    }
  }
  // A row struct is one whose chain of parents reaches FTableRowBase.
  const isRow = (name, seen = new Set()) => {
    if (name === "FTableRowBase") return true;
    const s = structs.get(name);
    if (!s || !s.parent || seen.has(name)) return false;
    seen.add(name);
    return isRow(s.parent, seen);
  };
  const rows = new Map([...structs].filter(([name]) => isRow(name)));
  // A derived row struct has its parents' fields too, first.
  for (const [name, s] of rows) {
    const chain = [];
    let cur = s;
    while (cur && cur.parent && structs.has(cur.parent)) { cur = structs.get(cur.parent); chain.unshift(...cur.fields); }
    rows.set(name, { ...s, fields: [...chain, ...s.fields] });
  }
  return { rows, enums, structs };
}

/**
 * The row struct a table's columns most likely are: every column (row name aside) a field of it,
 * and the most fields used. `undefined` when no struct covers the columns.
 */
export function matchStruct(columns, rows) {
  let best;
  for (const s of rows.values()) {
    const names = new Set(s.fields.map((f) => f.name.toLowerCase()));
    const covered = columns.filter((c) => names.has(c.toLowerCase())).length;
    if (covered !== columns.length) continue;
    const score = covered / Math.max(1, s.fields.length);
    if (!best || score > best.score) best = { struct: s, score };
  }
  return best?.struct;
}
