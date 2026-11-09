/** Reporting only. Imported assertions never authorize execution, landing, play or spending. */
import { record, text } from "./model.js";
export const MAX_REPORT_BYTES = 3 * 1024 * 1024, MAX_BOARDS = 16;
export type Judge = { callId: string; requestedProvider: string; servedProvider: string; requestedModel: string; servedModel: string; fallback: boolean; parse: "valid" | "invalid"; promptSha256: string; responseSha256: string };
export type Score = { id: string; label: string; score: number | null; note: string; mediaIds: string[] };
export const AREAS = ["action", "flow", "feet", "facing", "timing"] as const;
export type ActionScore = Score & { areas?: Record<typeof AREAS[number], number> };
export type PlayScore = Score & { goal: string; value: number | null; side: "computer" | "phone" | "unknown" };
export type BoardRound = { id: string; at: string; head: string; reading: number; loaded: boolean; bar: number; judge: Judge; frames: Score[]; actions: ActionScore[]; play: PlayScore[] };
export type BoardMedia = { id: string; label: string; kind: "still" | "video"; mime: "image/png" | "image/jpeg" | "image/webp" | "video/webm" | "video/mp4"; base64: string; sha256: string; head: string; reading: number; at: string };
export type BoardStep = { id: string; label: string; outcome: "merged" | "not-merged" | "working" | "unknown"; note: string; roundIds: string[] };
export type Optimization = { label: string; before: number; after: number; unit: string; environment: string; note: string };
export type BoardReport = { version: 1; snapshotId: string; title: string; status: "working" | "paused" | "stopped" | "failed" | "incomplete" | "completed"; summary: string; reading: number; rounds: BoardRound[]; media: BoardMedia[]; steps: BoardStep[]; optimizations: Optimization[] };
export type BoardSession = { sessionId: string; name: string; vendor: string; model?: string; state: string; status: string; startedAt: string; modifiedAt?: string };
export type BoardWorker = { sessionId: string; name: string; state: string; status: string; activity?: string; error?: string; durationMs?: number };
export type ObservedRound = { key: string; prompt: string; toolCalls: number; startedAt: string; endedAt?: string; closed: boolean };
export type ObservedVersion = { sha: string; shortSha: string; subject: string; author: string; at?: string };
export type BoardObservation = { observedAt: string; sessions: BoardSession[]; selectedSessionId?: string; workers: BoardWorker[]; rounds: ObservedRound[]; versions: ObservedVersion[]; versionsComplete: boolean; versionsError?: string; omittedSessions: number; omittedWorkers: number; omittedRounds: number; history: "complete" | "reading" | "partial" | "unread"; judge: "unavailable"; nativeEvidence: "unavailable"; currentHead: null };
const string = (raw: unknown, max: number, label: string) => text(raw, max, label);
function list<T>(raw: unknown, max: number, label: string, parse: (entry: unknown) => T): T[] {
  if (!Array.isArray(raw) || raw.length > max) throw new Error(`${label} must be a list of at most ${max} entries.`);
  return raw.map(parse);
}
function unique<T extends { id: string }>(rows: T[], label: string): T[] {
  if (new Set(rows.map(row => row.id)).size !== rows.length) throw new Error(`Duplicate ${label} identity.`);
  return rows;
}
const id = (raw: unknown) => { const result = string(raw, 100, "Record id"); if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(result)) throw new Error("Record ids use letters, digits, dot, dash and underscore."); return result; };
const integer = (raw: unknown, max: number, label: string) => { if (!Number.isSafeInteger(raw) || (raw as number) < 1 || (raw as number) > max) throw new Error(`Invalid ${label}.`); return raw as number; };
const finite = (raw: unknown, label: string, max = 1e12) => { if (typeof raw !== "number" || !Number.isFinite(raw) || Math.abs(raw) > max) throw new Error(`Invalid ${label}.`); return raw; };
const score = (raw: unknown, max = 10) => { const value = finite(raw, "score", max); if (value < 0) throw new Error("A score cannot be negative."); return value; };
const sha = (raw: unknown, sizes: string) => { const value = string(raw, 64, "Digest"); if (!new RegExp(`^(?:${sizes})$`).test(value)) throw new Error("A digest must be a full lowercase SHA hash."); return value; };
const digest = (raw: unknown) => sha(raw, "[a-f0-9]{64}");
const head = (raw: unknown) => sha(raw, "[a-f0-9]{40}|[a-f0-9]{64}");
const date = (raw: unknown) => { const value = string(raw, 40, "Date"); if (!/^\d{4}-\d\d-\d\dT/.test(value) || !Number.isFinite(Date.parse(value))) throw new Error("Use an ISO date with a time zone."); if (!/(?:Z|[+-]\d\d:\d\d)$/.test(value)) throw new Error("Use an ISO date with a time zone."); return new Date(value).toISOString(); };
function judge(raw: unknown): Judge {
  const value = record(raw), result: Judge = { callId: string(value.callId, 200, "Judge call"), requestedProvider: string(value.requestedProvider, 100, "Requested provider"), servedProvider: string(value.servedProvider, 100, "Served provider"), requestedModel: string(value.requestedModel, 200, "Requested model"), servedModel: string(value.servedModel, 200, "Served model"), fallback: value.fallback as boolean, parse: value.parse as Judge["parse"], promptSha256: digest(value.promptSha256), responseSha256: digest(value.responseSha256) };
  if (typeof value.fallback !== "boolean" || !["valid", "invalid"].includes(result.parse)) throw new Error("A judge needs explicit parse and fallback provenance.");
  if (!result.fallback && (result.requestedProvider !== result.servedProvider || result.requestedModel !== result.servedModel)) throw new Error("Changed judge provider/model requires fallback provenance.");
  return result;
}
function item(raw: unknown): Score {
  const value = record(raw);
  return { id: id(value.id), label: string(value.label, 200, "Score label"), score: value.score === null ? null : score(value.score), note: text(value.note, 2000, "Judge note", true), mediaIds: list(value.mediaIds ?? [], 16, "Evidence ids", id) };
}
function action(raw: unknown): ActionScore {
  const value = record(raw), result: ActionScore = item(raw);
  if (value.areas !== undefined) {
    const areas = record(value.areas); result.areas = Object.fromEntries(AREAS.map(key => [key, score(areas[key], 2)])) as ActionScore["areas"];
    if (result.score === null || Math.abs(Object.values(result.areas!).reduce((a, b) => a + b, 0) - result.score) > 0.001) throw new Error("Action rubric areas must add up to its score.");
  }
  return result;
}
function play(raw: unknown): PlayScore {
  const value = record(raw), result: PlayScore = { ...item(raw), goal: string(value.goal, 200, "Play goal"), value: value.value === null ? null : finite(value.value, "Play measurement"), side: value.side as PlayScore["side"] };
  if (!["computer", "phone", "unknown"].includes(result.side)) throw new Error("A play measurement needs an explicit device side.");
  if (result.value === null && result.score !== null) throw new Error("Unmeasured play cannot carry a score.");
  return result;
}
function round(raw: unknown): BoardRound {
  const value = record(raw);
  if (typeof value.loaded !== "boolean") throw new Error("A round must say whether its build loaded.");
  return { id: id(value.id), at: date(value.at), head: head(value.head), reading: integer(value.reading, 1e6, "reading revision"), loaded: value.loaded, bar: score(value.bar), judge: judge(value.judge), frames: unique(list(value.frames, 24, "Key frames", item), "key frame"), actions: unique(list(value.actions, 24, "Actions", action), "action"), play: unique(list(value.play, 24, "Play checks", play), "play check") };
}
function media(raw: unknown): BoardMedia {
  const value = record(raw), kind = value.kind as BoardMedia["kind"], mime = value.mime as BoardMedia["mime"];
  if (!(kind === "still" && ["image/png", "image/jpeg", "image/webp"].includes(mime)) && !(kind === "video" && ["video/webm", "video/mp4"].includes(mime))) throw new Error("Evidence must be a PNG, JPEG, WebP still or WebM/MP4 video.");
  const base64 = string(value.base64, kind === "still" ? 700_000 : 2_800_000, "Evidence base64");
  if (!/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(base64)) throw new Error("Evidence needs canonical base64 bytes, not a URL or file path.");
  return { id: id(value.id), label: string(value.label, 200, "Evidence label"), kind, mime, base64, sha256: digest(value.sha256), head: head(value.head), reading: integer(value.reading, 1e6, "Evidence reading"), at: date(value.at) };
}
/** Validate the whole report before the host's single CAS update. No best-effort partial imports. */
export function parseBoardReport(raw: unknown, snapshotId: string): BoardReport {
  if (new TextEncoder().encode(JSON.stringify(raw)).length > MAX_REPORT_BYTES) throw new Error("A board report is limited to 3 MiB.");
  const value = record(raw);
  if (value.version !== 1 || value.snapshotId !== snapshotId) throw new Error("The report must name this prepared snapshot and version 1.");
  const result: BoardReport = { version: 1, snapshotId, title: string(value.title, 200, "Build title"), summary: string(value.summary, 4000, "Result summary"), status: value.status as BoardReport["status"], reading: integer(value.reading, 1e6, "Current reading"), rounds: unique(list(value.rounds, 48, "Rounds", round), "round"), media: unique(list(value.media, 64, "Media", media), "media"), optimizations: list(value.optimizations, 24, "Optimizations", raw => { const each = record(raw); return { label: string(each.label, 200, "Optimization label"), before: finite(each.before, "Before measurement"), after: finite(each.after, "After measurement"), unit: string(each.unit, 40, "Measurement unit"), environment: string(each.environment, 1000, "Measurement environment"), note: string(each.note, 2000, "Measurement limitation") }; }), steps: unique(list(value.steps, 48, "Steps", raw => { const each = record(raw), outcome = each.outcome as BoardStep["outcome"]; if (!["merged", "not-merged", "working", "unknown"].includes(outcome)) throw new Error("Invalid step outcome."); return { id: id(each.id), label: string(each.label, 200, "Part name"), outcome, note: string(each.note, 2000, "Part note"), roundIds: list(each.roundIds, 48, "Part rounds", id) }; }), "part") };
  if (!["working", "paused", "stopped", "failed", "incomplete", "completed"].includes(result.status)) throw new Error("Invalid result status.");
  const mediaById = new Map(result.media.map(each => [each.id, each]));
  const calls = new Set<string>();
  for (const [index, each] of result.rounds.entries()) {
    unique([...each.frames, ...each.actions, ...each.play], "score item");
    if (each.reading > result.reading || (index > 0 && (each.at < result.rounds[index - 1]!.at || each.reading < result.rounds[index - 1]!.reading))) throw new Error("Rounds must be ordered and cannot name a future reading.");
    if (calls.has(each.judge.callId)) throw new Error("Duplicate judge call identity."); calls.add(each.judge.callId);
    for (const score of [...each.frames, ...each.actions, ...each.play]) for (const key of score.mediaIds) {
      const found = mediaById.get(key);
      if (!found || found.head !== each.head || found.reading !== each.reading) throw new Error("Evidence must match the round's exact head and reading.");
    }
  }
  for (const step of result.steps) if (step.roundIds.some(key => !result.rounds.some(each => each.id === key))) throw new Error("A part names an unknown round.");
  return result;
}
export async function verifyBoardMedia(report: BoardReport): Promise<void> {
  for (const each of report.media) {
    const bytes = Uint8Array.from(atob(each.base64), char => char.charCodeAt(0));
    const hash = [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))].map(byte => byte.toString(16).padStart(2, "0")).join("");
    if (hash !== each.sha256) throw new Error(`Evidence hash mismatch: ${each.label}.`);
    const starts = (...prefix: number[]) => prefix.every((byte, index) => bytes[index] === byte);
    const ascii = (start: number, end: number) => new TextDecoder().decode(bytes.slice(start, end));
    const valid = each.mime === "image/png" ? starts(137, 80, 78, 71, 13, 10, 26, 10)
      : each.mime === "image/jpeg" ? starts(255, 216, 255)
      : each.mime === "image/webp" ? ascii(0, 4) === "RIFF" && ascii(8, 12) === "WEBP"
      : each.mime === "video/webm" ? starts(26, 69, 223, 163) : ascii(4, 8) === "ftyp";
    if (!valid) throw new Error(`Evidence bytes do not match their media type: ${each.label}.`);
  }
}
const average = (rows: Score[]) => rows.length ? rows.reduce((sum, each) => sum + (each.score ?? 0), 0) / rows.length : null;
export function roundTotal(each: BoardRound): number | null {
  if (each.judge.parse !== "valid" || !each.loaded) return null;
  const frames = average(each.frames), actions = average(each.actions);
  return frames === null ? actions : actions === null ? frames : (frames + actions) / 2;
}
export function boardOf(report: BoardReport) {
  const latest = report.rounds.at(-1), valid = latest?.reading === report.reading && latest.judge.parse === "valid" && latest.loaded ? latest : undefined;
  const total = valid ? roundTotal(valid) : null, floor = valid ? Math.max(0, valid.bar - 2) : null;
  const scores = valid ? [...valid.frames, ...valid.actions].sort((a, b) => (a.score ?? -1) - (b.score ?? -1) || a.id.localeCompare(b.id)) : [];
  const weakest = scores.find(each => each.score === null || each.score < floor!) ?? null;
  const versions = new Map<string, { head: string; at: string; total: number | null; round: string }>();
  for (const each of report.rounds) if (each.loaded) versions.set(each.head, { head: each.head, at: versions.get(each.head)?.at ?? each.at, total: roundTotal(each), round: each.id });
  return { latest: valid ?? null, total, floor, weakest, minimum: scores[0] ?? null, reached: total !== null && total >= valid!.bar && weakest === null,
    play: valid ? average(valid.play) : null, unmeasured: valid?.play.filter(each => each.score === null).length ?? 0,
    rounds: report.rounds.map(each => ({ round: each, total: roundTotal(each), restarted: each.reading !== report.reading })),
    versions: [...versions.values()], current: null,
    actions: valid ? [...valid.actions].sort((a, b) => (a.score ?? -1) - (b.score ?? -1) || a.id.localeCompare(b.id)) : [],
    playItems: valid ? [...valid.play].sort((a, b) => (a.score ?? 11) - (b.score ?? 11) || a.id.localeCompare(b.id)) : [] };
}
/** Pure text for an explicitly opened unsent draft. No send or execution API is called here. */
export function followUp(report: BoardReport, itemId?: string): string {
  const board = boardOf(report), latest = board.latest;
  if (!latest) return `No current valid judgement for ${report.title} at reading ${report.reading}. Recheck it before making a claim. Imported provenance is unverified.`;
  const chosen = itemId ? [...latest.frames, ...latest.actions, ...latest.play].find(each => each.id === itemId) : board.minimum ?? board.playItems[0];
  if (itemId && !chosen) throw new Error("This scored item no longer exists in the latest reading.");
  return `Follow up on ${report.title}, prepared snapshot ${report.snapshotId}.\nImported report; judge/capture origin is unverified. Check the actual project before acting.\nHead ${latest.head}; reading ${latest.reading}; round ${latest.id}; judge call ${latest.judge.callId}.\n${chosen ? `Prioritize ${chosen.label} (${chosen.score ?? "unmeasured"}/10): ${chosen.note}` : "Review the remaining checks."}\nPreserve unrelated work, reproduce the issue, make the smallest justified fix and report new evidence. Do not assume this imported result is current, landed or playable.`;
}
