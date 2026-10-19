# Unreal Insights

Unreal Insights traces (`.utrace`) turned into something an agent can reason about for "why is this
level slow" (gear-cadre-plugins#15, Tier 3): a frame-time series with its hitches, the hottest
functions, and a regression delta between two traces.

## Tools

| Tool | Access | What |
| --- | --- | --- |
| `list_traces` | read | `.utrace` files in the project (`Saved/` included), and which are analysed |
| `analyze_trace` | read | UnrealInsights, headless, exports the trace's tables; a run to poll |
| `analysis_status` | read | An analysis or capture's state, last lines, errors |
| `trace_summary` | read | Frame times and the ten hottest functions |
| `hot_functions` | read | Timers by exclusive/inclusive time or count, with per-frame cost |
| `frame_times` | read | Average, p50/p90/p95/p99, max, fps, and hitches worst first |
| `compare_traces` | read | Per-function change in ms per frame; regressions, improvements, one-offs |
| `capture_trace` | write | Run the game on a map for N seconds with `-trace=`, into `Saved/Profiling/Cadre` |
| `cancel_trace_run` | write | Stop an analysis or capture |

## How

- **No trace parsing.** An analysis is a logged run of `UnrealInsights -OpenTraceFile=… -NoUI
  -AutoQuit -ExecOnAnalysisCompleteCmd=@=<commands>`, whose commands are Insights' own exports:
  `TimingInsights.ExportTimerStatistics` (per timer: count, inclusive and exclusive time on one
  thread), `TimingInsights.ExportTimingEvents -timers=FEngineLoop::Tick` (one row per frame) and
  `TimingInsights.ExportThreads`. Everything else reads those CSVs (`analysis.mjs`).
- **One analysis per trace content.** It is keyed by file, size, modification time and thread, so
  asking again is free and a re-captured trace is analysed afresh.
- **Comparison is per frame**, because two traces of different lengths cannot be compared by
  totals. A timer that runs less than once every ten frames -- startup, shutdown, a level load -- is
  reported under `oneOffChanges` with its total, never as a per-frame regression: spread over a short
  trace's frames it would otherwise look like one.
- **Capture** is `UnrealEditor-Cmd <project> <map> -game -nullrhi -nosound -trace=<channels>
  -tracefile=… -benchmark -benchmarkseconds=N -ExecCmds=…`. It runs game code, so it needs write
  access and a built editor target, and it holds the project's run lock as a build does.
- **UnrealTraceServer stays resident.** Insights starts the engine's trace server and leaves it
  running after it quits, as it does when used by hand; it is the engine's, shared by every Insights
  and traced process on the machine, so this plugin does not stop it.

## Verified

On UE 5.7.4, with a scratch level of forty actors whose `TRACE_CPUPROFILER_EVENT_SCOPE` does a
console-variable number of iterations a tick:

- traces at 2,000 and 20,000 iterations were analysed in 2-4 s each;
- `compare_traces` reported exactly one regression, `ProbeActor_Work` +1.6 ms/frame (+910%), with
  the startup and shutdown timers under `oneOffChanges`;
- `capture_trace` at 8,000 iterations for 3 s wrote the trace in 8 s, and its analysis put
  `ProbeActor_Work` at 0.018 ms a call, 40 calls a frame -- between the other two.

## Tests

`pnpm test`: the frame, timer and comparison maths against real Insights exports of those two
traces (`fixtures/`), and the handlers on a generated project -- the Insights and capture command
lines, the analysis cache and its invalidation, and every refused parameter.
