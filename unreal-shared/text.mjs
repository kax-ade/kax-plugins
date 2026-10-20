/**
 * Text helpers for the files an Unreal project is made of. None of them parse a language: they
 * remove what would make a simple scan lie (a commented-out `Add("X")`, a `//` inside a string) and
 * leave everything else where it was, so offsets and line numbers still mean what they did.
 */

/**
 * `source` with every C-family comment (`//…`, `/* … *\/`) replaced by spaces, newlines kept.
 *
 * String and character literals are skipped rather than scanned, so `"http://x"` survives, and so do
 * C# verbatim (`@"…"`, where `""` is an escaped quote) and raw strings (`"""…"""`). Replacing with
 * spaces rather than deleting keeps every offset, which is what lets a caller report a line number
 * against the original file.
 */
export function stripComments(source) {
  const out = source.split("");
  let i = 0;
  const n = source.length;
  const blank = (from, to) => {
    for (let k = from; k < to; k += 1) if (out[k] !== "\n" && out[k] !== "\r") out[k] = " ";
  };
  while (i < n) {
    const c = source[i];
    const next = source[i + 1];
    if (c === "/" && next === "/") {
      const end = source.indexOf("\n", i);
      const stop = end === -1 ? n : end;
      blank(i, stop);
      i = stop;
    } else if (c === "/" && next === "*") {
      const end = source.indexOf("*/", i + 2);
      const stop = end === -1 ? n : end + 2;
      blank(i, stop);
      i = stop;
    } else if (c === '"' && source.startsWith('"""', i)) {
      const end = source.indexOf('"""', i + 3);
      i = end === -1 ? n : end + 3;
    } else if (c === "@" && next === '"') {
      i += 2;
      while (i < n) {
        if (source[i] === '"' && source[i + 1] === '"') i += 2;
        else if (source[i] === '"') { i += 1; break; } else i += 1;
      }
    } else if (c === '"' || c === "'") {
      i += 1;
      while (i < n && source[i] !== c && source[i] !== "\n") i += source[i] === "\\" ? 2 : 1;
      i += 1;
    } else {
      i += 1;
    }
  }
  return out.join("");
}

/** The 1-based line `offset` falls on. */
export function lineAt(source, offset) {
  let line = 1;
  for (let i = 0; i < offset && i < source.length; i += 1) if (source[i] === "\n") line += 1;
  return line;
}

/**
 * JSON as Unreal writes it: `.uproject` and `.uplugin` are JSON in name, but the editor and people
 * leave `//` comments and trailing commas in them, and UBT accepts both. Comments are stripped
 * (outside strings) and a comma before `]` or `}` dropped, then the result is parsed strictly.
 */
export function parseLenientJson(text) {
  const withoutBom = text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
  const stripped = stripComments(withoutBom);
  let out = "";
  let inString = false;
  for (let i = 0; i < stripped.length; i += 1) {
    const c = stripped[i];
    if (inString) {
      out += c;
      if (c === "\\") { out += stripped[i + 1] ?? ""; i += 1; } else if (c === '"') inString = false;
      continue;
    }
    if (c === '"') { inString = true; out += c; continue; }
    if (c === ",") {
      let j = i + 1;
      while (j < stripped.length && /\s/.test(stripped[j])) j += 1;
      if (stripped[j] === "]" || stripped[j] === "}") continue;
    }
    out += c;
  }
  return JSON.parse(out);
}

/** Every `"…"` string literal in `fragment`, unescaped, in order. */
export function stringLiterals(fragment) {
  const values = [];
  const re = /@"((?:[^"]|"")*)"|"((?:[^"\\\n]|\\.)*)"/g;
  let match;
  while ((match = re.exec(fragment)) !== null) {
    values.push(match[1] !== undefined ? match[1].replace(/""/g, '"') : match[2].replace(/\\(.)/g, "$1"));
  }
  return values;
}

/** `text` cut to `max` characters, with a marker saying how much was cut. */
export function clip(text, max) {
  if (text.length <= max) return text;
  return `${text.slice(0, max)}… [${text.length - max} more characters]`;
}
