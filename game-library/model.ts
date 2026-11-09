import type { GameManifestV1 as IdeaGameManifest } from "@cadre/game-ideas-plugin/model";
export { starterFiles } from "./starters.js";
export const PLUGIN_ID = "cadre.game-library", EDITOR_ID = `${PLUGIN_ID}.editor`;
export const MAX_GAMES = 200, MAX_COVER_BYTES = 512 * 1024;
export type Engine = "godot" | "web";
export type Dimension = "2d" | "3d";
export type Starter = `${Engine}-${Dimension}`;
/** G11 common fields and stable identity; only the origin discriminator is extended. */
export type GameManifestV1 = Omit<IdeaGameManifest, "origin"> & {
  dimension?: Dimension;
  names?: Record<string, string>;
  cover?: { id: string; path: string; mime: string };
  design?: { version: 1; genre?: string; artStyle?: string; languages?: string[]; leaderboards?: unknown[] };
  origin: IdeaGameManifest["origin"] | { kind: "starter"; starter: Starter } | { kind: "adopted" };
};
export type Game = { id: string; path: string; title: string; engine: Engine; dimension?: Dimension; pinned: boolean; unlisted: boolean; titleOverride?: boolean; cover?: boolean };
export type Library = { revision: number; games: Game[]; defaultDirectory?: string; operation?: { id: string; path: string; status: "writing" | "failed"; error?: string } };
export type Inspection = { path: string; registrationRoot: string; vcs: string; candidates: { path: string; engine: Engine | "unknown"; markers: string[] }[]; nestedRepositories: string[]; configurationPaths: string[]; incomplete: boolean; warnings: string[] };
export type Review = { token: string; kind: "adopt" | "starter" | "open"; path: string; title: string; engine: Engine; dimension?: Dimension; inspection: Inspection; writes: string[]; existing?: GameManifestV1; starter?: Starter };
export function record(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error("Invalid library request.");
  return raw as Record<string, unknown>;
}
export function text(raw: unknown, maximum = 200): string {
  if (typeof raw !== "string" || !raw.trim() || raw.length > maximum || raw.includes("\0")) throw new Error("Enter a valid value.");
  return raw.trim();
}
export function engine(raw: unknown): Engine {
  if (raw !== "godot" && raw !== "web") throw new Error("Choose Godot or Web."); return raw;
}
export function starter(raw: unknown): Starter {
  if (!["godot-2d", "godot-3d", "web-2d", "web-3d"].includes(raw as string)) throw new Error("Choose a starter."); return raw as Starter;
}
export function join(parent: string, child: string): string { return `${parent.replace(/[\\/]+$/, "")}${parent.includes("\\") ? "\\" : "/"}${child}`; }
export function folderName(title: string, id: string): string {
  return `${title.normalize("NFKD").replace(/[^a-zA-Z0-9]+/g, "-").replace(/^-|-$/g, "").slice(0, 48) || "game"}-${id}`;
}
function relativePath(raw: unknown): boolean { return typeof raw === "string" && !!raw && !raw.includes("\\") && !raw.startsWith("/") && !raw.split("/").some(p => p === ".." || p === "." || !p) && !/[:\0]/.test(raw); }
export function parseManifest(raw: string): GameManifestV1 {
  if (new TextEncoder().encode(raw).byteLength > 128 * 1024) throw new Error("The game manifest is too large.");
  let value: Record<string, unknown>;
  try { value = record(JSON.parse(raw)); } catch { throw new Error("This folder has an invalid .cadre-game.json. Its files were retained."); }
  const origin = record(value.origin);
  if (value.version !== 1 || typeof value.id !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(value.id) || !relativePath(value.notes)
    || !Array.isArray(value.references) || value.references.length > 100 || value.references.some(raw => {
      const ref = record(raw); return typeof ref.id !== "string" || !relativePath(ref.path) || typeof ref.caption !== "string";
    }) || !["idea", "starter", "adopted"].includes(origin.kind as string)
    || (origin.kind === "idea" && (typeof origin.ideaId !== "string" || !relativePath(origin.archive)))
    || (origin.kind === "starter" && !["godot-2d", "godot-3d", "web-2d", "web-3d"].includes(origin.starter as string))
    || (value.dimension !== undefined && value.dimension !== "2d" && value.dimension !== "3d")) throw new Error("This folder's manifest is not a supported game manifest. Its files were retained.");
  text(value.title); engine(value.engine);
  return value as GameManifestV1;
}
export function visibleGames(library: Library, query: string, unlisted = false): Game[] {
  const needle = query.trim().toLowerCase();
  return library.games.filter(game => game.unlisted === unlisted && `${game.title}\n${game.path}`.toLowerCase().includes(needle))
    .sort((a, b) => Number(b.pinned) - Number(a.pinned));
}
export function inspectionKey(inspection: Inspection): string { return JSON.stringify(inspection); }
