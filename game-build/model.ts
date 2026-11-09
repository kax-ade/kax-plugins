export const PLUGIN_ID = "cadre.game-build", EDITOR_ID = "cadre.game-build.editor";
export const MAX_ENTRIES = 100, MAX_RUNS = 24, MAX_LIBRARY_BYTES = 4 * 1024 * 1024, MAX_INPUT_BYTES = MAX_LIBRARY_BYTES;
export type Kind = "flow" | "skill" | "recipe" | "lesson";
export type Entry = {
  id: string; kind: Kind; title: string; body: string; enabled: boolean;
  category?: "quick" | "build"; focuses?: Record<string, string>;
  description?: string; files?: Record<string, string>; engines?: string[];
  tags?: string[]; check?: string; project?: string; retired?: boolean;
};
export type Run = {
  id: string; created: string; status: "prepared"; project: string; task: string; genre: string; engine: string;
  flow: Entry; skills: Entry[]; lessons: Entry[]; recipes: Entry[]; failure: { check: string; defect: string }; prompt: string;
};
export type Library = { version: 1; revision: number; entries: Entry[]; runs: Run[]; boards?: BoardReport[] };
export type PackagedSkill = { pluginId: string; pluginName: string; version: string; name: string; enabled: boolean; available: boolean };
export const BUILTIN: Entry = { id: "builtin-playable", kind: "flow", title: "Playable change", enabled: true, category: "build",
  body: "Read the project instructions and identify the smallest playable change that serves the request. Make the change in small steps. Run the relevant checks and try the player interaction. Report what changed, what was checked, and any remaining defect.",
  focuses: { puzzle: "Make the rules, legal actions and feedback understandable before adding more content.", action: "Check input response, camera readability and feedback during movement.", simulation: "Check that state changes are observable and repeatable, and that the player can understand their consequences." } };
