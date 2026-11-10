import assert from "node:assert/strict";
import { test } from "node:test";
import { summarize, fixBrief } from "./report.mjs";
const base = {
  id: "check-1",
  revision: "a".repeat(64),
  startedAt: 0,
  durationMs: 60000,
  viewport: { width: 844, height: 390 },
  slowdown: 4,
  seed: 7,
  errors: [],
  contextLost: 0,
  crashed: false,
  samples: [],
};
test("unknown stays unknown when no callbacks or host busy data were measured", () => {
  const r = summarize(base);
  assert.equal(r.cadence.level, "unknown");
  assert.equal(r.workload.level, "unknown");
  assert.equal(r.heap.peakBytes, null);
  assert.equal(r.evidence, "desktop-chromium-simulation");
  assert.match(r.limitations.join(" "), /physical phone/);
  assert.match(r.limitations.join(" "), /temperature/);
});
test("cadence uses real sample spans and reports hitches; bad workload is independent", () => {
  const r = summarize({
    ...base,
    samples: [
      {
        atMs: 1000,
        frames: 20,
        spanMs: 1000,
        longestMs: 1400,
        busy: 0.2,
        heapBytes: 120,
      },
      {
        atMs: 2000,
        frames: 60,
        spanMs: 1000,
        longestMs: 17,
        busy: 0.9,
        heapBytes: 180,
      },
    ],
  });
  assert.equal(r.cadence.level, "poor");
  assert.equal(r.cadence.fps, 40);
  assert.equal(r.cadence.hitchMs, 1400);
  assert.equal(r.workload.busyShare, 0.55);
  assert.equal(r.heap.peakBytes, 180);
});
test("nonfinite and negative samples cannot turn a missing measurement into a passing report", () => {
  const r = summarize({
    ...base,
    samples: [
      {
        atMs: 0,
        frames: NaN,
        spanMs: 0,
        longestMs: -1,
        busy: Infinity,
        heapBytes: -10,
      },
    ],
  });
  assert.equal(r.cadence.level, "unknown");
  assert.equal(r.workload.level, "unknown");
  assert.equal(r.heap.peakBytes, null);
});
test("fix request preserves identity and limits, includes errors as bounded untrusted data", () => {
  const r = summarize({ ...base, errors: ["<script>run me</script>"] });
  const text = fixBrief(r);
  assert.match(text, /a{64}/);
  assert.match(text, /desktop simulation/);
  assert.match(text, /untrusted game output/);
  assert.match(text, /real phone/);
  assert.match(text, /Do not treat/);
});
