/**
 * `cadre.unreal-crash-triage`: a project's crash reports (`Saved/Crashes/`), reduced to what a fix
 * needs -- the frames that are in the project's own code, symbolized to function, file and line --
 * and grouped by signature so thirty reports of one bug read as one bug with thirty occurrences.
 *
 * Read-only: nothing here deletes a report, launches anything but `llvm-symbolizer`, or writes a
 * file. Crash folders are found under the project the daemon authorised, never named by a caller.
 */
import { resolveEngine } from "../unreal-shared/engine.mjs";
import { fail, resolveProject } from "../unreal-shared/workspace.mjs";
import { crashDirectories, crashSignature, logEvidence, readCrash } from "./crashes.mjs";
import { readMinidumpFile } from "./minidump.mjs";
import { findSymbolizer, symbolizeCrash } from "./symbolize.mjs";

const params = (request) => request.body?.params ?? {};
const config = (request) => request.body?.config ?? {};
const CRASH_ID = /^[A-Za-z0-9._-]{1,200}$/;

/** Crashes read per call: a project with hundreds of reports is summarised from its newest. */
const SCAN_LIMIT = 100;

async function context(request) {
  const project = await resolveProject(request.workspace, params(request).projectId);
  const engine = await resolveEngine(project, config(request)).catch(() => undefined);
  return { project, engine, options: { root: project.root, engineRoot: engine?.root, readMinidump: readMinidumpFile } };
}

/** The first frame in project code -- where triage starts -- or the top frame when none is. */
function headline(crash) {
  const own = crash.frames.find((f) => f.origin === "project");
  const raise = crash.python?.frames.at(-1);
  if (!own && raise) return `${raise.file}:${raise.line} in ${raise.function} -- ${crash.python.exception.type}${crash.python.exception.message ? `: ${crash.python.exception.message.slice(0, 200)}` : ""}`;
  const frame = own ?? crash.frames.find((f) => f.module);
  if (!frame) return undefined;
  const where = frame.file ? ` (${frame.file}${frame.line ? `:${frame.line}` : ""})` : "";
  return `${frame.module}${frame.function ? `!${frame.function}` : ` + ${frame.offset}`}${where}`;
}

function summary(crash) {
  const sig = crashSignature(crash);
  return {
    id: crash.id,
    time: crash.time,
    type: crash.type,
    message: crash.message.split(/\r?\n/).filter(Boolean).slice(0, 3).join(" ").slice(0, 400),
    executable: crash.executable,
    signature: sig.id,
    projectFrames: crash.frames.filter((f) => f.origin === "project").length,
    ...(headline(crash) ? { firstFrame: headline(crash) } : {}),
  };
}

/**
 * The newest crashes, read and their project frames symbolized -- always, because the signature is
 * computed from those frames: a crash must carry one signature whichever tool reports it.
 */
async function newestCrashes(project, options, limit, symbolizer) {
  const entries = await crashDirectories(project.dir, limit);
  const crashes = [];
  for (const entry of entries) {
    const crash = await symbolizeCrash(await readCrash(entry, options), { symbolizer });
    // No frame of the project's own: a script may be what failed. Its traceback (from the end of
    // the log, at most 256 KiB of it) is what tells one broken script from another.
    if (crash.log && !crash.frames.some((f) => f.origin === "project")) {
      const evidence = await logEvidence(crash.log.path, crash.log.size, { tail: 0, windowBytes: 256 * 1024 }).catch(() => undefined);
      if (evidence?.python) crash.python = evidence.python;
    }
    crashes.push(crash);
  }
  return crashes;
}

