/** Original game-design workflow; no game files or vendor credentials belong to the frame. */
export const PLUGIN_ID = "cadre.game-ideas";
export const EDITOR_ID = "cadre.game-ideas.editor";
export const FIELD_LABELS = {
  concept: "Concept", playerGoal: "Player goal", coreLoop: "Core loop", controls: "Controls",
  challenge: "Challenge", progression: "Progression", artStyle: "Art style", firstPlayable: "First playable",
} as const;
export type Brief = Record<keyof typeof FIELD_LABELS, string>;
export const CHECK_LABELS = {
  clarity: "Clear player goal", interaction: "Understandable controls", loop: "Repeatable core loop",
  challenge: "Interesting challenge", progression: "Visible progression", presentation: "Coherent art and feedback",
  scope: "A small first playable",
} as const;
export type CheckPoint = { key: keyof typeof CHECK_LABELS; status: "ready" | "question" | "risk"; note: string };
export type DesignCheck = { points: CheckPoint[]; topRisk: string; source: string; vendor: string; model?: string };
export type Reference = { id: string; name: string; mime: string; size: number; caption: string; inUse: boolean };
export type Message = { id: string; role: "user" | "assistant"; text: string; suggestion?: Brief; source?: string };
export type Idea = {
  id: string; revision: number; title: string; engine: "godot" | "web"; brief: Brief;
  messages: Message[]; references: Reference[]; check?: DesignCheck;
  pending?: string; pendingUntil?: number; error?: string; retryMessageId?: string; replyReserveBytes?: number;
  handover?: { status: "writing" | "ready" | "failed"; path: string; expiresAt?: number };
  handoverHistory?: { status: "failed"; path: string }[];
};
export const MAX_REFERENCES = 4;
export const MAX_IMAGE_BYTES = 4 * 1024 * 1024;
export const MAX_IDEAS = 24;
/** Conversation/brief and required checks have separate budgets, so a full conversation can still be checked. */
export const MAX_CONVERSATION_BYTES = 256 * 1024;
export const MAX_CHECK_BYTES = 128 * 1024;
export const MAX_OPERATION_BYTES = 64 * 1024;
export const MAX_DOCUMENT_BYTES = MAX_CONVERSATION_BYTES + MAX_CHECK_BYTES + MAX_OPERATION_BYTES;
export const MAX_MESSAGES = 40;
const MAX_REPLY_CHARS = 6000;
const MAX_BRIEF_CHARS = 1200;

export function record(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Expected an object.");
  return raw as Record<string, unknown>;
}
export function text(raw: unknown, max: number, empty = true): string {
  if (typeof raw !== "string" || raw.length > max || (!empty && !raw.trim()) || raw.includes("\0")) throw new Error("Text is empty or exceeds its limit.");
  return raw;
}
export function identifier(raw: unknown): string {
  if (typeof raw !== "string" || !/^[a-zA-Z0-9-]{1,64}$/.test(raw)) throw new Error("Invalid idea or reference identifier.");
  return raw;
}
export function brief(raw: unknown): Brief {
  const input = record(raw), output = {} as Brief;
  for (const key of Object.keys(FIELD_LABELS) as (keyof Brief)[]) output[key] = text(input[key], MAX_BRIEF_CHARS);
  return output;
}
export function emptyIdea(id: string): Idea {
  return { id: identifier(id), revision: 0, title: "Untitled idea", engine: "godot",
    brief: Object.fromEntries(Object.keys(FIELD_LABELS).map(key => [key, ""])) as Brief, messages: [], references: [] };
}
/** The full canonical input avoids treating a hash collision as a current design review. */
export function designSource(idea: Idea): string {
  return JSON.stringify([idea.engine, idea.brief, idea.references.filter(ref => ref.inUse).map(ref => [ref.id, ref.caption])]);
}
/** JSON escaping can take six bytes per UTF-16 code unit; source is frozen before inference. */
export function assistantReplyReserve(idea: Idea): number {
  const largest: Message = { id: "x".repeat(64), role: "assistant", text: "\u0001".repeat(MAX_REPLY_CHARS),
    suggestion: Object.fromEntries(Object.keys(FIELD_LABELS).map(key => [key, "\u0001".repeat(MAX_BRIEF_CHARS)])) as Brief,
    source: designSource(idea) };
  return new TextEncoder().encode(JSON.stringify(largest)).length + 1;
}
export function complete(idea: Idea): boolean { return Object.values(idea.brief).every(value => value.trim().length > 0); }
export function checkCurrent(idea: Idea): boolean { return idea.check?.source === designSource(idea); }

