import { test } from "node:test";
import assert from "node:assert/strict";
import { JSDOM } from "jsdom";
import { parseNativeReport, parseNativeRuns, verifyNativeReport, morningReport } from "./native-board.js";
import { sampleNativeReport, NATIVE_RUN } from "./native-board-fixture.js";
import { renderNativeBuild } from "./native-board-view.js";
import { BoardPanel } from "./board-view.js";
import { emptyLibrary, prepareRun } from "./model.js";
const at = "2026-11-08T01:00:00Z";
test("native morning report preserves failed candidate, retained passing versions and independent live workers without scores", () => {
  const report = parseNativeReport(sampleNativeReport(), NATIVE_RUN), text = morningReport(report, at);
  assert.match(text, /outcome not closed/); assert.match(text, /required parts integrated: false/); assert.match(text, /spendable sample 48000 ms/);
  assert.match(text, /Input feedback; integrated/); assert.match(text, /Camera follow; running/);
  assert.match(text, new RegExp(`Retained first passing: ${"a".repeat(40)}`)); assert.match(text, new RegExp(`Commit ${"c".repeat(40)}: configured frozen command bundle not established`));
  assert.match(text, /Recorded landing: none/); assert.match(text, /clock uncertain false/); assert.match(text, /origin unverified/);
  assert.doesNotMatch(text, /8\/10|game completed|phone passed|Started at/i); assert.equal(morningReport(report, at), text);
});
test("malformed and misrouted native replies fail as whole observations", () => {
  const wrong = sampleNativeReport(); wrong.record.id = "99999999-9999-4999-8999-999999999999";
  assert.throws(() => parseNativeReport(wrong, NATIVE_RUN), /another run/);
  for (const mutate of [
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions[1]!.checks[0]!.latestEvidenceIndex = 500; },
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions[1]!.checks[0]!.latestEvidenceIndex = 1; },
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions[2]!.configuredChecksPassed = true; },
    (r: ReturnType<typeof sampleNativeReport>) => { r.record.evidence.push({ ...r.record.evidence[0]!, exitCode: 1 }); },
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions[1]!.checks[0]!.checkId = "foreign"; },
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions[1]!.checks = []; },
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions = []; },
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions[0]!.checks[0]!.commandSha256 = "f".repeat(64); },
    (r: ReturnType<typeof sampleNativeReport>) => { r.versions.push(structuredClone(r.versions[1]!)); },
    (r: ReturnType<typeof sampleNativeReport>) => { r.custody.spendableMs = -1; },
    (r: ReturnType<typeof sampleNativeReport>) => { r.record.evidence[0]!.output = "x".repeat(8193); },
    (r: ReturnType<typeof sampleNativeReport>) => { r.record.tasks[0]!.phase = "completed-game"; },
  ]) { const r = sampleNativeReport(); mutate(r); assert.throws(() => parseNativeReport(r, NATIVE_RUN)); }
  assert.throws(() => parseNativeRuns(Array.from({ length: 65 }, () => ({}))), /bound/);
  assert.throws(() => parseNativeRuns([{}, {}]));
});
test("native views show observed receipts and no scored or current-preview success", () => {
  const dom = new JSDOM("<!doctype html><body></body>"); Object.assign(globalThis, { document: dom.window.document });
  const report = sampleNativeReport(), observation = { observedAt: at, complete: true as const, runs: [], selectedRunId: NATIVE_RUN, report };
  renderNativeBuild(dom.window.document.body, observation, "Workers");
  assert.match(dom.window.document.body.textContent!, /worker · integrated/); assert.match(dom.window.document.body.textContent!, /worker · running/);
  assert.match(dom.window.document.body.textContent!, /required parts not all integrated/); assert.equal(dom.window.document.querySelectorAll("meter,img,video").length, 0);
  dom.window.document.body.replaceChildren(); renderNativeBuild(dom.window.document.body, observation, "Versions");
  assert.match(dom.window.document.body.textContent!, /Matching guarded landing receipt: false/); assert.match(dom.window.document.body.textContent!, /Frozen command bundle: not established/);
  dom.window.document.body.replaceChildren(); renderNativeBuild(dom.window.document.body, observation, "Morning");
  assert.match(dom.window.document.body.textContent!, /Observed at 2026-11-08T01:00:00Z/); assert.ok([...dom.window.document.querySelectorAll("button")].some(b => b.textContent === "Export observed report")); dom.window.close();
});
test("overlapping board refreshes cannot publish an older observation and a failed refresh clears native facts", async () => {
  const library = emptyLibrary(); prepareRun(library, { flowId: "builtin-playable", project: "/games/a", task: "Improve camera" }, () => "snapshot");
  const dom = new JSDOM("<!doctype html><body></body>"); Object.assign(globalThis, { document: dom.window.document });
  const pending: ((value: unknown) => void)[] = [];
  const board = new BoardPanel({ action: () => {}, updated: () => {}, call: () => new Promise(resolve => { pending.push(resolve); }) as never });
  const first = board.reload(library), second = board.reload(library);
  const observation = { observedAt: at, sessions: [], workers: [], rounds: [], versions: [], versionsComplete: true, omittedSessions: 0, omittedWorkers: 0, omittedRounds: 0, history: "unread" };
  pending[2]!(observation); pending[3]!({ observedAt: "fresh", complete: true, runs: [] }); await second;
  pending[0]!(observation); pending[1]!({ observedAt: "stale", complete: true, runs: [] }); await first;
  board.render(dom.window.document.body, library, false);
  assert.match(dom.window.document.body.textContent!, /observed fresh/); assert.doesNotMatch(dom.window.document.body.textContent!, /observed stale/);
  const third = board.reload(library); pending[4]!(observation); pending[5]!({ error: "unsupported" }); await third;
  dom.window.document.body.replaceChildren(); board.render(dom.window.document.body, library, false);
  assert.match(dom.window.document.body.textContent!, /Native execution unavailable/); assert.doesNotMatch(dom.window.document.body.textContent!, /observed fresh/);
  board.dispose(); dom.window.close();
});

