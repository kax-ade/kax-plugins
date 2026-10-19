/**
 * `cadre.unreal-datatable`: a project's DataTable source files -- CSV and JSON, which Unreal imports
 * DataTables from and which are text a person or an agent can edit -- with the schema of the row
 * struct they fill, checked cell by cell (gear-cadre-plugins#15, Tier 2).
 *
 * Reading and validating are text; the struct comes from the project's headers (`schema.mjs`).
 * Writing a row edits the file in place (atomically, keeping its quoting and line endings), refusing
 * what would not import. Pushing an edited file into its DataTable asset is the editor's own CSV or
 * JSON reader, run headlessly (`editor/reimport.py`) -- `.uasset` is never written here.
 */
import { randomBytes } from "node:crypto";
import { rename, stat, writeFile } from "node:fs/promises";
import { dirname, join, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { readScriptOutput, startEditorScript } from "../unreal-shared/editor-script.mjs";
import { resolveEngine } from "../unreal-shared/engine.mjs";
import { runHandlers } from "../unreal-shared/run-handlers.mjs";
import { listRuns, runsDir } from "../unreal-shared/runs.mjs";
import { fail, fencedPath, readText, resolveProject, SKIP_DIRS, toWorkspaceRelative, walk } from "../unreal-shared/workspace.mjs";
import { matchStruct, projectSchemas } from "./schema.mjs";
import { readCsvTable, readJsonTable, validateTable, writeCsvTable, writeJsonTable } from "./table.mjs";

export const KINDS = ["reimport"];
const HERE = dirname(fileURLToPath(import.meta.url));
const REIMPORT_SCRIPT = join(HERE, "editor", "reimport.py");
const TABLE_MAX = 16 * 1024 * 1024;
const params = (request) => request.body?.params ?? {};
const isTableFile = (name) => /\.(csv|json)$/i.test(name);

/** A JSON file that is a DataTable source: an array whose first object has `Name`. */
function looksLikeJsonTable(text) {
  return /^\s*\[\s*\{[^{}]*"Name"\s*:/.test(text.charCodeAt(0) === 0xfeff ? text.slice(1) : text);
}

async function loadTable(path) {
  const text = await readText(path, TABLE_MAX);
  if (/\.json$/i.test(path)) {
    if (!looksLikeJsonTable(text)) fail("NOT_A_TABLE", "This JSON file is not a DataTable source (an array of rows with Name).");
    try { return readJsonTable(text); } catch (error) { fail("INVALID_TABLE", `The JSON does not parse: ${error.message}`); }
  }
  return readCsvTable(text);
}

async function context(request) {
  const p = params(request);
  const project = await resolveProject(request.workspace, p.projectId);
  return { p, project, schemas: await projectSchemas(project) };
}

/** The file a call names: workspace-relative, a .csv or .json, inside the project. */
async function tableFile(request, project, name) {
  if (typeof name !== "string" || !isTableFile(name)) fail("INVALID_PARAMS", "file is a workspace-relative .csv or .json path, as list_tables gives it.");
  const path = await fencedPath(request.workspace, name);
  const rel = relative(project.dir, path);
  if (rel.startsWith("..") || rel.startsWith(`..${sep}`)) fail("PATH_OUTSIDE_PROJECT", `${name} is not inside ${project.name}.`);
  return path;
}

/** The struct a table is checked against: the one named, or the best match for its columns. */
function structFor(table, schemas, named) {
  if (named) {
    const key = named.startsWith("F") ? named : `F${named}`;
    const s = schemas.rows.get(key) ?? schemas.rows.get(named);
    if (!s) fail("UNKNOWN_STRUCT", `No row struct ${named} in this project's headers. Row structs: ${[...schemas.rows.keys()].join(", ") || "none"}.`);
    return { struct: s, how: "named" };
  }
  const s = matchStruct(table.columns, schemas.rows);
  return s ? { struct: s, how: "matched by columns" } : { struct: undefined, how: "no struct covers these columns" };
}

const schemaView = (struct, enums) => struct && {
  name: struct.name,
  file: struct.file,
  fields: struct.fields.map((f) => ({ name: f.name, type: f.type, ...(f.default !== undefined ? { default: f.default } : {}),
    ...(Object.keys(f.meta).length ? { meta: f.meta } : {}), ...(enums.get(f.type) ? { values: enums.get(f.type).members } : {}) })),
};

/** Write `table` back to `path` whole and atomically, in its own format and style. */
async function saveTable(path, table) {
  const text = table.format === "json" ? writeJsonTable(table) : writeCsvTable(table);
  const tmp = `${path}.${randomBytes(4).toString("hex")}.tmp`;
  await writeFile(tmp, text);
  await rename(tmp, path);
}

/**
 * The value a new row's cell starts with when none is given: what the editor would give it -- the
 * field's C++ default, else zero, `False`, or an enum's first member. A string field starts empty.
 */
export function defaultCell(field, enums, format) {
  if (!field) return format === "json" ? null : "";
  const type = field.type.replace(/^TEnumAsByte<(.+)>$/, "$1");
  const declared = field.default?.replace(/[fF]$/, "").replace(/^TEXT\("(.*)"\)$/, "$1");
  const en = enums.get(type);
  if (en) return declared?.replace(new RegExp(`^${type}::`), "") ?? en.members[0] ?? "";
  if (type === "bool") {
    const value = declared ? /^true$/i.test(declared) : false;
    return format === "json" ? value : value ? "True" : "False";
  }
  if (/^u?int(8|16|32|64)?$|^float$|^double$/.test(type)) {
    const n = declared !== undefined && Number.isFinite(Number(declared)) ? Number(declared) : 0;
    return format === "json" ? n : String(n);
  }
  return format === "json" ? null : "";
}

function rowName(value) {
  if (typeof value !== "string" || !value.trim() || value.length > 256 || /[\r\n",]/.test(value)) fail("INVALID_PARAMS", "A row name is a non-empty string without commas, quotes or line breaks.");
  return value;
}

function cellsFrom(value, table) {
  if (value === null || typeof value !== "object" || Array.isArray(value)) fail("INVALID_PARAMS", "cells is an object of column -> value.");
  const out = {};
  for (const [col, v] of Object.entries(value)) {
    const column = table.columns.find((c) => c.toLowerCase() === col.toLowerCase());
    if (!column) fail("UNKNOWN_COLUMN", `${col} is not a column of this table: ${table.columns.join(", ")}.`);
    if (v !== null && typeof v === "object") fail("INVALID_PARAMS", `${col}: a cell is text, a number or a boolean.`);
    // In a CSV a boolean is written the way Unreal's own exporter writes one: True / False.
    out[column] = table.format === "json" ? v : typeof v === "boolean" ? (v ? "True" : "False") : String(v ?? "");
  }
  return out;
}

/**
 * Apply `change` to the table at `file`, validate the result, and write it -- or refuse, naming the
 * problems the change introduced (problems the file already had do not block an unrelated edit).
 */
async function edit(request, change) {
  if (!request.can_write) fail("FORBIDDEN", "Editing a table needs write access to this workspace.");
  const { p, project, schemas } = await context(request);
  const path = await tableFile(request, project, p.file);
  const table = await loadTable(path);
  const { struct } = structFor(table, schemas, p.struct);
  const key = (x) => `${x.name ?? ""}|${x.column ?? ""}|${x.message}`;
  const before = new Set(validateTable(table, struct, schemas.enums).filter((x) => x.severity === "error").map(key));
  const summary = change(table, { struct, enums: schemas.enums });
  const after = validateTable(table, struct, schemas.enums).filter((x) => x.severity === "error");
  const introduced = after.filter((x) => !before.has(key(x)));
  if (introduced.length && p.allowProblems !== true) {
    fail("INVALID_ROW", `The change was not written: ${introduced.map((x) => `${x.name ?? ""}${x.column ? `.${x.column}` : ""}: ${x.message}`).join("; ")}. Fix the values, or pass allowProblems to write anyway.`, { detail: { problems: introduced } });
  }
  await saveTable(path, table);
  return { file: toWorkspaceRelative(project.root, path), ...summary, rows: table.rows.length, ...(introduced.length ? { writtenWithProblems: introduced } : {}),
    next: "The DataTable asset still holds the old rows; unreal_datatable__reimport_table pushes the file into it." };
}

export const handlers = {
  async "tables.list"(request) {
    const { project, schemas } = await context(request);
    const { files, truncated } = await walk(project.dir, (name) => isTableFile(name), { maxDepth: 10, skip: new Set([...SKIP_DIRS, "config", "plugins", "source"]) });
    const tables = [];
    for (const file of files.slice(0, 500)) {
      const info = await stat(file).catch(() => undefined);
      if (!info || info.size > TABLE_MAX) continue;
      let table;
      try { table = await loadTable(file); } catch { continue; }
      if (table.columns.length === 0) continue;
      const { struct, how } = structFor(table, schemas);
      tables.push({ file: toWorkspaceRelative(project.root, file), format: table.format, rows: table.rows.length, columns: table.columns, struct: struct?.name ?? null, match: how });
    }
    return { projectId: project.id, tables, rowStructs: [...schemas.rows.keys()], ...(truncated ? { truncated: true } : {}) };
  },

  async "table.read"(request) {
    const { p, project, schemas } = await context(request);
    const path = await tableFile(request, project, p.file);
    const table = await loadTable(path);
    const { struct, how } = structFor(table, schemas, p.struct);
    const problems = validateTable(table, struct, schemas.enums);
    let rows = table.rows.map((r, index) => ({ index, name: r.name, cells: r.cells }));
    if (typeof p.filter === "string" && p.filter) {
      const f = p.filter.toLowerCase();
      rows = rows.filter((r) => r.name.toLowerCase().includes(f) || Object.values(r.cells).some((v) => String(v).toLowerCase().includes(f)));
    }
    const offset = Number.isInteger(p.offset) ? Math.max(0, p.offset) : 0;
    const limit = Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, 1000)) : 200;
    return {
      file: toWorkspaceRelative(project.root, path), format: table.format, nameColumn: table.nameColumn, columns: table.columns,
      struct: schemaView(struct, schemas.enums) ?? null, match: how,
      total: rows.length, rows: rows.slice(offset, offset + limit), ...(rows.length > offset + limit ? { more: rows.length - offset - limit } : {}),
      problems: problems.slice(0, 200), ...(problems.length > 200 ? { problemsTruncated: problems.length - 200 } : {}),
    };
  },

  async "table.schema"(request) {
    const { p, schemas } = await context(request);
    if (p.struct) {
      const { struct } = structFor({ columns: [] }, schemas, p.struct);
      return { struct: schemaView(struct, schemas.enums) };
    }
    return { rowStructs: [...schemas.rows.values()].map((s) => schemaView(s, schemas.enums)) };
  },

  async "table.validate"(request) {
    const { p, project, schemas } = await context(request);
    const path = await tableFile(request, project, p.file);
    const table = await loadTable(path);
    const { struct, how } = structFor(table, schemas, p.struct);
    if (!struct) return { file: toWorkspaceRelative(project.root, path), struct: null, match: how, ok: false, problems: [{ severity: "error", message: `No row struct in this project's headers has every column (${table.columns.join(", ")}). Pass struct to name one.` }] };
    const problems = validateTable(table, struct, schemas.enums);
    return { file: toWorkspaceRelative(project.root, path), struct: struct.name, match: how, rows: table.rows.length, ok: !problems.some((x) => x.severity === "error"), problems };
  },

  async "rows.add"(request) {
    const p = params(request);
    return edit(request, (table, { struct, enums }) => {
      const name = rowName(p.name);
      if (table.rows.some((r) => r.name === name)) fail("ROW_EXISTS", `A row named ${name} exists; use unreal_datatable__update_row.`);
      const cells = cellsFrom(p.cells ?? {}, table);
      const fieldOf = (c) => struct?.fields.find((f) => f.name.toLowerCase() === c.toLowerCase());
      const row = { name, cells: Object.fromEntries(table.columns.map((c) => [c, cells[c] ?? defaultCell(fieldOf(c), enums, table.format)])) };
      const at = Number.isInteger(p.index) ? Math.max(0, Math.min(p.index, table.rows.length)) : table.rows.length;
      table.rows.splice(at, 0, row);
      return { added: name, index: at };
    });
  },

  async "rows.update"(request) {
    const p = params(request);
    return edit(request, (table) => {
      const row = table.rows.find((r) => r.name === p.name);
      if (!row) fail("ROW_NOT_FOUND", `No row named ${p.name}.`);
      Object.assign(row.cells, cellsFrom(p.cells ?? {}, table));
      if (p.rename !== undefined) {
        const renamed = rowName(p.rename);
        if (renamed !== row.name && table.rows.some((r) => r.name === renamed)) fail("ROW_EXISTS", `A row named ${renamed} exists.`);
        row.name = renamed;
      }
      return { updated: row.name };
    });
  },

  async "rows.delete"(request) {
    const p = params(request);
    return edit(request, (table) => {
      const index = table.rows.findIndex((r) => r.name === p.name);
      if (index < 0) fail("ROW_NOT_FOUND", `No row named ${p.name}.`);
      table.rows.splice(index, 1);
      return { deleted: p.name };
    });
  },

  async "table.reimport"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Reimporting writes the DataTable asset; it needs write access to this workspace.");
    const { p, project, schemas } = await context(request);
    const path = await tableFile(request, project, p.file);
    const table = await loadTable(path);
    const { struct } = structFor(table, schemas, p.struct);
    const errors = validateTable(table, struct, schemas.enums).filter((x) => x.severity === "error");
    if (errors.length && p.allowProblems !== true) fail("INVALID_TABLE", `The file has ${errors.length} problem(s); the import would drop or mangle those cells. Fix them (unreal_datatable__validate_table lists them), or pass allowProblems.`);
    const engine = await resolveEngine(project, request.body?.config ?? {});
    const run = await startEditorScript(request.workspace, {
      project, engine, kind: "reimport", label: `Reimport ${toWorkspaceRelative(project.root, path)}`,
      script: REIMPORT_SCRIPT, input: { file: path }, details: { file: toWorkspaceRelative(project.root, path) },
    });
    return { run, next: `Poll unreal_datatable__reimport_status with runId ${run.id}; it lists the DataTable assets refilled.` };
  },

  async "reimport.result"(request) {
    const p = params(request);
    const dir = await runsDir(request.workspace);
    const runs = await listRuns(dir, { kind: "reimport" });
    const run = p.runId ? runs.find((r) => r.id === p.runId) : runs[0];
    if (!run) fail("NO_RUNS", "No reimport has run in this workspace.");
    if (["starting", "running", "cancelling", "unresponsive"].includes(run.state)) return { run, note: "Still running." };
    const output = await readScriptOutput(request.workspace, run);
    return { run, tables: output.tables, ...(output.tables.length === 0 ? { note: "No DataTable asset in /Game was imported from this file. Import it once in the editor (as a DataTable of its row struct), then reimports find it." } : {}) };
  },

  ...runHandlers(KINDS),
};