export function patchIdea(idea: Idea, raw: unknown): Idea {
  if (idea.handover?.status === "writing" || idea.handover?.status === "ready") throw new Error("This idea is already being handed over.");
  const patch = record(raw);
  if (Object.keys(patch).some(key => !["title", "engine", "brief", "references"].includes(key))) throw new Error("That part of the idea cannot be edited directly.");
  const next = structuredClone(idea);
  if (patch.title !== undefined) next.title = text(patch.title, 100, false);
  if (patch.engine !== undefined) {
    if (patch.engine !== "godot" && patch.engine !== "web") throw new Error("Choose Godot or Web.");
    next.engine = patch.engine;
  }
  if (patch.brief !== undefined) next.brief = brief(patch.brief);
  if (patch.references !== undefined) {
    if (!Array.isArray(patch.references) || patch.references.length !== idea.references.length) throw new Error("References must be added or removed separately.");
    const seen = new Set<string>();
    next.references = patch.references.map(rawRef => {
      const input = record(rawRef), ref = idea.references.find(item => item.id === input.id);
      if (!ref || seen.has(ref.id) || typeof input.inUse !== "boolean") throw new Error("Invalid reference selection.");
      seen.add(ref.id);
      return { ...ref, inUse: input.inUse, caption: text(input.caption, 500) };
    });
  }
  return next;
}

export function assistantRequest(idea: Idea, mode: "chat" | "check"): string {
  if (mode === "check" && !complete(idea)) throw new Error("Fill all eight brief fields before the design check.");
  const input = { mode, engine: idea.engine, brief: idea.brief,
    references: idea.references.filter(ref => ref.inUse).map(ref => ({ name: ref.name, caption: ref.caption })),
    // Preserve the durable conversation; only bound the text sent for this assistance turn.
    conversation: idea.messages.slice(-10).map(({ role, text }) => ({ role, text })) };
  let request = JSON.stringify(input);
  while (request.length > 19_000 && input.conversation.length > 1) { input.conversation.shift(); request = JSON.stringify(input); }
  if (request.length > 19_000) throw new Error("This request is too long for idea assistance. Shorten the brief or message.");
  return request;
}

export function assistantReply(raw: string, idea: Idea, mode: "chat" | "check", vendor: string, model?: string): { message: Message; check?: DesignCheck } {
  const response = record(JSON.parse(raw));
  const message: Message = { id: "pending", role: "assistant", text: text(response.reply, MAX_REPLY_CHARS, false), source: designSource(idea) };
  if (response.proposedBrief !== undefined) message.suggestion = brief(response.proposedBrief);
  let check: DesignCheck | undefined;
  if (mode === "check") {
    const review = record(response.check);
    if (!Array.isArray(review.points) || review.points.length !== 7) throw new Error("The design check did not return all seven points.");
    const seen = new Set<string>();
    const points = review.points.map(rawPoint => {
      const point = record(rawPoint), key = point.key;
      if (typeof key !== "string" || !Object.hasOwn(CHECK_LABELS, key) || seen.has(key)
        || !["ready", "question", "risk"].includes(String(point.status))) throw new Error("The design check has invalid or repeated points.");
      seen.add(key);
      return { key, status: point.status, note: text(point.note, 800, false) } as CheckPoint;
    });
    check = { points, topRisk: text(review.topRisk, 1200, false), source: designSource(idea), vendor, ...(model ? { model } : {}) };
  }
  return { message, ...(check ? { check } : {}) };
}