test("native definition digests bind to frozen command bytes even if every supplied version and evidence hash is changed together", async () => {
  const good = parseNativeReport(sampleNativeReport(), NATIVE_RUN); await verifyNativeReport(good);
  const wrong = sampleNativeReport();
  for (const version of wrong.versions) for (const fact of version.checks) fact.commandSha256 = "f".repeat(64);
  for (const evidence of wrong.record.evidence) evidence.commandSha256 = "f".repeat(64);
  await assert.rejects(verifyNativeReport(parseNativeReport(wrong, NATIVE_RUN)), /frozen request/);
});
test("native board projects appraisals and only observed matching worker images without launch authority",async()=>{
 const {report:proofFixture,png,digest,frameId}=await import("./proof-fixture.js");const {parseProofReport}=await import("./proof-model.js");
 const dom=new JSDOM("<!doctype html><body></body>");Object.assign(globalThis,{document:dom.window.document});
 const report=sampleNativeReport(),value=proofFixture();value.runId=report.record.id;value.revision=report.record.revision;value.captures[0]!.state="running";
 const raw={...value,workers:[{taskId:report.record.tasks[1]!.id,receiptId:value.captures[0]!.id,frameId,sourceSha256:value.captures[0]!.source.revision}]};
 const observation={observedAt:at,complete:true as const,runs:[],selectedRunId:NATIVE_RUN,report,proofs:parseProofReport(raw,report.record.id),proofFrames:[{receiptId:value.captures[0]!.id,frameId,sha256:digest,png}]};
 renderNativeBuild(document.body,observation,"Workers");assert.match(document.body.textContent!,/model score 12\/20/);assert.match(document.body.textContent!,/actual unknown/);assert.equal(document.querySelectorAll("img").length,1);assert.match(document.body.textContent!,new RegExp(`at ${at}`));assert.ok(![...document.querySelectorAll("button")].some(node=>/Play|vision turn/.test(node.textContent??"")));
 document.body.replaceChildren();renderNativeBuild(document.body,{...observation,proofFrames:[]},"Workers");assert.equal(document.querySelectorAll("img").length,0);dom.window.close();
});
