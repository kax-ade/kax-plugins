/**
 * Structured diagnostics out of an UnrealBuildTool / AutomationTool / editor log.
 *
 * This is `cadre.unreal-build`'s deliverable (issue #15): 40,000 lines of `LogCompile` is not
 * something a person or a model reads usefully, so the log is reduced to records --
 * `{ severity, kind, file, line, column, code, message }` -- with the context a fix needs (the
 * source snippet the compiler printed, its `note:` lines, the include chain) attached to the error
 * it belongs to rather than left as lines of their own.
 *
 * Every shape below was taken from a real log (UE 5.7, MSVC 14.44, `unreal-shared/fixtures/`), not
 * from documentation. A line no rule recognises is not a diagnostic; that is deliberate, because a
 * parser that guesses turns `Compile [x64] ErrorHandling.cpp` into an error.
 */

/** `file(line[,col]): severity [CODE]: message` -- MSVC, the C# compiler (Build.cs) and UHT. */
const PAREN_FORM = /^\s*(?<file>(?:[A-Za-z]:)?[^:\r\n]*?[^\s:])\((?<line>\d+)(?:,(?<column>\d+))?(?:,\d+,\d+)?\)\s*:\s*(?<severity>fatal error|error|warning|note|info)\b\s*(?<code>[A-Z]{1,4}\d{1,5})?\s*:\s*(?<message>.*)$/i;
/** `file:line[:col]: severity: message [-Wflag]` -- clang and gcc (Mac, Linux, Android). */
const COLON_FORM = /^\s*(?<file>(?:[A-Za-z]:)?[^:\r\n]*?[^\s:]):(?<line>\d+):(?:(?<column>\d+):)?\s*(?<severity>fatal error|error|warning|note):\s*(?<message>.*?)(?:\s+\[(?<flag>-W[^\]]+)\])?\s*$/;
/** `ProbeActor.cpp.obj : error LNK2019: …`, `LINK : fatal error LNK1104: …` -- the MSVC linker. */
const MSVC_LINK = /^\s*(?<object>(?:[A-Za-z]:)?[^:\r\n]+?)\s*:\s*(?<severity>fatal error|error|warning)\s+(?<code>LNK\d{4})\s*:\s*(?<message>.*)$/i;
/** `ld.lld: error: …`, `ld: warning: …` -- the clang-family linkers. */
const LD_FORM = /^\s*(?<tool>ld(?:\.lld)?|lld-link|ld64\.lld)\s*:\s*(?<severity>error|warning)\s*:\s*(?<message>.*)$/;
/** `UnrealBuildTool : error : …` -- older UBT and some platform toolchains. */
const UBT_PREFIX = /^\s*(?:UnrealBuildTool|UBT)\s*:\s*(?<severity>error|warning)\s*:\s*(?<message>.*)$/i;
/** `LogCook: Error: …`, with or without the editor's `[timestamp][frame]` prefix -- UAT, cook, editor. */
const UE_LOG = /(?<category>Log[A-Za-z0-9_]+):\s+(?<severity>Error|Warning|Fatal):\s+(?<message>.*)$/;
/** `ERROR: …` / `WARNING: …` at the start of an AutomationTool line. */
const UAT_PREFIX = /^\s*(?<severity>ERROR|WARNING):\s+(?<message>.+)$/;
/** UBT's own failures, which say "error" nowhere -- a rules error is just a sentence. */
const UBT_SENTENCES = [
  { re: /^Could not find definition for module '(?<module>[^']+)'(?<rest>.*)$/, kind: "rules", hint: "The module is not in this project, its enabled plugins, or the engine. Check the name (find_module), or enable the plugin that provides it." },
  { re: /^Unable to find plugin '(?<plugin>[^']+)'(?<rest>.*)$/, kind: "rules", hint: "The plugin is referenced by the .uproject or a .uplugin but is not installed for this engine." },
  { re: /^Unable to build while Live Coding is active\.(?<rest>.*)$/, kind: "ubt", hint: "Close the editor (or press Ctrl+Alt+F11 in it to compile with Live Coding), then build again." },
  { re: /^(?:Expecting to find a type to be declared in a (?:target|module) rules named|Couldn't find (?:target|module) rules file for) (?<rest>.*)$/, kind: "rules" },
  { re: /^Unable to instantiate (?:module|instance of) '(?<module>[^']+)'(?<rest>.*)$/, kind: "rules" },
  { re: /^(?:Target|Module) '(?<name>[^']+)' (?:not found|is not a valid)(?<rest>.*)$/, kind: "rules" },
  { re: /^Missing precompiled manifest for '(?<module>[^']+)'(?<rest>.*)$/, kind: "rules", hint: "A module of an installed engine plugin was not prebuilt for this configuration; enable it only for configurations it ships for." },
  { re: /^Unhandled exception: (?<rest>.*)$/, kind: "ubt" },
  { re: /^No valid Visual C\+\+ toolchain was found(?<rest>.*)$/, kind: "toolchain", hint: "UnrealBuildTool found no usable MSVC. Install the Visual Studio component the message names; if it is installed and the build works from a terminal, the tool was started without the environment it needs." },
  { re: /^Visual Studio \d{4}(?: x64)? must be installed in order to build this target\.?(?<rest>.*)$/, kind: "toolchain" },
  { re: /^(?:Unable to find|Could not find) (?:a )?(?:valid )?(?:installation of )?(?:the )?(?:Windows SDK|NetFxSDK|Xcode|clang|Android NDK|Android SDK)(?<rest>.*)$/i, kind: "toolchain" },
  { re: /^Platform (?<name>\w+) is not a valid platform to build\.?(?<rest>.*)$/, kind: "toolchain", hint: "The platform's SDK is not installed, or the engine was installed without that platform's support." },
];
/** `Result: Failed (OtherCompilationError)` / `Result: Succeeded` -- UBT's verdict. */
const UBT_RESULT = /^Result:\s+(?<outcome>Succeeded|Failed|Cancelled)(?:\s+\((?<reason>[^)]+)\))?/;
/** `AutomationTool exiting with ExitCode=25 (Error_UnknownCookFailure)`. */
const UAT_EXIT = /AutomationTool exit(?:ing|ed) with ExitCode=(?<code>-?\d+)(?:\s+\((?<reason>[^)]+)\))?/;
/** `[3/10] Compile [x64] ProbeActor.cpp` -- UBT's action counter. */
const PROGRESS = /^\[(?<done>\d+)\/(?<total>\d+)\]\s+(?<action>.+)$/;
/** clang's `In file included from a.h:3:` preamble, which belongs to the error after it. */
const INCLUDED_FROM = /^(?:In file included from|\s+from)\s+(?<file>.+?):(?<line>\d+)(?::\d+)?[:,]?\s*$/;
/** The caret line under a compiler's source excerpt: whitespace, `^`, and perhaps `~~~`. */
const CARET = /^\s*\^[~\s]*$/;
/** A `.uasset`/`.umap` path or a `/Game/...` object path inside a message. */
const ASSET_PATH = /(\/(?:Game|Engine|[A-Z][A-Za-z0-9_]*)\/[A-Za-z0-9_/.-]+|[A-Za-z]:[\\/][^\s"']+?\.(?:uasset|umap))/;

const normalSeverity = (s) => {
  const lower = s.toLowerCase();
  if (lower === "fatal error" || lower === "fatal" || lower === "error") return "error";
  if (lower === "warning") return "warning";
  if (lower === "note" || lower === "info") return "note";
  return lower;
};

function kindOf(file, code, fallback) {
  if (code && /^CS\d/i.test(code)) return "csharp";
  if (code && /^LNK/i.test(code)) return "link";
  if (file && /\.cs$/i.test(file)) return "csharp";
  return fallback;
}

/**
 * `{ diagnostics, summary, result, progress }` for a log.
 *
 * - `diagnostics` are errors and warnings, in log order, de-duplicated: the same error from the
 *   same place is one record with `count`, because a unity build or a header included by thirty
 *   files reports it thirty times.
 * - `result` is the tool's own verdict when it printed one (`Result: Failed (RulesError)`, an
 *   AutomationTool exit code), which is the line that says *why* a build with no compiler errors
 *   still failed.
 * - `progress` is the last `[n/total]` action counter, for a status line.
 *
 * `options.root` (the workspace) and `options.engineRoot` let each record say where it is:
 * `relativeFile` inside the workspace, and `origin` `project` / `engine` / `other`.
 */
export function parseDiagnostics(text, options = {}) {
  const lines = text.split(/\r?\n/);
  const out = [];
  const seen = new Map();
  let last;
  let snippetTarget;
  let includedFrom = [];
  let result;
  let resultLine = -1;
  let progress;
  const norm = (path) => (path ?? "").replace(/\\/g, "/").toLowerCase();
  const root = options.root ? norm(options.root).replace(/\/$/, "") + "/" : undefined;
  const engineRoot = options.engineRoot ? norm(options.engineRoot).replace(/\/$/, "") + "/" : undefined;

  const place = (record) => {
    if (record.file) {
      const n = norm(record.file);
      if (root && n.startsWith(root)) {
        record.relativeFile = record.file.slice(root.length).replace(/\\/g, "/");
        record.origin = "project";
      } else if (engineRoot && n.startsWith(engineRoot)) record.origin = "engine";
      else record.origin = /[\\/]Engine[\\/](?:Source|Plugins)[\\/]/i.test(record.file) ? "engine" : "other";
    }
    return record;
  };

  const push = (record, lineIndex) => {
    if (record.severity === "note") {
      if (last) {
        const note = { file: record.file, line: record.line, column: record.column, message: record.message };
        (last.notes ??= []).push(note);
        snippetTarget = note;
      }
      return;
    }
    // An include chain is the preamble of the compile error printed right after it, and of nothing
    // else: a link or cook record never inherits one, and any other line in between drops it.
    if (includedFrom.length && record.kind === "compile") record.includedFrom = includedFrom;
    includedFrom = [];
    const key = [record.severity, norm(record.file), record.line, record.column, record.code, record.message].join("|");
    const existing = seen.get(key);
    if (existing) { existing.count += 1; last = existing; snippetTarget = undefined; return; }
    record.count = 1;
    record.logLine = lineIndex + 1;
    place(record);
    seen.set(key, record);
    out.push(record);
    last = record;
    snippetTarget = record;
  };

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (line.trim() === "") { last = undefined; includedFrom = []; continue; }
    // MSVC prints the offending source line verbatim and a caret under the column. The source line
    // is whatever the file held -- unindented, and able to look like anything -- so it is recognised
    // by the caret after it, before any rule gets to read it as a diagnostic of its own.
    if (snippetTarget && CARET.test(lines[i + 1] ?? "") && !CARET.test(line)) {
      snippetTarget.snippet ??= [];
      snippetTarget.snippet.push(line.replace(/\s+$/, ""), lines[i + 1].replace(/\s+$/, ""));
      i += 1;
      continue;
    }
    let m;
    // The verdict kept is the last one, with the line it is on: a BuildCookRun log carries UBT's
    // `Result: Succeeded` for its compile step and AutomationTool's exit code at the very end.
    if ((m = UBT_RESULT.exec(line))) { result = { tool: "UnrealBuildTool", outcome: m.groups.outcome, reason: m.groups.reason }; resultLine = i; last = undefined; includedFrom = []; continue; }
    if ((m = UAT_EXIT.exec(line))) {
      const code = Number(m.groups.code);
      result = { tool: "AutomationTool", outcome: code === 0 ? "Succeeded" : "Failed", reason: m.groups.reason, exitCode: code };
      resultLine = i;
      last = undefined;
      includedFrom = [];
      continue;
    }
    if ((m = PROGRESS.exec(line))) { progress = { done: Number(m.groups.done), total: Number(m.groups.total), action: m.groups.action.trim() }; last = undefined; includedFrom = []; continue; }
    if ((m = INCLUDED_FROM.exec(line))) { includedFrom.push({ file: m.groups.file.trim(), line: Number(m.groups.line) }); continue; }
    if ((m = MSVC_LINK.exec(line))) {
      push({ severity: normalSeverity(m.groups.severity), kind: "link", code: m.groups.code.toUpperCase(), message: m.groups.message.trim(), object: m.groups.object.trim(),
        ...(/LNK1104/i.test(m.groups.code) ? { hint: "The file is locked or missing -- usually the editor or game still running with the module loaded. Close it and build again." } : {}),
        ...(/LNK2019|LNK2001/i.test(m.groups.code) ? { hint: "Declared but not defined, or defined in a module this one does not depend on: add the defining module to the Build.cs dependencies, or check the *_API export macro." } : {}),
      }, i);
      continue;
    }
    if ((m = PAREN_FORM.exec(line))) {
      const file = m.groups.file.trim();
      const code = m.groups.code?.toUpperCase();
      const uht = !code && /^(?:error|warning)$/i.test(m.groups.severity) && /^[A-Z]/.test(m.groups.severity) && /\.(h|hpp|inl)$/i.test(file);
      push({ severity: normalSeverity(m.groups.severity), kind: uht ? "uht" : kindOf(file, code, "compile"), file, line: Number(m.groups.line),
        ...(m.groups.column ? { column: Number(m.groups.column) } : {}), ...(code ? { code } : {}), message: m.groups.message.trim() }, i);
      continue;
    }
    if ((m = COLON_FORM.exec(line)) && !/^https?$/i.test(m.groups.file)) {
      push({ severity: normalSeverity(m.groups.severity), kind: "compile", file: m.groups.file.trim(), line: Number(m.groups.line),
        ...(m.groups.column ? { column: Number(m.groups.column) } : {}), ...(m.groups.flag ? { code: m.groups.flag } : {}), message: m.groups.message.trim() }, i);
      continue;
    }
    if ((m = LD_FORM.exec(line))) { push({ severity: m.groups.severity, kind: "link", message: m.groups.message.trim() }, i); continue; }
    if ((m = UBT_PREFIX.exec(line))) { push({ severity: m.groups.severity.toLowerCase(), kind: "ubt", message: m.groups.message.trim() }, i); continue; }
    const sentence = UBT_SENTENCES.find((rule) => rule.re.test(line.trim()));
    if (sentence) {
      const groups = sentence.re.exec(line.trim()).groups ?? {};
      push({ severity: "error", kind: sentence.kind, message: line.trim(), ...(groups.module ? { module: groups.module } : {}), ...(groups.plugin ? { plugin: groups.plugin } : {}), ...(sentence.hint ? { hint: sentence.hint } : {}) }, i);
      continue;
    }
    if ((m = UE_LOG.exec(line))) {
      const asset = ASSET_PATH.exec(m.groups.message)?.[1];
      push({ severity: normalSeverity(m.groups.severity), kind: /cook/i.test(m.groups.category) ? "cook" : "log", category: m.groups.category, message: m.groups.message.trim(), ...(asset ? { asset } : {}) }, i);
      continue;
    }
    if ((m = UAT_PREFIX.exec(line))) { push({ severity: m.groups.severity.toLowerCase(), kind: "uat", message: m.groups.message.trim() }, i); continue; }
    // A compiler's source excerpt and caret, or a template's "with [ … ]" context, follow the error
    // they belong to, indented. Kept with it, up to a few lines; anything else ends the record.
    if (last && /^[\t ]/.test(line) && !/^\s+at\s/.test(line)) {
      // The excerpt goes to whatever printed last: the error, or the `note:` under it.
      if (snippetTarget) {
        snippetTarget.snippet ??= [];
        if (snippetTarget.snippet.length < 6) snippetTarget.snippet.push(line.replace(/\s+$/, ""));
      }
      continue;
    }
    if (last && /^\s+at\s/.test(line)) continue; // a .NET stack trace under an exception
    last = undefined;
  }

  // A tool that says it failed but printed nothing a rule above reads as an error still failed:
  // a build with no diagnostics must never read as one with nothing wrong. The verdict becomes the
  // error, with the lines just before it -- where UBT and UAT put their explanation -- as its text.
  if (result && result.outcome === "Failed" && !out.some((d) => d.severity === "error")) {
    const at = resultLine;
    const context = lines.slice(Math.max(0, at - 6), at).map((l) => l.trim())
      .filter((l) => l && !PROGRESS.test(l) && !/^(?:Log file|Total execution time|Trace written|Using |Creating makefile|Invalidating makefile|Determining max actions|Executing up to|Building )/i.test(l));
    out.push(place({
      severity: "error", kind: "result", count: 1, logLine: at + 1,
      message: context.length ? context.join(" ") : `${result.tool} failed${result.reason ? ` (${result.reason})` : ""} without printing a diagnostic. Read the log.`,
      ...(result.reason ? { code: result.reason } : {}),
    }));
  }
  const errors = out.filter((d) => d.severity === "error");
  const warnings = out.filter((d) => d.severity === "warning");
  const byKind = {};
  for (const d of out) byKind[d.kind] = (byKind[d.kind] ?? 0) + 1;
  return {
    diagnostics: out,
    summary: { errors: errors.length, warnings: warnings.length, byKind, firstError: errors[0] ? describe(errors[0]) : undefined },
    ...(result ? { result } : {}),
    ...(progress ? { progress } : {}),
  };
}

/** One line for a person: `Source/X/Private/A.cpp:10:17 error C2065: 'Y': undeclared identifier`. */
export function describe(d) {
  const where = d.relativeFile ?? d.file ?? d.object ?? d.asset;
  const at = where ? `${where}${d.line ? `:${d.line}` : ""}${d.column ? `:${d.column}` : ""} ` : "";
  return `${at}${d.severity}${d.code ? ` ${d.code}` : ""}: ${d.message}`;
}

/**
 * The records a caller asked for: `severity` (`error`, `warning`, or both), an `origin` filter, and
 * at most `limit`, errors before warnings. `truncated` says how many were left out.
 */
export function selectDiagnostics(parsed, { severity = "all", origin, limit = 50 } = {}) {
  let list = parsed.diagnostics;
  if (severity === "error" || severity === "warning") list = list.filter((d) => d.severity === severity);
  if (origin) list = list.filter((d) => d.origin === origin);
  list = [...list].sort((a, b) => (a.severity === b.severity ? a.logLine - b.logLine : a.severity === "error" ? -1 : 1));
  const cap = Math.max(1, Math.min(limit, 500));
  return { diagnostics: list.slice(0, cap), truncated: Math.max(0, list.length - cap) };
}
