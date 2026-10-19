/**
 * `cadre.unreal-insights`: Unreal Insights traces (`.utrace`) turned into something an agent can
 * reason about for "why is this level slow" -- a frame-time series with its hitches, the hottest
 * functions, and a regression delta between two traces (gear-cadre-plugins#15, Tier 3).
 *
 * The trace viewer is not reimplemented. An analysis is a logged run of **UnrealInsights itself**,
 * headless (`-NoUI -AutoQuit`), told by `-ExecOnAnalysisCompleteCmd` to export its own tables --
 * timer statistics and the frame scope's timing events -- into the run's directory; everything here
 * reads those CSVs. A capture runs the project in `-game` with `-trace=` for a set time.
 */
import { existsSync } from "node:fs";
import { readFile, stat, writeFile } from "node:fs/promises";
import { basename, join } from "node:path";
import { hostPlatform, requireTool, resolveEngine, spawnSpec } from "../unreal-shared/engine.mjs";
import { toolEnvironment } from "../unreal-shared/environment.mjs";
import { defaultTarget, listTargets } from "../unreal-shared/project.mjs";
import { runHandlers } from "../unreal-shared/run-handlers.mjs";
import { listRuns, runsDir, startRun } from "../unreal-shared/runs.mjs";
import { fail, fencedPath, resolveProject, SKIP_DIRS, toWorkspaceRelative, walk } from "../unreal-shared/workspace.mjs";
import { compare, frameStats, hotFunctions, timerStats } from "./analysis.mjs";

export const KINDS = ["trace-analysis", "trace-capture"];
const CHANNELS = ["cpu", "frame", "gpu", "log", "bookmark", "counters", "loadtime", "memory", "task", "stats", "file", "net", "object", "animation"];
const THREAD = /^[A-Za-z][A-Za-z0-9_]{0,63}$/;
const TIMER = /^[A-Za-z_][A-Za-z0-9_:]{0,127}$/;
const CONSOLE = /^[A-Za-z][A-Za-z0-9_.]{0,63}(?: [A-Za-z0-9_.+-]{1,64}){0,4}$/;
const MAP = /^\/[A-Za-z0-9_][A-Za-z0-9_/.-]{0,255}$/;
const NAME = /^[A-Za-z0-9_-]{1,64}$/;
const params = (request) => request.body?.params ?? {};

async function prepare(request) {
  const project = await resolveProject(request.workspace, params(request).projectId);
  const engine = await resolveEngine(project, request.body?.config ?? {});
  return { project, engine };
}

/** A `.utrace` the call names, inside the workspace, with what identifies its content. */
async function traceFile(request, name) {
  if (typeof name !== "string" || !/\.utrace$/i.test(name)) fail("INVALID_PARAMS", "A trace is a workspace-relative .utrace path, as list_traces gives it.");
  const path = await fencedPath(request.workspace, name);
  const info = await stat(path);
  return { path, rel: name, size: info.size, mtimeMs: Math.round(info.mtimeMs) };
}

/** The finished analysis of exactly this trace content and thread, if there is one. */
async function existingAnalysis(request, trace, thread) {
  const runs = await listRuns(await runsDir(request.workspace), { kind: "trace-analysis", limit: 30 });
  return runs.find((r) => r.state === "succeeded" && r.details.file === trace.rel && r.details.size === trace.size && r.details.mtimeMs === trace.mtimeMs && r.details.thread === thread);
}

/** Start Insights on `trace`, exporting into the run's directory. */
async function startAnalysis(request, engine, project, trace, thread, frameTimer) {
  const insights = requireTool(engine, "insights");
  return startRun(request.workspace, {
    kind: "trace-analysis",
    label: `Analyse ${basename(trace.path)} (${thread})`,
    projectId: project.id,
    cwd: project.dir,
    command: async (runPath) => {
      const commands = [
        `TimingInsights.ExportTimerStatistics ${join(runPath, "timers.csv").replace(/\\/g, "/")} -threads=${thread}`,
        `TimingInsights.ExportTimingEvents ${join(runPath, "frames.csv").replace(/\\/g, "/")} -threads=${thread} -timers=${frameTimer} -columns=ThreadId,TimerName,StartTime,EndTime,Duration,Depth`,
        `TimingInsights.ExportThreads ${join(runPath, "threads.csv").replace(/\\/g, "/")}`,
      ];
      await writeFile(join(runPath, "commands.txt"), `${commands.join("\n")}\n`);
      return spawnSpec(insights, [
        `-OpenTraceFile=${trace.path}`, `-ABSLOG=${join(runPath, "insights.log")}`, "-AutoQuit", "-NoUI",
        `-ExecOnAnalysisCompleteCmd=@=${join(runPath, "commands.txt")}`, "-log",
      ]);
    },
    env: toolEnvironment(),
    details: { engineRoot: engine.root, file: trace.rel, size: trace.size, mtimeMs: trace.mtimeMs, thread, frameTimer },
  });
}

