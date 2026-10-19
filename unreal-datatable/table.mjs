/**
 * DataTable source files as Unreal reads and writes them, and the checks a cell needs.
 *
 * - **CSV**: the first column is the row name (headed `Name`, `---` or nothing); a field with a
 *   comma, a quote or a line break is quoted, with `""` for a quote. Unreal's own exporter quotes
 *   every string field and writes CRLF; a file is written back in the style it was read in, so an
 *   edit to one row is a diff of one line.
 * - **JSON**: an array of objects, each with `Name` and the fields.
 */

/** RFC 4180 rows of `text`, quoting kept per field so a rewrite can keep it. */
export function parseCsv(text) {
  const rows = [];
  let row = [];
  let field = "";
  let quoted = false;
  let wasQuoted = false;
  let i = 0;
  const src = text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
  const push = () => { row.push({ value: field, quoted: wasQuoted }); field = ""; wasQuoted = false; };
  for (; i < src.length; i += 1) {
    const c = src[i];
    if (quoted) {
      if (c === '"' && src[i + 1] === '"') { field += '"'; i += 1; } else if (c === '"') quoted = false; else field += c;
      continue;
    }
    if (c === '"' && field === "") { quoted = true; wasQuoted = true; continue; }
    if (c === ",") { push(); continue; }
    if (c === "\r" && src[i + 1] === "\n") continue;
    if (c === "\n") { push(); rows.push(row); row = []; continue; }
    field += c;
  }
  if (field !== "" || wasQuoted || row.length) { push(); rows.push(row); }
  return rows;
}

/** A byte-order mark, spelled so it can be seen. */
const BOM = String.fromCharCode(0xfeff);

