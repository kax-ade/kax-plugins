/**
 * CSV as RFC 4180 has it -- quoted fields, `""` for a quote, CRLF or LF -- which is what Unreal's
 * DataTable exporter and Insights' table exports both write. Shared by the plugins that read either.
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

/** Rows as objects keyed by the header row's names. */
export function csvObjects(text) {
  const [head, ...rows] = parseCsv(text).filter((r) => !(r.length === 1 && r[0].value === ""));
  if (!head) return [];
  const names = head.map((f) => f.value);
  return rows.map((r) => Object.fromEntries(names.map((n, i) => [n, r[i]?.value ?? ""])));
}