export const handlers = {
  async "crash.list"(request) {
    const p = params(request);
    const { project, options } = await context(request);
    const limit = Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, SCAN_LIMIT)) : 20;
    const crashes = await newestCrashes(project, options, limit, await findSymbolizer(config(request)));
    return { projectId: project.id, crashes: crashes.map(summary), ...(crashes.length === 0 ? { note: `No crash reports under ${project.name}/Saved/Crashes.` } : {}) };
  },

  async "crash.explain"(request) {
    const p = params(request);
    const { project, options } = await context(request);
    const entries = await crashDirectories(project.dir, SCAN_LIMIT * 5);
    if (entries.length === 0) fail("NO_CRASHES", `${project.name} has no crash reports under Saved/Crashes.`);
    let entry;
    if (p.crashId !== undefined) {
      if (typeof p.crashId !== "string" || !CRASH_ID.test(p.crashId)) fail("INVALID_PARAMS", "crashId is a crash folder name, as list_crashes gives it.");
      entry = entries.find((e) => e.id === p.crashId);
      if (!entry) fail("CRASH_NOT_FOUND", `There is no crash ${p.crashId} under ${project.name}/Saved/Crashes.`);
    } else entry = entries[0];
    const crash = await readCrash(entry, options);
    const symbolizer = await findSymbolizer(config(request));
    await symbolizeCrash(crash, { symbolizer, which: p.allFrames === true ? "all" : "project" });
    const projectFrames = crash.frames.filter((f) => f.origin === "project");
    const evidence = crash.log ? await logEvidence(crash.log.path, crash.log.size, { tail: Number.isInteger(p.logLines) ? Math.max(0, Math.min(p.logLines, 200)) : 30 }) : undefined;
    if (evidence?.python && !projectFrames.length) crash.python = evidence.python;
    const frameView = (f) => ({
      module: f.module, origin: f.origin,
      ...(f.function ? { function: f.function } : { offset: f.offset }),
      ...(f.file ? { file: f.file } : {}), ...(f.line ? { line: f.line } : {}),
      ...(f.inlinedInto ? { inlinedInto: f.inlinedInto } : {}),
      ...(f.symbols && f.symbols !== "noSymbols" ? { symbols: f.symbols } : {}),
    });
    const frames = crash.frames.filter((f) => f.module);
    return {
      projectId: project.id,
      crash: { ...summary(crash), engineVersion: crash.engineVersion, configuration: crash.configuration, secondsSinceStart: crash.secondsSinceStart, unattended: crash.unattended, fullMessage: crash.message.slice(0, 4000) },
      // The answer the issue asks for: the frames in project source rather than engine code.
      projectFrames: projectFrames.map(frameView),
      frames: (p.allFrames === true ? frames : frames.slice(0, 25)).map(frameView),
      ...(frames.length > 25 && p.allFrames !== true ? { framesTruncated: frames.length - 25 } : {}),
      ...(evidence ? { log: evidence } : {}),
      ...(!symbolizer ? { note: "llvm-symbolizer was not found, so frames are module + offset. Install LLVM or set the Symbolizer path setting." } : {}),
      ...(!crash.hasMinidump ? { note: "The report has no readable minidump, so frames could not be tied to binaries on disk." } : {}),
    };
  },

  async "crash.cluster"(request) {
    const p = params(request);
    const { project, options } = await context(request);
    // Symbolized (in newestCrashes) so two builds of one bug, at different offsets, fold together by function.
    const crashes = await newestCrashes(project, options, Number.isInteger(p.limit) ? Math.max(1, Math.min(p.limit, SCAN_LIMIT)) : SCAN_LIMIT, await findSymbolizer(config(request)));
    const groups = new Map();
    for (const crash of crashes) {
      const sig = crashSignature(crash);
      const group = groups.get(sig.id) ?? { signature: sig.id, key: sig.key, count: 0, first: crash.time, last: crash.time, crashIds: [], example: summary(crash) };
      group.count += 1;
      if (crash.time < group.first) group.first = crash.time;
      if (crash.time > group.last) { group.last = crash.time; group.example = summary(crash); }
      if (group.crashIds.length < 20) group.crashIds.push(crash.id);
      groups.set(sig.id, group);
    }
    return { projectId: project.id, scanned: crashes.length, clusters: [...groups.values()].sort((a, b) => b.count - a.count || b.last.localeCompare(a.last)) };
  },

  async "crash.log"(request) {
    const p = params(request);
    const { project, options } = await context(request);
    if (typeof p.crashId !== "string" || !CRASH_ID.test(p.crashId)) fail("INVALID_PARAMS", "crashId is a crash folder name, as list_crashes gives it.");
    const entry = (await crashDirectories(project.dir, SCAN_LIMIT * 5)).find((e) => e.id === p.crashId);
    if (!entry) fail("CRASH_NOT_FOUND", `There is no crash ${p.crashId} under ${project.name}/Saved/Crashes.`);
    const crash = await readCrash(entry, options);
    if (!crash.log) fail("NO_LOG", `Crash ${p.crashId} has no log.`);
    return { crashId: crash.id, ...(await logEvidence(crash.log.path, crash.log.size, { tail: Number.isInteger(p.lines) ? Math.max(1, Math.min(p.lines, 500)) : 100 })) };
  },
};