const needsQuotes = (value) => /[",\r\n]/.test(value) || /^\s|\s$/.test(value);

/** One CSV field: quoted when it must be, or when its column was quoted where it came from. */
export function csvField(value, quote) {
  const text = String(value ?? "");
  return quote || needsQuotes(text) ? `"${text.replace(/"/g, '""')}"` : text;
}

/** A table read from CSV text: `{ format, header, rows: [{ name, cells: {col: value} }], style }`. */
export function readCsvTable(text) {
  const records = parseCsv(text).filter((r) => !(r.length === 1 && r[0].value === ""));
  if (records.length === 0) return { format: "csv", nameColumn: "Name", columns: [], rows: [], style: { eol: "\r\n", quoted: {} } };
  const [head, ...body] = records;
  const nameColumn = head[0].value || "---";
  const columns = head.slice(1).map((f) => f.value);
  const quoted = {};
  // A column's quoting style is how most of its fields were written.
  columns.forEach((col, ci) => {
    const n = body.filter((r) => r[ci + 1]?.quoted).length;
    quoted[col] = n * 2 > body.length;
  });
  const rows = body.map((r) => ({ name: r[0]?.value ?? "", cells: Object.fromEntries(columns.map((col, ci) => [col, r[ci + 1]?.value ?? ""])) }));
  return { format: "csv", nameColumn, columns, rows, style: { eol: /\r\n/.test(text) ? "\r\n" : "\n", quoted, bom: text.charCodeAt(0) === 0xfeff, trailingNewline: /\n$/.test(text) } };
}

export function writeCsvTable(table) {
  const { eol, quoted, bom, trailingNewline } = table.style;
  const lines = [[table.nameColumn, ...table.columns].map((c) => csvField(c, false)).join(",")];
  for (const row of table.rows) lines.push([csvField(row.name, false), ...table.columns.map((col) => csvField(row.cells[col], quoted[col]))].join(","));
  return `${bom ? BOM : ""}${lines.join(eol)}${trailingNewline === false ? "" : eol}`;
}

/** A table read from DataTable JSON: an array of `{ Name, ...fields }`. */
export function readJsonTable(text) {
  const data = JSON.parse(text.charCodeAt(0) === 0xfeff ? text.slice(1) : text);
  if (!Array.isArray(data)) throw Object.assign(new Error("A DataTable JSON file is an array of rows."), { code: "INVALID_TABLE" });
  const columns = [];
  for (const row of data) for (const key of Object.keys(row ?? {})) if (key !== "Name" && !columns.includes(key)) columns.push(key);
  return {
    format: "json", nameColumn: "Name", columns,
    rows: data.map((row) => ({ name: String(row?.Name ?? ""), cells: Object.fromEntries(columns.map((c) => [c, row?.[c]])) })),
    style: { indent: /\n(\t| +)/.exec(text)?.[1] ?? "\t", eol: /\r\n/.test(text) ? "\r\n" : "\n" },
  };
}

export function writeJsonTable(table) {
  const rows = table.rows.map((row) => ({ Name: row.name, ...Object.fromEntries(table.columns.map((c) => [c, row.cells[c]])) }));
  return `${JSON.stringify(rows, null, table.style.indent).replace(/\n/g, table.style.eol)}${table.style.eol}`;
}

const INT_RANGES = {
  int8: [-128, 127], uint8: [0, 255], int16: [-32768, 32767], uint16: [0, 65535],
  int32: [-2147483648, 2147483647], uint32: [0, 4294967295], int64: [-(2 ** 63), 2 ** 63], uint64: [0, 2 ** 64], int: [-2147483648, 2147483647],
};

function balanced(text) {
  let depth = 0;
  for (const c of text) {
    if (c === "(") depth += 1;
    else if (c === ")") { depth -= 1; if (depth < 0) return false; }
  }
  return depth === 0;
}

/**
 * What is wrong with `value` as a `field`, or `undefined` when nothing is. Values are the text a
 * CSV holds (a JSON table's numbers and booleans are stringified first), checked the way Unreal's
 * importer would read them.
 */
export function checkCell(field, value, enums) {
  const text = value === undefined || value === null ? "" : typeof value === "string" ? value : JSON.stringify(value);
  const type = field.type.replace(/^TEnumAsByte<(.+)>$/, "$1");
  if (INT_RANGES[type]) {
    if (!/^[+-]?\d+$/.test(text.trim())) return `"${text}" is not a whole number (${type})`;
    const n = Number(text);
    const [lo, hi] = INT_RANGES[type];
    if (n < lo || n > hi) return `${n} is outside ${type}`;
    return clampProblem(field, n);
  }
  if (type === "float" || type === "double") {
    if (!/^[+-]?(\d+\.?\d*|\.\d+)(e[+-]?\d+)?$/i.test(text.trim())) return `"${text}" is not a number (${type})`;
    return clampProblem(field, Number(text));
  }
  if (type === "bool") return /^(true|false)$/i.test(text.trim()) ? undefined : `"${text}" is not True or False`;
  const en = enums?.get(type);
  if (en) {
    const member = text.trim().replace(new RegExp(`^${type}::`), "");
    return en.members.includes(member) ? undefined : `"${text}" is not a ${type}: ${en.members.join(", ")}`;
  }
  if (/^(TSoftObjectPtr|TSoftClassPtr|TObjectPtr|TSubclassOf)<|^FSoftObjectPath$|^FSoftClassPath$|^U\w+\*$/.test(type)) {
    if (text.trim() === "" || text.trim() === "None") return undefined;
    return /^(\w+'?)?\/?["']?\/(?:Game|Engine|Script|\w+)\//.test(text.trim()) ? undefined : `"${text}" is not an object path like /Game/Folder/Asset.Asset`;
  }
  if (/^(TArray|TSet|TMap)<|^F(Vector|Vector2D|Rotator|Color|LinearColor|Transform|IntPoint|GameplayTag)/.test(type) || /^F\w+$/.test(type) && !/^F(String|Name|Text)$/.test(type)) {
    if (text.trim() === "" || text.trim() === "()") return undefined;
    return text.trim().startsWith("(") && balanced(text) ? undefined : `"${text}" is not a ${type} value; Unreal writes these in parentheses, like (X=1,Y=2)`;
  }
  return undefined;
}

function clampProblem(field, n) {
  const min = field.meta?.ClampMin !== undefined ? Number(field.meta.ClampMin) : undefined;
  const max = field.meta?.ClampMax !== undefined ? Number(field.meta.ClampMax) : undefined;
  if (min !== undefined && Number.isFinite(min) && n < min) return `${n} is below ClampMin ${min}`;
  if (max !== undefined && Number.isFinite(max) && n > max) return `${n} is above ClampMax ${max}`;
  return undefined;
}

/**
 * Every problem in a table against `struct`: unknown columns, struct fields with no column, empty or
 * duplicate row names, and each cell `checkCell` rejects -- as `[{ row, column?, message }]`.
 */
export function validateTable(table, struct, enums) {
  const problems = [];
  if (!struct) return problems;
  const byName = new Map(struct.fields.map((f) => [f.name.toLowerCase(), f]));
  for (const col of table.columns) if (!byName.has(col.toLowerCase())) problems.push({ column: col, message: `${col} is not a field of ${struct.name}; the importer ignores it` });
  const present = new Set(table.columns.map((c) => c.toLowerCase()));
  for (const f of struct.fields) if (!present.has(f.name.toLowerCase())) problems.push({ column: f.name, severity: "warning", message: `${struct.name}.${f.name} has no column; every row gets its default` });
  const seen = new Map();
  table.rows.forEach((row, index) => {
    if (!row.name.trim()) problems.push({ row: index, message: "a row has no name" });
    else if (/\s/.test(row.name)) problems.push({ row: index, name: row.name, severity: "warning", message: `row name "${row.name}" contains whitespace` });
    if (seen.has(row.name)) problems.push({ row: index, name: row.name, message: `row name "${row.name}" is used twice (also row ${seen.get(row.name)})` });
    else seen.set(row.name, index);
    for (const col of table.columns) {
      const field = byName.get(col.toLowerCase());
      if (!field) continue;
      const message = checkCell(field, row.cells[col], enums);
      if (message) problems.push({ row: index, name: row.name, column: col, message });
    }
  });
  return problems.map((p) => ({ severity: "error", ...p }));
}
