import { test } from "node:test";
import assert from "node:assert/strict";
import { boardOf, parseBoardReport, followUp, verifyBoardMedia } from "./board.js";
import { sampleReport } from "./board-fixture.js";
const head = "a".repeat(40);
test("the board uses current-reading valid verdicts, averages groups and enforces the weakest floor", () => {
  const report = parseBoardReport(sampleReport(), "snapshot"), board = boardOf(report);
  assert.equal(board.total, 6.5); assert.equal(board.floor, 6); assert.equal(board.reached, false);
  assert.equal(board.weakest?.id, "jump"); assert.equal(board.play, 0); assert.equal(board.unmeasured, 1);
  assert.equal(board.rounds[0]!.restarted, true); assert.equal(board.rounds[1]!.restarted, false);
});
test("unknown and invalid verdicts are never counted as success or silently zero-scored", () => {
  const raw = sampleReport(); raw.rounds[1]!.judge.parse = "invalid";
  const board = boardOf(parseBoardReport(raw, "snapshot"));
  assert.equal(board.total, null); assert.equal(board.weakest, null); assert.equal(board.reached, false);
  assert.match(followUp(parseBoardReport(raw, "snapshot")), /No current valid judgement/);
});
test("weakest-first follow-up is frozen to its exact reading, head and judge call and sends nothing", () => {
  const report = parseBoardReport(sampleReport(), "snapshot"), prompt = followUp(report);
  assert.match(prompt, /Jump/); assert.match(prompt, /Feet slide/); assert.match(prompt, /call-2/); assert.match(prompt, /reading 2/);
  assert.match(prompt, /unverified/); assert.match(prompt, new RegExp("c".repeat(40)));
});
test("report ingestion refuses stale/mismatched snapshots, duplicate identities and contradictory action rubrics", () => {
  assert.throws(() => parseBoardReport(sampleReport(), "other"), /snapshot/);
  const duplicate = sampleReport(); duplicate.rounds[1]!.id = "r1";
  assert.throws(() => parseBoardReport(duplicate, "snapshot"), /duplicate/i);
  const inconsistent = sampleReport(); inconsistent.rounds[1]!.actions[0]!.score = 9;
  assert.throws(() => parseBoardReport(inconsistent, "snapshot"), /rubric/);
  const provenance = sampleReport(); provenance.rounds[1]!.judge.fallback = false;
  assert.throws(() => parseBoardReport(provenance, "snapshot"), /fallback/);
});
test("only explicit loaded heads enter imported versions, without becoming the actual current game", () => {
  const raw = sampleReport(); raw.rounds[0]!.loaded = false;
  const board = boardOf(parseBoardReport(raw, "snapshot"));
  assert.deepEqual(board.versions.map(version => version.head), ["c".repeat(40)]);
  assert.equal(board.current, null);
});
test("media ingestion refuses paths, URLs, unsupported content and incorrect hashes", async () => {
  const raw = sampleReport() as Record<string, unknown>; raw.media = [{ id: "shot", label: "Frame", kind: "still", mime: "image/png", base64: "iVBORw0KGgo=", sha256: "0".repeat(64), head, reading: 2, at: "2026-11-06T02:00:00.000Z" }];
  await assert.rejects(verifyBoardMedia(parseBoardReport(raw, "snapshot")), /hash/);
  (raw.media as Record<string, unknown>[])[0]!.base64 = "https://other.invalid/secret";
  assert.throws(() => parseBoardReport(raw, "snapshot"), /base64/);
});
test("a later invalid verdict cannot revive an earlier valid score or a stale reading", () => {
  const raw = sampleReport(); raw.rounds[1]!.judge.parse = "invalid"; raw.reading = 1;
  assert.throws(() => parseBoardReport(raw, "snapshot"), /future reading/);
  raw.reading = 2; const board = boardOf(parseBoardReport(raw, "snapshot")); assert.equal(board.total, null);
});

test("cross-category score identities and backwards readings cannot create ambiguous follow-ups", () => {
  const duplicate = sampleReport(); duplicate.rounds[1]!.actions[0]!.id = "camera";
  assert.throws(() => parseBoardReport(duplicate, "snapshot"), /Duplicate score item/);
  const backwards = sampleReport(); backwards.rounds[0]!.reading = 2; backwards.rounds[1]!.reading = 1;
  assert.throws(() => parseBoardReport(backwards, "snapshot"), /ordered/);
});

test("weakest-first still prioritizes the weaker frame when every item meets the floor", () => {
  const raw = sampleReport(); raw.rounds[1]!.frames[0]!.score = 6; raw.rounds[1]!.actions[0]!.score = 8; delete (raw.rounds[1]!.actions[0]! as { areas?: unknown }).areas;
  const report = parseBoardReport(raw, "snapshot"); assert.equal(boardOf(report).weakest, null); assert.match(followUp(report), /Prioritize Camera \(6\/10\)/);
});
