/** Synthetic report for rendering/validation tests only; not a live vendor receipt. */
import type { NativeReport } from "./native-board.js";
export const NATIVE_RUN = "11111111-1111-4111-8111-111111111111";
export function sampleNativeReport(): NativeReport {
  const hash = "3a6ebaf24cbccb11b35e819df1e8b90eda4225dae7d1db15be94d85a47eed53f", passing = "a".repeat(40), candidate = "c".repeat(40);
  const part = { id: "input", title: "Input feedback", prompt: "Implement readable input", owns: ["src/input/"], outcomes: ["Readable input"] };
  const camera = { id: "camera", title: "Camera follow", prompt: "Keep player readable", owns: ["src/camera/"], outcomes: ["Readable camera"] };
  return { version: 1, source: "native-execution", record: {
    id: NATIVE_RUN, revision: 12, runtime: "22222222-2222-4222-8222-222222222222", owner: "fixture-owner", machineId: "machine-studio", phase: "waiting", control: "none", planAccepted: true, workedMs: 12_000,
    request: { title: "Native puzzle build", prompt: "Make puzzle input readable", vendor: "codex", totalMs: 60_000, wrapMs: 10_000, parallelWorkers: 2, mode: "goal", automaticLanding: false,
      checks: [{ id: "smoke", title: "Smoke", program: "/usr/bin/true", args: [], timeoutMs: 1000 }] },
    root: { canonical: "/games/puzzle-garden" }, originHead: "d".repeat(40), originBranch: "refs/heads/game",
    plan: { summary: "Readable input and camera", outcomes: ["Readable input", "Readable camera"], parts: [part, camera] },
    tasks: [{ id: "33333333-3333-4333-8333-333333333333", role: "worker", phase: "integrated", sessionId: "44444444-4444-4444-8444-444444444444", part,
      thread: { worktree: "/worktrees/input", base: "d".repeat(40) } },
      { id: "55555555-5555-4555-8555-555555555555", role: "worker", phase: "running", part: camera, sessionId: "66666666-6666-4666-8666-666666666666", thread: { worktree: "/worktrees/review", base: candidate } }],
    evidence: [{ commit: passing, checkId: "smoke", commandSha256: hash, outputSha256: hash, exitCode: 0, timedOut: false, unchanged: true, output: "passed", omittedBytes: 0, elapsedMs: 50 },
      { commit: candidate, checkId: "smoke", commandSha256: hash, outputSha256: hash, exitCode: 1, timedOut: false, unchanged: true, output: "candidate failed", omittedBytes: 0, elapsedMs: 60 }],
    firstPassing: passing, latestPassing: passing, reviewedCommit: passing, review: { complete: false, summary: "Camera remains incomplete", repairs: [{ partId: "camera", prompt: "Repair remaining camera follow" }] },
    events: ["Integrated input; candidate check failed"], omittedEvents: 2, message: "Candidate check failed; original spending ceiling retained" },
    custody: { id: "77777777-7777-4777-8777-777777777777", generation: 1, revision: 8, runtimeOwner: "22222222-2222-4222-8222-222222222222", phase: "waiting", outcome: null, waitReason: { kind: "build-repair" },
      clock: { worked_ms: 12_000, active_sample_ms: 0, uncertain: false }, spendableMs: 48_000, wrapRequested: false, omittedEvents: 3 },
    versions: [{ commit: "d".repeat(40), configuredChecksPassed: false, checks: [{ checkId: "smoke", commandSha256: hash, latestEvidenceIndex: null, definitionMatches: false }] }, { commit: passing, configuredChecksPassed: true, checks: [{ checkId: "smoke", commandSha256: hash, latestEvidenceIndex: 0, definitionMatches: true }] },
      { commit: candidate, configuredChecksPassed: false, checks: [{ checkId: "smoke", commandSha256: hash, latestEvidenceIndex: 1, definitionMatches: true }] }],
    requiredPartsIntegrated: false, integrationCheckpoint: candidate, landingReceiptMatches: false };
}
