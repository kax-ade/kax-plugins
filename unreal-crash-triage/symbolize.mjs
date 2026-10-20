/**
 * Turning `module + offset` into function, file and line, with `llvm-symbolizer` and the `.pdb`
 * (or DWARF) beside the binary. One process per call, every address fed on stdin, JSON out.
 *
 * Only a frame whose binary on disk **is the binary that crashed** is symbolized: the minidump's
 * `TimeDateStamp` for the module must equal the PE header's of the file at that path now. A DLL
 * rebuilt since resolves offsets against different code, and an answer of "line 12" that is wrong
 * is worse than none -- so such a frame is left as an offset and says why.
 *
 * Engine binaries from the launcher ship without their `.pdb`s unless the "Editor symbols for
 * debugging" option is installed; their frames stay offsets, marked `noSymbols`, which is fine for
 * what triage is for: finding the frames in the project's own code.
 */
import { execFile, spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { realpath } from "node:fs/promises";
import { inside } from "../unreal-shared/workspace.mjs";
import { readPeTimestamp } from "./minidump.mjs";

/** The symbolizer: the `symbolizerPath` setting, else `llvm-symbolizer` on PATH or in LLVM's default place. */
export async function findSymbolizer(config = {}) {
  if (typeof config.symbolizerPath === "string" && config.symbolizerPath.trim()) {
    return existsSync(config.symbolizerPath.trim()) ? config.symbolizerPath.trim() : undefined;
  }
  const candidates = process.platform === "win32"
    ? ["C:\\Program Files\\LLVM\\bin\\llvm-symbolizer.exe"]
    : ["/usr/bin/llvm-symbolizer", "/usr/local/bin/llvm-symbolizer", "/opt/homebrew/opt/llvm/bin/llvm-symbolizer", "/Library/Developer/CommandLineTools/usr/bin/llvm-symbolizer"];
  const onPath = await new Promise((done) => {
    execFile(process.platform === "win32" ? "where" : "which", ["llvm-symbolizer"], { windowsHide: true, timeout: 5000 }, (error, stdout) => {
      done(error ? undefined : String(stdout).split(/\r?\n/).find((l) => l.trim())?.trim());
    });
  });
  return onPath ?? candidates.find((c) => existsSync(c));
}

/** `[{ obj, offset }]` through one symbolizer run, as `[{ inlined: [{ function, file, line }] } | undefined]`. */
export function runSymbolizer(symbolizer, requests, { timeoutMs = 60_000 } = {}) {
  if (requests.length === 0) return Promise.resolve([]);
  return new Promise((resolve) => {
    const child = spawn(symbolizer, ["--relative-address", "--output-style=JSON", "--demangle", "--inlines"], { windowsHide: true, stdio: ["pipe", "pipe", "ignore"] });
    let out = "";
    const timer = setTimeout(() => child.kill(), timeoutMs);
    child.stdout.on("data", (d) => { out += d; if (out.length > 16 * 1024 * 1024) child.kill(); });
    child.on("error", () => { clearTimeout(timer); resolve(requests.map(() => undefined)); });
    child.on("close", () => {
      clearTimeout(timer);
      const answers = out.split(/\r?\n/).filter((l) => l.trim()).map((l) => { try { return JSON.parse(l); } catch { return undefined; } });
      resolve(requests.map((_, i) => {
        const a = answers[i];
        const symbols = (a?.Symbol ?? []).filter((s) => s.FunctionName && s.FunctionName !== "??");
        return symbols.length ? { inlined: symbols.map((s) => ({ function: s.FunctionName, ...(s.FileName ? { file: s.FileName } : {}), ...(s.Line ? { line: s.Line } : {}) })) } : undefined;
      }));
    });
    // A path in quotes, then the offset: the symbolizer's stdin form for "this binary, this address".
    child.stdin.end(requests.map((r) => `"${r.obj}" ${r.offset}\n`).join(""));
  });
}

/**
 * Symbolize a crash's unsymbolized frames in place. `which` picks the frames (`project` by default;
 * `all` tries engine frames too). Each frame gains `function`/`file`/`line` (and `inlinedBy` for the
 * frames the compiler folded into it), or a `symbols` note saying why it could not.
 */
export async function symbolizeCrash(crash, { symbolizer, which = "project", run = runSymbolizer, peTimestamp = readPeTimestamp, roots = [] } = {}) {
  // Only project and engine binaries: a module path is whatever the minidump says, and a file is
  // opened here only when its real path is inside the workspace or the engine (`roots`).
  const wanted = crash.frames.filter((f) => !f.symbolized && f.offset && f.path && (f.origin === "project" || (which === "all" && f.origin === "engine")));
  const requests = [];
  const stamps = new Map();
  const realRoots = await Promise.all(roots.filter(Boolean).map((r) => realpath(r).catch(() => undefined)));
  // The real path, when it is inside a root: the one opened from here on, so what was checked is
  // what is read -- not a name that could resolve somewhere else by the time it is opened.
  const allowed = async (path) => {
    const real = await realpath(path).catch(() => undefined);
    return real !== undefined && realRoots.some((r) => r && inside(r, real)) ? real : undefined;
  };
  const realOf = new Map();
  for (const frame of wanted) {
    if (!stamps.has(frame.path)) {
      const real = existsSync(frame.path) ? await allowed(frame.path) : undefined;
      if (real) realOf.set(frame.path, real);
      stamps.set(frame.path, !existsSync(frame.path) ? null : real ? await peTimestamp(real) : "outside");
    }
    const onDisk = stamps.get(frame.path);
    if (onDisk === null) { frame.symbols = "binary not found"; continue; }
    if (onDisk === "outside") { frame.symbols = "not symbolized: the binary is outside the workspace and the engine"; continue; }
    // Lines are only right for the very binary that crashed, so both stamps must be known and equal.
    if (onDisk === undefined || frame.timestamp === undefined) {
      frame.symbols = "not symbolized: the binary that crashed cannot be confirmed (no timestamp in the minidump or the file)";
      continue;
    }
    if (onDisk !== frame.timestamp) {
      frame.symbols = "binary rebuilt since the crash; not symbolized, the lines would be wrong";
      continue;
    }
    if (!symbolizer) { frame.symbols = "no llvm-symbolizer found; set the plugin's Symbolizer path"; continue; }
    requests.push(frame);
  }
  const answers = await run(symbolizer, requests.map((f) => ({ obj: realOf.get(f.path) ?? f.path, offset: f.offset })));
  requests.forEach((frame, i) => {
    const answer = answers[i];
    if (!answer) { frame.symbols = frame.origin === "engine" ? "noSymbols" : "no symbols for this address (is the .pdb beside the binary?)"; return; }
    // The symbolizer lists the innermost function first -- the code at the address, with its line --
    // then each function it was inlined into, outward.
    const [innermost, ...outer] = answer.inlined;
    Object.assign(frame, { function: innermost.function, ...(innermost.file ? { file: innermost.file } : {}), ...(innermost.line ? { line: innermost.line } : {}) });
    if (outer.length) frame.inlinedInto = outer.map((s) => s.function);
    frame.symbolized = true;
  });
  return crash;
}
