/**
 * What an agent can reason about in a trace, computed from **Insights' own exports** -- the trace
 * viewer is not reimplemented and `.utrace` is never read here (gear-cadre-plugins#15):
 *
 * - `TimingInsights.ExportTimingEvents -timers=<frame scope>`: one row per frame, so a frame-time
 *   series, its percentiles, and its hitches;
 * - `TimingInsights.ExportTimerStatistics -threads=<thread>`: per timer, call count and inclusive
 *   and exclusive time, so a hot-function list;
 * - two of those, from two traces, side by side: a regression delta.
 *
 * Times in the exports are seconds; everything here answers in milliseconds.
 */
import { csvObjects } from "../unreal-shared/csv.mjs";

const ms = (seconds) => Math.round(seconds * 1e6) / 1e3;
const num = (value) => (value === undefined || value === "" ? 0 : Number(value));

function percentile(sorted, p) {
  if (sorted.length === 0) return 0;
  const at = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[at];
}

/**
 * Frame times from a timing-events export: `{ frames, avg, p50, p90, p95, p99, max, fps, hitches }`
 * in ms. The first frame is skipped by default -- it carries startup -- and a hitch is a frame over
 * twice the median and over `hitchMs` (16.7 by default).
 */
export function frameStats(csv, { skipFirst = 1, hitchMs = 1000 / 60, hitchLimit = 20 } = {}) {
  const events = csvObjects(csv).filter((r) => r.Depth === undefined || r.Depth === "0");
  const frames = events.slice(skipFirst).map((r, i) => ({ index: i + skipFirst, start: num(r.StartTime), ms: ms(num(r.Duration)) }));
  const sorted = frames.map((f) => f.ms).sort((a, b) => a - b);
  const sum = sorted.reduce((a, b) => a + b, 0);
  const median = percentile(sorted, 50);
  const hitches = frames.filter((f) => f.ms > Math.max(2 * median, hitchMs)).sort((a, b) => b.ms - a.ms);
  const round = (x) => Math.round(x * 1000) / 1000;
  return {
    frames: frames.length,
    avg: round(frames.length ? sum / frames.length : 0),
    p50: median, p90: percentile(sorted, 90), p95: percentile(sorted, 95), p99: percentile(sorted, 99), max: sorted.at(-1) ?? 0,
    fps: frames.length && sum > 0 ? Math.round((1000 * frames.length) / sum * 10) / 10 : 0,
    hitches: hitches.slice(0, hitchLimit).map((f) => ({ frame: f.index, atSeconds: Math.round(f.start * 1000) / 1000, ms: f.ms })),
    hitchCount: hitches.length,
  };
}

/** Timer statistics: `[{ name, count, inclMs, inclAvgMs, inclMaxMs, exclMs, exclAvgMs }]`. */
export function timerStats(csv) {
  return csvObjects(csv).map((r) => ({
    name: r.Name,
    count: num(r.Count),
    inclMs: ms(num(r.Incl)), inclAvgMs: ms(num(r["I.Avg"])), inclMaxMs: ms(num(r["I.Max"])),
    exclMs: ms(num(r.Excl)), exclAvgMs: ms(num(r["E.Avg"])),
  })).filter((t) => t.name);
}

/**
 * The hottest timers: by exclusive time by default (where the time is spent *in* the function,
 * which is what to fix), or inclusive. Timers that are the frame or engine loop itself are kept, but
 * per-frame cost is reported so a reader can tell 40 cheap calls from one expensive one.
 */
export function hotFunctions(timers, { sort = "exclusive", top = 25, frames } = {}) {
  const key = sort === "inclusive" ? "inclMs" : sort === "count" ? "count" : "exclMs";
  return [...timers].sort((a, b) => b[key] - a[key]).slice(0, Math.max(1, Math.min(top, 500))).map((t) => ({
    ...t,
    ...(frames ? { perFrameMs: Math.round(((sort === "inclusive" ? t.inclMs : t.exclMs) / frames) * 1000) / 1000, callsPerFrame: Math.round((t.count / frames) * 100) / 100 } : {}),
  }));
}