/** An analysis read back: the frame series and the timers, or a refusal that says what is missing. */
async function readAnalysis(request, run, { hitchMs } = {}) {
  const dir = join(await runsDir(request.workspace), run.id);
  const read = (name) => readFile(join(dir, name), "utf8").catch(() => undefined);
  const [timersCsv, framesCsv, threadsCsv] = await Promise.all([read("timers.csv"), read("frames.csv"), read("threads.csv")]);
  if (!timersCsv) fail("NO_EXPORT", `Insights wrote no timer statistics for ${run.details.file}; read the run's log (analysis_status) -- the thread "${run.details.thread}" may not be in this trace.`);
  const frames = framesCsv ? frameStats(framesCsv, { hitchMs }) : { frames: 0, avg: 0, p50: 0, p90: 0, p95: 0, p99: 0, max: 0, fps: 0, hitches: [], hitchCount: 0 };
  const threads = threadsCsv ? threadsCsv.split(/\r?\n/).slice(1).map((l) => l.split(",")[1]).filter(Boolean) : [];
  return { run, file: run.details.file, thread: run.details.thread, frameTimer: run.details.frameTimer, frames, timers: timerStats(timersCsv), threads };
}

/** The analysis a read tool means: of `file` (started if missing), or the newest. */
async function analysisFor(request, file, thread = "GameThread") {
  if (file === undefined) {
    const run = (await listRuns(await runsDir(request.workspace), { kind: "trace-analysis" })).find((r) => r.state === "succeeded");
    if (!run) fail("NOT_ANALYZED", "No trace has been analysed yet. Call unreal_insights__analyze_trace with a file from unreal_insights__list_traces.");
    return readAnalysis(request, run);
  }
  const trace = await traceFile(request, file);
  const run = await existingAnalysis(request, trace, thread);
  if (!run) fail("NOT_ANALYZED", `${file} has not been analysed for ${thread} (or changed since). Call unreal_insights__analyze_trace first and wait for it.`);
  return readAnalysis(request, run);
}