export function applySuggestion(idea: Idea, messageId: string): Idea {
  const message = idea.messages.find(row => row.id === messageId);
  if (!message?.suggestion || message.source !== designSource(idea)) throw new Error("The draft changed. Ask for a fresh suggestion before applying it.");
  return patchIdea(idea, { brief: message.suggestion });
}

/** Shared on-disk contract for idea handover, starters and game-library discovery.
 * Paths are project-relative; id identifies the game, independently of its source idea.
 */
export type GameManifestV1 = {
  version: 1; id: string; title: string; engine: Idea["engine"]; notes: "NOTES.md";
  references: { id: string; path: string; caption: string }[];
  origin: { kind: "idea"; ideaId: string; archive: ".cadre-idea.json" };
};
export function handoverFiles(idea: Idea, gameId: string): Record<string, string> {
  if (!complete(idea) || !checkCurrent(idea)) throw new Error("Complete the brief and run a current seven-point design check first.");
  const selected = idea.references.filter(ref => ref.inUse);
  const sections = (Object.keys(FIELD_LABELS) as (keyof Brief)[]).map(key => `## ${FIELD_LABELS[key]}\n\n${idea.brief[key]}\n`).join("\n");
  const notes = `# ${idea.title}\n\nEngine: ${idea.engine === "godot" ? "Godot 4" : "Web"}\n\n${sections}\n## References\n\n${selected.map(ref => `- references/${referenceName(ref)} — ${ref.caption || ref.name}`).join("\n") || "None selected."}\n\n## Design check\n\n${idea.check!.points.map(point => `- ${CHECK_LABELS[point.key]} [${point.status}]: ${point.note}`).join("\n")}\n\nTop risk: ${idea.check!.topRisk}\n`;
  const manifest: GameManifestV1 = { version: 1, id: identifier(gameId), title: idea.title, engine: idea.engine, notes: "NOTES.md",
    references: selected.map(ref => ({ id: ref.id, path: `references/${referenceName(ref)}`, caption: ref.caption })),
    origin: { kind: "idea", ideaId: idea.id, archive: ".cadre-idea.json" } };
  const shared = { "NOTES.md": notes, ".cadre-game.json": JSON.stringify(manifest, null, 2), ".cadre-idea.json": JSON.stringify({ version: 1, idea, selectedReferences: selected.map(ref => ({ id: ref.id, path: `references/${referenceName(ref)}` })) }, null, 2),
    ".gitignore": idea.engine === "godot" ? ".godot/\n" : "node_modules/\ndist/\n" };
  return idea.engine === "godot" ? { ...shared,
    "project.godot": `config_version=5\n\n[application]\nconfig/name=${JSON.stringify(idea.title)}\nrun/main_scene="res://main.tscn"\n\n[rendering]\nrenderer/rendering_method="gl_compatibility"\n`,
    "main.tscn": '[gd_scene format=3]\n\n[node name="Game" type="Node2D"]\n\n[node name="Welcome" type="Label" parent="."]\ntext = "Your game design is ready. Send the prepared chat to start building."\n',
  } : { ...shared, "index.html": '<!doctype html>\n<meta charset="utf-8">\n<meta name="viewport" content="width=device-width, initial-scale=1">\n<title>Game design ready</title>\n<h1>Your game design is ready</h1>\n<p>Send the prepared chat in Cadre to start building.</p>\n' };
}
export function referenceName(ref: Reference): string {
  const extension: Record<string, string> = { "image/png": "png", "image/jpeg": "jpg", "image/webp": "webp" };
  if (!extension[ref.mime]) throw new Error("Unsupported reference image.");
  return `${identifier(ref.id)}.${extension[ref.mime]}`;
}
export function handoverPrompt(idea: Idea): string {
  return `Build the game described in NOTES.md using ${idea.engine === "godot" ? "Godot 4" : "Web (HTML/CSS/JavaScript)"}. Keep the chosen engine and art direction. Read .cadre-idea.json for the complete idea conversation and the seven-point design check. Read the selected images in references/ as visual references, not as approved in-game assets. Address the top risk and make the first playable before broadening scope. Follow this chat's normal tool approvals.\n\n${idea.brief.firstPlayable}`;
}
