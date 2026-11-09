import assert from "node:assert/strict";
import { mkdir, readFile, symlink, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { startRun } from "../unreal-shared/runs.mjs";
import { makeFixture, request, runMeta } from "../unreal-shared/test-support.mjs";
import { compare, frameStats, hotFunctions, timerStats } from "./analysis.mjs";
import { handlers } from "./handlers.mjs";

// Real UnrealInsights 5.7.4 exports of two traces of one level -- forty actors whose traced
// `ProbeActor_Work` scope does 2,000 iterations a tick in the first and 20,000 in the second.
const fixture = (name) => readFile(new URL(`./fixtures/${name}`, import.meta.url), "utf8");
const side = async (w) => ({ frames: frameStats(await fixture(`frames-${w}.csv`)), timers: timerStats(await fixture(`stats-${w}.csv`)) });

test("frame times: the series, its percentiles, and the startup frame left out", async () => {
  const frames = frameStats(await fixture("frames-2000.csv"));
  assert.equal(frames.frames, 121, "122 frames, the first skipped");
  assert.ok(frames.p50 > 0 && frames.p50 <= frames.p95 && frames.p95 <= frames.max);
  assert.ok(Math.abs(frames.avg - 0.608) < 0.05, `avg ${frames.avg}`);
  const withFirst = frameStats(await fixture("frames-2000.csv"), { skipFirst: 0 });
  assert.ok(withFirst.max > frames.max, "the first frame carries startup");
  const strict = frameStats(await fixture("frames-2000.csv"), { hitchMs: 0.5 });
  assert.ok(strict.hitchCount >= 0 && strict.hitches.every((h) => h.ms > 0.5));
});

test("hot functions: exclusive time first, with per-frame cost", async () => {
  const { frames, timers } = await side(20000);
  const hot = hotFunctions(timers, { frames: frames.frames, top: 5 });
  const work = hot.find((t) => t.name === "ProbeActor_Work");
  assert.ok(work, hot.map((t) => t.name).join(", "));
  assert.equal(work.callsPerFrame, 40);
  assert.ok(Math.abs(work.exclAvgMs - 0.044) < 0.01);
  assert.equal(hotFunctions(timers, { sort: "count", top: 1 })[0].count >= work.count, true);
});

test("compare: the one per-frame regression, with one-off costs kept apart", async () => {
  const result = compare(await side(2000), await side(20000));
  assert.equal(result.verdict, "slower");
  assert.deepEqual(result.regressions.map((r) => r.name), ["ProbeActor_Work"]);
  const [work] = result.regressions;
  assert.ok(work.exclPerFrameMs.delta > 1.4 && work.exclPerFrameMs.percent > 800, JSON.stringify(work.exclPerFrameMs));
  assert.ok(result.oneOffChanges.every((r) => typeof r.totalMs.before === "number"));
  assert.ok(!result.regressions.some((r) => /AppPreExit|RefreshEngineTypes/.test(r.name)), "startup and shutdown are not per-frame regressions");
  const reverse = compare(await side(20000), await side(2000));
  assert.deepEqual(reverse.improvements.map((r) => r.name), ["ProbeActor_Work"]);
  assert.equal(reverse.verdict, "faster");
});

let fx;
before(async () => {
  fx = await makeFixture({ editorBuilt: true });
  await mkdir(join(fx.workspace, "Game", "Saved", "Profiling", "Cadre"), { recursive: true });
  for (const w of [2000, 20000]) await writeFile(join(fx.workspace, "Game", "Saved", "Profiling", `work${w}.utrace`), `fake trace ${w}`);
});
after(async () => { await fx.cleanup(); });
const call = (op, params, options) => handlers[op](request(fx, op, params, options));
const plain = (meta) => meta.args.map((a) => a.replace(/="(.*)"$/, "=$1").replace(/^"(.*)"$/, "$1"));

async function settle(runId) {
  for (let i = 0; i < 100; i += 1) {
    const { run } = await call("run.status", { runId });
    if (!["starting", "running"].includes(run.state)) return run;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("run did not finish");
}

/** An analysis whose exports are the fixtures, as if Insights had written them. */
async function recordedAnalysis(file, w, { frameTimer = "FEngineLoop::Tick", frames = true } = {}) {
  const { stat } = await import("node:fs/promises");
  const info = await stat(join(fx.workspace, file));
  const run = await startRun(fx.workspace, {
    kind: "trace-analysis", label: "Recorded", projectId: fx.projectId, cwd: fx.workspace,
    command: async (runPath) => {
      await writeFile(join(runPath, "timers.csv"), await fixture(`stats-${w}.csv`));
      if (frames) await writeFile(join(runPath, "frames.csv"), await fixture(`frames-${w}.csv`));
      return { command: process.execPath, args: ["-e", ""] };
    },
    details: { file, size: info.size, mtimeMs: Math.round(info.mtimeMs), thread: "GameThread", frameTimer },
  });
  await settle(run.id);
  return run;
}

test("list_traces finds traces under Saved/, which other walks skip", async () => {
  const { traces } = await call("traces.list", {});
  assert.deepEqual(traces.map((t) => t.file).sort(), ["Game/Saved/Profiling/work2000.utrace", "Game/Saved/Profiling/work20000.utrace"]);
});

test("analyze_trace: Insights headless, its own export commands, outputs in the run", async () => {
  const { run } = await call("trace.analyze", { file: "Game/Saved/Profiling/work2000.utrace" });
  const meta = await runMeta(fx, run.id);
  const args = plain(meta);
  assert.ok(args.includes("-NoUI") && args.includes("-AutoQuit"));
  assert.ok(args.some((a) => a.startsWith("-OpenTraceFile=") && a.endsWith("work2000.utrace")));
  const cmdArg = args.find((a) => a.startsWith("-ExecOnAnalysisCompleteCmd=@="));
  const commands = await readFile(cmdArg.slice("-ExecOnAnalysisCompleteCmd=@=".length), "utf8");
  // Quoted: a workspace under "D:\Unreal Projects" splits an unquoted path, and Insights then wrote
  // no CSV at all (seen on UE 5.7.4).
  assert.match(commands, /^TimingInsights\.ExportTimerStatistics "[^"]*\/timers\.csv" -threads=GameThread$/m);
  assert.match(commands, /TimingInsights\.ExportTimingEvents "[^"]*\/frames\.csv" -threads=GameThread -timers=FEngineLoop::Tick/);
  await settle(run.id);
  await assert.rejects(call("trace.analyze", { file: "Game/Saved/Profiling/work2000.utrace", thread: "Game;Thread" }), (e) => e.code === "INVALID_PARAMS");
  await assert.rejects(call("trace.analyze", { file: "../x.utrace" }), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
});

test("a trace analysed once is not analysed again; summary, frames and compare read it", async () => {
  await assert.rejects(call("trace.compare", { baseline: "Game/Saved/Profiling/work2000.utrace", candidate: "Game/Saved/Profiling/work20000.utrace" }), (e) => e.code === "NOT_ANALYZED");
  await recordedAnalysis("Game/Saved/Profiling/work2000.utrace", 2000);
  await recordedAnalysis("Game/Saved/Profiling/work20000.utrace", 20000);
  const again = await call("trace.analyze", { file: "Game/Saved/Profiling/work2000.utrace" });
  assert.equal(again.cached, true);
  const summary = await call("trace.summary", { file: "Game/Saved/Profiling/work20000.utrace" });
  assert.equal(summary.frames.frames, 121);
  assert.equal(summary.hottest.find((h) => h.name === "ProbeActor_Work").callsPerFrame, 40);
  const compared = await call("trace.compare", { baseline: "Game/Saved/Profiling/work2000.utrace", candidate: "Game/Saved/Profiling/work20000.utrace" });
  assert.deepEqual(compared.regressions.map((r) => r.name), ["ProbeActor_Work"]);
  // The trace changes: its analysis no longer counts.
  await writeFile(join(fx.workspace, "Game", "Saved", "Profiling", "work2000.utrace"), "a different trace now");
  await assert.rejects(call("trace.summary", { file: "Game/Saved/Profiling/work2000.utrace" }), (e) => e.code === "NOT_ANALYZED");
});

test("capture_trace: -game with -trace and -benchmarkseconds, into Saved/Profiling/Cadre", async () => {
  const { run, file } = await call("trace.capture", { map: "/Game/Maps/Main", seconds: 5, channels: ["cpu", "frame"], consoleCommands: ["t.MaxFPS 60"], name: "smoke" });
  assert.equal(file, "Game/Saved/Profiling/Cadre/smoke.utrace");
  const args = plain(await runMeta(fx, run.id));
  for (const a of ["/Game/Maps/Main", "-game", "-trace=cpu,frame", "-benchmarkseconds=5", "-ExecCmds=t.MaxFPS 60"]) assert.ok(args.includes(a), a);
  await settle(run.id);
  for (const bad of [{ consoleCommands: ["quit; rm"] }, { channels: ["everything"] }, { seconds: 0 }, { map: "C:/x" }, { name: "../x" }]) {
    await assert.rejects(call("trace.capture", bad), (e) => e.code === "INVALID_PARAMS", JSON.stringify(bad));
  }
  await assert.rejects(call("trace.capture", {}, { canWrite: false }), (e) => e.code === "FORBIDDEN");
});

test("capture_trace: a name whose trace file already exists is refused, not reported as a capture", async () => {
  // The engine does not overwrite a trace: it logs that the file exists, fails to connect, and runs
  // to the end with exit 0. A run started here would be green and hold the old trace.
  await writeFile(join(fx.workspace, "Game", "Saved", "Profiling", "Cadre", "taken.utrace"), "an older trace");
  await assert.rejects(call("trace.capture", { name: "taken", seconds: 5 }),
    (e) => e.code === "TRACE_EXISTS" && /taken\.utrace/.test(e.message) && /another name/.test(e.message));
  // A directory in the way is refused the same way -- the engine cannot write there either.
  await mkdir(join(fx.workspace, "Game", "Saved", "Profiling", "Cadre", "folder.utrace"), { recursive: true });
  await assert.rejects(call("trace.capture", { name: "folder", seconds: 5 }), (e) => e.code === "TRACE_EXISTS" && /a folder/.test(e.message));
});

test("capture_trace: a dangling link at the trace path is refused, not followed", async (t) => {
  // existsSync calls a dangling link absent; the engine would then write through it.
  const link = join(fx.workspace, "Game", "Saved", "Profiling", "Cadre", "dangling.utrace");
  const target = join(fx.workspace, "..", "nowhere-cadre-test.utrace");
  try { await symlink(target, link, "file"); } catch (error) {
    if (error.code !== "EPERM") throw error;
    // A file symlink needs a privilege on Windows; a junction does not, and is a link all the same.
    if (process.platform !== "win32") return t.skip("creating a symlink needs a privilege this account lacks");
    await symlink(target, link, "junction");
  }
  await assert.rejects(call("trace.capture", { name: "dangling", seconds: 5 }), (e) => e.code === "PATH_OUTSIDE_WORKSPACE");
});

test("an analysis is of one frame timer, and a comparison needs frames on both sides", async () => {
  const file = "Game/Saved/Profiling/custom.utrace";
  await writeFile(join(fx.workspace, file), "fake trace with its own frame scope");
  await recordedAnalysis(file, 2000, { frameTimer: "MyGame::Frame", frames: false });
  // Asked about the default frame timer, the MyGame::Frame analysis is not the answer.
  await assert.rejects(call("trace.summary", { file }), (e) => e.code === "NOT_ANALYZED");
  assert.equal((await call("trace.summary", { file, frameTimer: "MyGame::Frame" })).frames.frames, 0);
  await assert.rejects(call("trace.compare", { baseline: file, candidate: file, frameTimer: "MyGame::Frame" }), (e) => e.code === "NO_FRAMES");
  // Without a file, the newest analysis of the asked-for frame timer -- not the newest of any.
  assert.equal((await call("trace.summary", { frameTimer: "MyGame::Frame" })).file, file);
  assert.notEqual((await call("trace.summary", {})).file, file);
});