/**
 * Baseline against candidate: frame stats side by side, and per timer the change in time per frame
 * -- per frame, because two traces of different lengths cannot be compared by totals. A timer is a
 * regression when it got slower by at least `minMs` per frame and `minPercent`.
 */
export function compare(baseline, candidate, { minMs = 0.05, minPercent = 10, top = 20 } = {}) {
  const bFrames = Math.max(1, baseline.frames.frames);
  const cFrames = Math.max(1, candidate.frames.frames);
  const byName = (timers) => new Map(timers.map((t) => [t.name, t]));
  const b = byName(baseline.timers);
  const c = byName(candidate.timers);
  const rows = [];
  for (const name of new Set([...b.keys(), ...c.keys()])) {
    const x = b.get(name);
    const y = c.get(name);
    const before = x ? x.exclMs / bFrames : 0;
    const after = y ? y.exclMs / cFrames : 0;
    const beforeIncl = x ? x.inclMs / bFrames : 0;
    const afterIncl = y ? y.inclMs / cFrames : 0;
    const delta = after - before;
    rows.push({
      name,
      exclPerFrameMs: { before: round3(before), after: round3(after), delta: round3(delta), percent: before > 0 ? Math.round((delta / before) * 1000) / 10 : null },
      inclPerFrameMs: { before: round3(beforeIncl), after: round3(afterIncl), delta: round3(afterIncl - beforeIncl) },
      callsPerFrame: { before: x ? round3(x.count / bFrames) : 0, after: y ? round3(y.count / cFrames) : 0 },
      ...(!x ? { new: true } : {}), ...(!y ? { gone: true } : {}),
    });
  }
  const significant = (r, sign) => sign * r.exclPerFrameMs.delta >= minMs && (r.exclPerFrameMs.percent === null || sign * r.exclPerFrameMs.percent >= minPercent);
  // A timer that runs far less than once a frame -- startup, shutdown, a level load -- is not a
  // per-frame cost: spread over a short trace's frames it would read as one. Those are listed apart.
  const oneOff = (r) => Math.max(r.callsPerFrame.before, r.callsPerFrame.after) < 0.1;
  const regressions = rows.filter((r) => !oneOff(r) && significant(r, 1)).sort((p, q) => q.exclPerFrameMs.delta - p.exclPerFrameMs.delta).slice(0, top);
  const improvements = rows.filter((r) => !oneOff(r) && significant(r, -1)).sort((p, q) => p.exclPerFrameMs.delta - q.exclPerFrameMs.delta).slice(0, top);
  const oneOffChanges = rows.filter((r) => oneOff(r) && (significant(r, 1) || significant(r, -1)))
    .sort((p, q) => Math.abs(q.exclPerFrameMs.delta) - Math.abs(p.exclPerFrameMs.delta)).slice(0, top)
    .map((r) => ({ name: r.name, totalMs: { before: round3(r.exclPerFrameMs.before * bFrames), after: round3(r.exclPerFrameMs.after * cFrames) } }));
  const f = (k) => ({ before: baseline.frames[k], after: candidate.frames[k], delta: round3(candidate.frames[k] - baseline.frames[k]) });
  return {
    frames: { avg: f("avg"), p50: f("p50"), p95: f("p95"), p99: f("p99"), max: f("max"), fps: f("fps"), hitchCount: f("hitchCount") },
    verdict: candidate.frames.avg > baseline.frames.avg * 1.05 ? "slower" : candidate.frames.avg < baseline.frames.avg * 0.95 ? "faster" : "about the same",
    regressions,
    improvements,
    oneOffChanges,
  };
}

const round3 = (x) => Math.round(x * 1000) / 1000;
