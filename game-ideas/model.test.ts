import assert from "node:assert/strict";
import { test } from "node:test";
import { CHECK_LABELS, FIELD_LABELS, applySuggestion, assistantReply, assistantRequest, checkCurrent, complete, designSource, emptyIdea, handoverFiles, handoverPrompt, patchIdea, referenceName, type Brief, type Idea } from "./model.js";

function fixture(): Idea {
  const idea = emptyIdea("idea-one");
  idea.title = "Rain garden";
  idea.brief = Object.fromEntries(Object.keys(FIELD_LABELS).map(key => [key, `Design for ${key}`])) as Brief;
  return idea;
}
function checked(idea: Idea): Idea {
  const response = { reply: "A small playable is achievable.", check: { points: Object.keys(CHECK_LABELS).map(key => ({ key, status: "question", note: "Measure this in the first playable." })), topRisk: "The loop may not stay interesting." } };
  idea.check = assistantReply(JSON.stringify(response), idea, "check", "claude", "review-model").check;
  return idea;
}
test("an idea starts without a project, with an explicit Godot engine and empty brief", () => {
  const idea = emptyIdea("new-idea");
  assert.equal(idea.engine, "godot"); assert.equal(complete(idea), false); assert.equal(idea.handover, undefined);
  assert.throws(() => assistantRequest(idea, "check"), /all eight/);
  assert.throws(() => handoverFiles(idea, "game-one"), /Complete the brief/);
});
test("only editable fields change; engine changes never silently discard references or messages", () => {
  const idea = fixture();
  idea.references.push({ id: "ref-one", name: "Mood.png", mime: "image/png", size: 100, caption: "Soft warm light", inUse: true });
  idea.messages.push({ id: "message-one", role: "user", text: "Keep its gentle mood." });
  const next = patchIdea(idea, { engine: "web", references: [{ id: "ref-one", caption: "Soft light", inUse: false }] });
  assert.equal(next.engine, "web"); assert.equal(next.references[0]!.inUse, false); assert.deepEqual(next.messages, idea.messages);
  assert.equal(idea.references[0]!.inUse, true);
  assert.throws(() => patchIdea(idea, { messages: [] }), /cannot be edited/);
  assert.throws(() => patchIdea(idea, { references: [] }), /separately/);
  assert.throws(() => patchIdea(idea, { references: [{ id: "foreign", caption: "", inUse: true }] }), /Invalid reference/);
});
test("assistance sees the chosen engine and selected captions, and bounds history without changing the saved conversation", () => {
  const idea = fixture(); idea.engine = "web";
  idea.references.push({ id: "chosen", name: "look.png", mime: "image/png", size: 100, caption: "Low contrast pastels", inUse: true },
    { id: "aside", name: "rejected.png", mime: "image/png", size: 100, caption: "Do not use this", inUse: false });
  idea.messages = Array.from({ length: 20 }, (_, i) => ({ id: `message-${i}`, role: "user", text: "x".repeat(4000) }));
  const request = assistantRequest(idea, "chat"), parsed = JSON.parse(request);
  assert.equal(parsed.engine, "web"); assert.equal(parsed.references.length, 1); assert.equal(parsed.references[0].caption, "Low contrast pastels");
  assert.ok(request.length <= 19_000); assert.ok(parsed.conversation.length < 10); assert.equal(idea.messages.length, 20);
});
test("the seven-point design check refuses duplicates, unknown points and incomplete output", () => {
  const idea = checked(fixture()); assert.equal(idea.check!.points.length, 7); assert.equal(checkCurrent(idea), true);
  for (const points of [idea.check!.points.slice(1), [...idea.check!.points.slice(1), idea.check!.points[1]],
    idea.check!.points.map((point, i) => i ? point : { ...point, key: "invented" })]) {
    assert.throws(() => assistantReply(JSON.stringify({ reply: "Checked", check: { points, topRisk: "Too broad" } }), idea, "check", "claude"), /seven|invalid/);
  }
  assert.throws(() => assistantReply('{"reply":""}', idea, "chat", "claude"), /Text/);
});
test("engine, style or selected-reference edits invalidate the check; putting an unused image aside does not", () => {
  const idea = checked(fixture());
  assert.equal(checkCurrent(patchIdea(idea, { engine: "web" })), false);
  assert.equal(checkCurrent(patchIdea(idea, { brief: { ...idea.brief, artStyle: "Woodcut" } })), false);
  idea.references.push({ id: "aside", name: "unused.jpg", mime: "image/jpeg", size: 20, caption: "Not selected", inUse: false });
  assert.equal(checkCurrent(idea), true);
  idea.references[0]!.inUse = true; assert.equal(checkCurrent(idea), false);
});
test("assistant proposals require explicit adoption and refuse to overwrite a changed brief", () => {
  const idea = fixture(), proposed = { ...idea.brief, artStyle: "Paper cutouts" };
  const result = assistantReply(JSON.stringify({ reply: "Try this style.", proposedBrief: proposed, engine: "web" }), idea, "chat", "claude");
  result.message.id = "suggestion-one"; idea.messages.push(result.message);
  assert.notEqual(idea.brief.artStyle, proposed.artStyle);
  assert.equal(applySuggestion(idea, "suggestion-one").brief.artStyle, proposed.artStyle);
  assert.equal(applySuggestion(idea, "suggestion-one").engine, "godot");
  assert.throws(() => applySuggestion(patchIdea(idea, { brief: { ...idea.brief, concept: "A different game" } }), "suggestion-one"), /draft changed/);
});
test("handover retains the exact engine, brief, conversation, current check and selected-reference identities", () => {
  const idea = fixture(); idea.engine = "web";
  idea.messages.push({ id: "message-one", role: "user", text: "Keep my original wording <script>" });
  idea.references.push({ id: "chosen", name: "../../look.png", mime: "image/png", size: 100, caption: "Pastels", inUse: true },
    { id: "aside", name: "unused.webp", mime: "image/webp", size: 100, caption: "Not this", inUse: false });
  checked(idea);
  const files = handoverFiles(idea, "game-one"), archive = JSON.parse(files[".cadre-idea.json"]!);
  const manifest = JSON.parse(files[".cadre-game.json"]!);
  assert.deepEqual(manifest, { version: 1, id: "game-one", title: idea.title, engine: "web", notes: "NOTES.md",
    references: [{ id: "chosen", path: "references/chosen.png", caption: "Pastels" }],
    origin: { kind: "idea", ideaId: idea.id, archive: ".cadre-idea.json" } });
  assert.ok(files["index.html"]); assert.equal(files["project.godot"], undefined);
  assert.equal(archive.idea.engine, "web"); assert.deepEqual(archive.idea.messages, idea.messages); assert.deepEqual(archive.idea.brief, idea.brief);
  assert.deepEqual(archive.selectedReferences, [{ id: "chosen", path: "references/chosen.png" }]);
  assert.match(files["NOTES.md"]!, /references\/chosen.png/); assert.doesNotMatch(files["NOTES.md"]!, /unused.webp/);
  assert.match(handoverPrompt(idea), /Web \(HTML\/CSS\/JavaScript\)/); assert.match(handoverPrompt(idea), /normal tool approvals/);
  assert.ok(!Object.keys(files).some(name => /AGENTS|CLAUDE/.test(name)));
});
test("Godot handover produces a real scene configuration and safely quotes the game title", () => {
  const idea = checked(fixture()); idea.title = 'Name "quoted"\nnext line';
  const files = handoverFiles(idea, "game-one");
  assert.match(files["project.godot"]!, /run\/main_scene="res:\/\/main.tscn"/);
  assert.ok(files["project.godot"]!.includes(JSON.stringify(idea.title)));
  assert.match(files["main.tscn"]!, /type="Node2D"/); assert.equal(files["index.html"], undefined);
});
test("unsafe reference identities and unsupported formats never become output paths", () => {
  for (const id of ["../outside", "/absolute", "a/b", "a\\b"]) {
    assert.throws(() => referenceName({ id, name: "name", mime: "image/png", size: 10, caption: "", inUse: true }), /Invalid/);
  }
  assert.throws(() => referenceName({ id: "safe", name: "name", mime: "image/svg+xml", size: 10, caption: "", inUse: true }), /Unsupported/);
});
test("a ready or writing handover locks its original design; failed handovers retain editable source", () => {
  const idea = fixture();
  for (const status of ["writing", "ready"] as const) {
    idea.handover = { status, path: "/example/new-game" }; assert.throws(() => patchIdea(idea, { engine: "web" }), /handed over/);
  }
  idea.handover!.status = "failed"; assert.equal(patchIdea(idea, { engine: "web" }).engine, "web");
  assert.equal(designSource(idea), designSource(structuredClone(idea)));
});