/** Original starter techniques, written for Cadre rather than imported from the reference product. */
export const BUILTIN_RECIPES: Entry[] = [
  { id: "builtin-input-feedback", kind: "recipe", title: "Trace missing action feedback", enabled: true, check: "input-feedback", tags: ["input", "feedback", "action", "response"],
    body: "Reproduce one specific player action. Follow its input event to the game-state change and then to the visible or audible response. Verify each link separately, fix the first missing link, and repeat the same action with the intended control scheme." },
  { id: "builtin-camera-readability", kind: "recipe", title: "Recover camera readability", enabled: true, check: "camera-readability", tags: ["camera", "visibility", "player", "framing"],
    body: "Capture the exact player position where the view fails. Check whether the target leaves the frame, geometry blocks it, or motion hides the next decision. Change one camera constraint at a time and replay that path at the project's normal display size." },
];
export const emptyLibrary = (): Library => ({ version: 1, revision: 0, entries: [], runs: [] });
export function record(raw: unknown): Record<string, unknown> { if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Expected a document."); return raw as Record<string, unknown>; }
export function text(raw: unknown, max: number, label: string, optional = false): string {
  if (raw === undefined && optional) return "";
  if (typeof raw !== "string" || raw.length > max || raw.includes("\0") || (!optional && !raw.trim())) throw new Error(`${label} is missing or too long (maximum ${max} characters).`);
  return raw.trim();
}
function content(raw: unknown, max: number, label: string): string { text(raw, max, label); return raw as string; }
export function identifier(raw: unknown): string { return text(raw, 100, "Item id"); }
function strings(raw: unknown, max: number): string[] {
  if (raw === undefined) return [];
  if (!Array.isArray(raw) || raw.length > max) throw new Error("Too many list items.");
  return [...new Set(raw.map(value => text(value, 100, "List item")))];
}
function files(raw: unknown): Record<string, string> {
  const result: Record<string, string> = Object.create(null) as Record<string, string>;
  if (raw === undefined) return result;
  const entries = Object.entries(record(raw));
  if (entries.length > 32) throw new Error("A user skill holds at most 32 Markdown files.");
  for (const [path, body] of entries) {
    if (!/^(?:[A-Za-z0-9_-]+\/)*[A-Za-z0-9_-][A-Za-z0-9._-]*\.md$/.test(path) || path.split("/").some(part => part === "..") || path.length > 200) throw new Error("Import Markdown files with safe relative names only; scripts and hidden paths are not supported.");
    result[path] = content(body, 32_000, "Markdown file");
  }
  if (new TextEncoder().encode(JSON.stringify(result)).length > 256_000) throw new Error("A user skill holds at most 256 KiB.");
  return result;
}
function skillHeader(body: string): { title: string; description: string } {
  if (body.includes("!`") || /[\r\u0085\u2028\u2029]/u.test(body.replaceAll("\r\n", "\n"))) throw new Error("A skill must use LF or CRLF and cannot contain executable substitutions.");
  const lines = body.replaceAll("\r\n", "\n").split("\n"), close = lines.indexOf("---", 1);
  if (lines[0] !== "---" || close < 0) throw new Error("A SKILL.md needs front matter with a description.");
  let title = "Imported skill", description = "";
  for (const line of lines.slice(1, close)) {
    if (!line || /^[ \t#]/.test(line)) continue;
    const match = /^(name|description|license|compatibility|metadata):\s*(.*)$/.exec(line);
    if (!match) throw new Error("Skill front matter may contain only name, description, license, compatibility and metadata.");
    if (match[1] === "name") title = match[2]!.replace(/^['"]|['"]$/g, "");
    if (match[1] === "description") description = match[2]!;
  }
  return { title: text(title, 100, "Skill name"), description: text(description, 1000, "Skill description") };
}
export function entry(raw: unknown, id: string): Entry {
  const input = record(raw), kind = input.kind;
  if (typeof kind !== "string" || !["flow", "skill", "recipe", "lesson"].includes(kind)) throw new Error("Choose a flow, skill, recipe or lesson.");
  const result: Entry = { id, kind: kind as Kind, title: text(input.title, 100, "Title"), body: content(input.body, 32_000, "Instructions"), enabled: input.enabled !== false };
  if (kind === "flow") {
    result.category = input.category === "quick" ? "quick" : "build"; result.focuses = Object.create(null) as Record<string, string>;
    const focuses = input.focuses === undefined ? {} : record(input.focuses);
    if (Object.keys(focuses).length > 20) throw new Error("A flow holds at most 20 genre focuses.");
    for (const [name, focus] of Object.entries(focuses)) {
      const key = text(name, 60, "Genre");
      if (Object.hasOwn(result.focuses, key)) throw new Error("Each genre focus needs a distinct name.");
      result.focuses[key] = text(focus, 2000, "Genre focus");
    }
  }
  if (kind === "skill") {
    result.description = text(input.description, 1000, "When to use", true); result.files = files(input.files); result.engines = strings(input.engines, 8);
    if (result.files["SKILL.md"]) skillHeader(result.files["SKILL.md"]);
  }
  if (kind === "recipe") {
    result.tags = strings(input.tags, 20); result.check = text(input.check, 100, "Check id", true);
    result.project = text(input.project, 2000, "Project", true); result.retired = input.retired === true;
  }
  return result;
}
export function editEntry(library: Library, raw: unknown, newId: () => string): Entry {
  const input = record(raw), id = input.id === undefined ? newId() : identifier(input.id), at = library.entries.findIndex(item => item.id === id);
  if (input.id !== undefined && at < 0) throw new Error("This item no longer exists. Reload the library.");
  if (at < 0 && library.entries.length >= MAX_ENTRIES) throw new Error(`The library holds at most ${MAX_ENTRIES} items. Export a backup before removing any.`);
  const result = entry(input, id);
  if (at < 0) library.entries.push(result); else library.entries[at] = result;
  return result;
}
export function importSkill(rawFiles: { path: string; body: string }[]): Omit<Entry, "id"> {
  if (!rawFiles.length || rawFiles.length > 32) throw new Error("Choose SKILL.md and at most 31 Markdown references.");
  const main = rawFiles.filter(file => file.path === "SKILL.md" || file.path.endsWith("/SKILL.md"));
  if (main.length !== 1) throw new Error("Choose exactly one SKILL.md folder.");
  const prefix = main[0]!.path.slice(0, -"SKILL.md".length), normalized: Record<string, string> = Object.create(null) as Record<string, string>;
  for (const file of rawFiles) {
    if (!file.path.startsWith(prefix)) throw new Error("All references must be inside the chosen skill folder.");
    const relative = file.path.slice(prefix.length);
    if (Object.hasOwn(normalized, relative)) throw new Error("Duplicate skill file.");
    normalized[relative] = file.body;
  }
  const checked = files(normalized), metadata = skillHeader(checked["SKILL.md"]!);
  return { kind: "skill", enabled: true, title: metadata.title, description: metadata.description, body: checked["SKILL.md"]!, files: checked };
}
export function importLibrary(library: Library, json: string, newId: () => string): void {
  if (new TextEncoder().encode(json).length > MAX_INPUT_BYTES) throw new Error("Library imports are limited to 4 MiB.");
  const input = record(JSON.parse(json));
  if (input.version !== 1) throw new Error("Unsupported library version.");
  if (!Array.isArray(input.entries) || input.entries.length + library.entries.length > MAX_ENTRIES) throw new Error("The imported library has too many items.");
  const imported = input.entries.map(raw => entry(raw, newId()));
  if (input.runs !== undefined && !Array.isArray(input.runs)) throw new Error("Invalid prepared snapshot list.");
  const runIds = new Map<string, string>();
  const runs = ((input.runs ?? []) as unknown[]).map(raw => {
    const run = record(raw), failure = record(run.failure);
    const instructions = (value: unknown, kind: Kind): Entry[] => {
      if (!Array.isArray(value) || value.length > MAX_ENTRIES) throw new Error("Invalid snapshot instructions.");
      return value.map(item => { const checked = entry(item, identifier(record(item).id)); if (checked.kind !== kind) throw new Error("Invalid snapshot instruction kind."); return checked; });
    };
    const result: Run = { id: newId(), created: text(run.created, 100, "Snapshot date"), status: "prepared",
      engine: text(run.engine, 100, "Snapshot engine", true), project: text(run.project, 2000, "Snapshot project"), task: text(run.task, 12_000, "Snapshot task"), genre: text(run.genre, 60, "Snapshot genre", true),
      flow: entry(run.flow, identifier(record(run.flow).id)), skills: instructions(run.skills, "skill"), lessons: instructions(run.lessons, "lesson"), recipes: instructions(run.recipes, "recipe"),
      failure: { check: text(failure.check, 100, "Failed check", true), defect: text(failure.defect, 2000, "Reported defect", true) }, prompt: content(run.prompt, 256_000, "Frozen prompt") };
    const originalId = identifier(run.id); if (runIds.has(originalId)) throw new Error("Duplicate snapshot identity."); runIds.set(originalId, result.id);
    if (result.flow.kind !== "flow" || !Number.isFinite(Date.parse(result.created)) || new TextEncoder().encode(result.prompt).length > 256_000) throw new Error("Invalid prepared snapshot.");
    return result;
  });
  if (runs.length + library.runs.length > MAX_RUNS) throw new Error("Too many imported prepared snapshots.");
  if (input.boards !== undefined && !Array.isArray(input.boards)) throw new Error("Invalid board report list.");
  const boards = ((input.boards ?? []) as unknown[]).map(raw => { const original = identifier(record(raw).snapshotId), mapped = runIds.get(original); if (!mapped) throw new Error("A board needs its prepared snapshot in the same backup."); return parseBoardReport({ ...record(raw), snapshotId: mapped }, mapped); });
  if (new Set(boards.map(board => board.snapshotId)).size !== boards.length || boards.length + (library.boards?.length ?? 0) > MAX_BOARDS) throw new Error("Too many or duplicate board reports.");
  library.entries.push(...imported); library.runs.push(...runs); if (boards.length) (library.boards ??= []).push(...boards);
}
const tokens = (value: string) => new Set((value.toLowerCase().match(/[\p{L}\p{N}]{3,}/gu) ?? []).filter(word => !new Set(["the", "and", "with", "from", "this", "that", "check", "game", "does", "not", "for", "are", "has", "have", "into", "when", "then", "but", "should"]).has(word)));
export function recipesForFailure(library: Library, failure: { check?: string; defect?: string; project?: string }): Entry[] {
  const check = failure.check?.trim().toLowerCase() ?? "", defect = failure.defect?.trim() ?? "";
  if (!check && !defect) return [];
  const words = tokens(`${check} ${defect}`);
  return [...BUILTIN_RECIPES, ...library.entries].filter(item => item.kind === "recipe" && item.enabled && !item.retired && (!item.project || item.project === failure.project))
    .map(item => {
      const exact = !!check && item.check?.toLowerCase() === check;
      const overlap = [...tokens(`${item.title} ${item.check ?? ""} ${(item.tags ?? []).join(" ")}`)].filter(word => words.has(word)).length;
      return { item, score: exact ? 100 : overlap >= 2 ? overlap : 0 };
    }).filter(hit => hit.score > 0).sort((a, b) => b.score - a.score || a.item.id.localeCompare(b.item.id)).slice(0, 4).map(hit => structuredClone(hit.item));
}
export function prepareRun(library: Library, raw: unknown, newId: () => string): Run {
  if (library.runs.length >= MAX_RUNS) throw new Error(`Keep at most ${MAX_RUNS} prepared snapshots. Export a backup before deleting one.`);
  const input = record(raw), flowId = identifier(input.flowId), flow = flowId === BUILTIN.id ? BUILTIN : library.entries.find(item => item.id === flowId && item.kind === "flow");
  if (!flow?.enabled) throw new Error("Choose an enabled flow.");
  const project = text(input.project, 2000, "Project"), task = text(input.task, 12_000, "Task"), genre = text(input.genre, 60, "Genre", true), engine = text(input.engine, 100, "Engine", true);
  if (genre && !Object.hasOwn(flow.focuses ?? {}, genre)) throw new Error("Choose a genre focus from this flow.");
  const failure = { check: text(input.check, 100, "Failed check", true), defect: text(input.defect, 2000, "Reported defect", true) };
  const skills = library.entries.filter(item => item.kind === "skill" && item.enabled && (!item.engines?.length || item.engines.includes(engine)));
  const lessons = library.entries.filter(item => item.kind === "lesson" && item.enabled), recipes = recipesForFailure(library, { ...failure, project });
  const run: Run = { id: newId(), created: new Date().toISOString(), status: "prepared", project, task, genre, engine, flow: structuredClone(flow), skills: structuredClone(skills), lessons: structuredClone(lessons), recipes, failure, prompt: "" };
  const section = (title: string, body: string) => `\n## ${title}\n${body}\n`;
  run.prompt = `# Prepared game work\nSnapshot: ${run.id}\nProject: ${project}\nSkill engine filter: ${engine || "general"}\n\n${task}\n`
    + section(`Flow: ${flow.title}`, flow.body)
    + (genre ? section(`Genre focus: ${genre}`, flow.focuses![genre]!) : "")
    + skills.map(skill => section(`User skill: ${skill.title}${skill.description ? ` — ${skill.description}` : ""}`, skill.body + Object.entries(skill.files ?? {}).filter(([path]) => path !== "SKILL.md").map(([path, body]) => section(`Reference: ${path}`, body)).join(""))).join("")
    + lessons.map(lesson => section(`User lesson: ${lesson.title}`, lesson.body)).join("")
    + ((failure.check || failure.defect) ? section("Reported failure", [failure.check, failure.defect].filter(Boolean).join("\n")) : "")
    + recipes.map(recipe => section(`Recipe for this failure: ${recipe.title}`, recipe.body)).join("");
  if (new TextEncoder().encode(run.prompt).length > 256_000) throw new Error("The selected instructions exceed the 256 KiB prepared-prompt limit. Disable unused skills or shorten this flow.");
  library.runs.push(run); return run;
}
import { parseBoardReport, MAX_BOARDS, type BoardReport } from "./board.js";