export const handlers = {
  async "traces.list"(request) {
    const { project } = await prepare(request).catch(async () => ({ project: await resolveProject(request.workspace, params(request).projectId) }));
    // `Saved/` is where Unreal writes traces (Profiling, TraceSessions), so it is walked here.
    const skip = new Set([...SKIP_DIRS].filter((d) => d !== "saved"));
    const { files } = await walk(project.dir, (name) => /\.utrace$/i.test(name), { maxDepth: 8, skip });
    const analyses = await listRuns(await runsDir(request.workspace), { kind: "trace-analysis", limit: 30 });
    const traces = [];
    for (const file of files.slice(0, 200)) {
      const info = await stat(file).catch(() => undefined);
      if (!info) continue;
      const rel = toWorkspaceRelative(project.root, file);
      const analysed = analyses.find((r) => r.state === "succeeded" && r.details.file === rel && r.details.size === info.size && r.details.mtimeMs === Math.round(info.mtimeMs));
      traces.push({ file: rel, sizeMiB: Math.round((info.size / 1048576) * 10) / 10, modified: new Date(info.mtimeMs).toISOString(), ...(analysed ? { analysed: analysed.id } : {}) });
    }
    traces.sort((a, b) => b.modified.localeCompare(a.modified));
    return { projectId: project.id, traces };
  },

  async "trace.analyze"(request) {
    const p = params(request);
    const { project, engine } = await prepare(request);
    const trace = await traceFile(request, p.file);
    const thread = p.thread ?? "GameThread";
    if (typeof thread !== "string" || !THREAD.test(thread)) fail("INVALID_PARAMS", "thread is a thread name like GameThread or RenderThread.");
    const frameTimer = p.frameTimer ?? "FEngineLoop::Tick";
    if (typeof frameTimer !== "string" || !TIMER.test(frameTimer)) fail("INVALID_PARAMS", "frameTimer is a timer name like FEngineLoop::Tick.");
    const done = p.force === true ? undefined : await existingAnalysis(request, trace, thread);
    if (done) return { run: done, cached: true, next: "Already analysed; read unreal_insights__trace_summary, unreal_insights__hot_functions or unreal_insights__frame_times." };
    const run = await startAnalysis(request, engine, project, trace, thread, frameTimer);
    return { run, next: `Poll unreal_insights__analysis_status with runId ${run.id} (seconds for a small trace, minutes for a large one).` };
  },

  async "trace.summary"(request) {
    const p = params(request);
    const a = await analysisFor(request, p.file, p.thread);
    return {
      file: a.file, thread: a.thread, frames: { ...a.frames, hitches: a.frames.hitches.slice(0, 5) },
      hottest: hotFunctions(a.timers, { top: 10, frames: a.frames.frames || undefined }),
      threads: a.threads.slice(0, 40),
    };
  },

  async "trace.hot"(request) {
    const p = params(request);
    const a = await analysisFor(request, p.file, p.thread);
    const sort = ["exclusive", "inclusive", "count"].includes(p.sort) ? p.sort : "exclusive";
    let timers = a.timers;
    if (typeof p.filter === "string" && p.filter) timers = timers.filter((t) => t.name.toLowerCase().includes(p.filter.toLowerCase()));
    return { file: a.file, thread: a.thread, frames: a.frames.frames, sort, functions: hotFunctions(timers, { sort, top: Number.isInteger(p.top) ? p.top : 25, frames: a.frames.frames || undefined }) };
  },

  async "trace.frames"(request) {
    const p = params(request);
    const a = await analysisFor(request, p.file, p.thread);
    if (typeof p.hitchMs === "number" && p.hitchMs > 0) {
      const again = await readAnalysis(request, a.run, { hitchMs: p.hitchMs });
      return { file: a.file, frameTimer: a.frameTimer, ...again.frames };
    }
    return { file: a.file, frameTimer: a.frameTimer, ...a.frames };
  },

  async "trace.compare"(request) {
    const p = params(request);
    const thread = p.thread ?? "GameThread";
    const missing = [];
    const sides = {};
    for (const side of ["baseline", "candidate"]) {
      try { sides[side] = await analysisFor(request, p[side], thread); } catch (error) {
        if (error.code !== "NOT_ANALYZED") throw error;
        missing.push(p[side]);
      }
    }
    if (missing.length) fail("NOT_ANALYZED", `Analyse ${missing.join(" and ")} first (unreal_insights__analyze_trace, then wait for it), then compare.`);
    const result = compare(sides.baseline, sides.candidate, {
      minMs: typeof p.minMs === "number" ? p.minMs : undefined,
      minPercent: typeof p.minPercent === "number" ? p.minPercent : undefined,
      top: Number.isInteger(p.top) ? p.top : undefined,
    });
    return { baseline: p.baseline, candidate: p.candidate, thread, ...result };
  },

  async "trace.capture"(request) {
    if (!request.can_write) fail("FORBIDDEN", "Capturing a trace runs the project's game code; it needs write access to this workspace.");
    const p = params(request);
    const { project, engine } = await prepare(request);
    const seconds = p.seconds ?? 10;
    if (!Number.isInteger(seconds) || seconds < 1 || seconds > 600) fail("INVALID_PARAMS", "seconds is a whole number from 1 to 600.");
    const channels = p.channels ?? ["cpu", "frame", "log", "bookmark"];
    if (!Array.isArray(channels) || !channels.length || !channels.every((c) => CHANNELS.includes(c))) fail("INVALID_PARAMS", `channels are from ${CHANNELS.join(", ")}.`);
    if (p.map !== undefined && (typeof p.map !== "string" || !MAP.test(p.map))) fail("INVALID_PARAMS", "map is a content path like /Game/Maps/Main.");
    const commands = p.consoleCommands ?? [];
    if (!Array.isArray(commands) || commands.length > 20 || !commands.every((c) => typeof c === "string" && CONSOLE.test(c))) fail("INVALID_PARAMS", "consoleCommands are console commands like \"t.MaxFPS 60\" or \"probe.Work 2000\" -- letters, digits, dots and spaces.");
    const name = p.name ?? `cadre-${new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19)}`;
    if (typeof name !== "string" || !NAME.test(name)) fail("INVALID_PARAMS", "name is letters, digits, _ and -.");
    const targets = await listTargets(project);
    const hasCode = Array.isArray(project.descriptor.Modules) && project.descriptor.Modules.length > 0;
    if (hasCode && !existsSync(join(project.dir, "Binaries", hostPlatform(), `${defaultTarget(targets, project, "Editor")}.target`))) {
      fail("EDITOR_NOT_BUILT", `${project.name}'s editor target is not built; build it first (unreal_build__build).`);
    }
    const out = join(project.dir, "Saved", "Profiling", "Cadre", `${name}.utrace`);
    const args = [project.file, ...(p.map ? [p.map] : []), "-game", "-nullrhi", "-nosound", "-unattended", "-nosplash",
      `-trace=${channels.join(",")}`, `-tracefile=${out}`, "-benchmark", `-benchmarkseconds=${seconds}`,
      ...(commands.length ? [`-ExecCmds=${commands.join(",")}`] : []), "-stdout"];
    const spec = spawnSpec(requireTool(engine, "editorCmd"), args);
    const run = await startRun(request.workspace, {
      kind: "trace-capture", label: `Capture ${name} (${seconds} s)`, projectId: project.id, cwd: project.dir,
      command: spec.command, args: spec.args, argv0: spec.argv0, windowsVerbatimArguments: spec.windowsVerbatimArguments,
      env: toolEnvironment(), exclusive: `project:${project.id}`,
      details: { engineRoot: engine.root, file: toWorkspaceRelative(project.root, out), seconds, channels },
    });
    return { run, file: toWorkspaceRelative(project.root, out), next: `Poll unreal_insights__analysis_status with runId ${run.id}; when it succeeds, analyze ${toWorkspaceRelative(project.root, out)}.` };
  },

  ...runHandlers(KINDS),
};


