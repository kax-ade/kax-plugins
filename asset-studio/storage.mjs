/**
 * Where a workspace's Asset Studio projects live when CADRE is the host, and how a store the
 * upstream package wrote under its own convention gets there.
 *
 * The upstream `ProjectRepository` defaults to `.dsh/asset-studio/` -- the DSH product's
 * dot-directory. Hosted inside CADRE that put a second product's directory in every workspace the
 * plugin touched, beside the `.cadre/` the client already uses for upload staging. The package now
 * takes the store's directory as an option, so CADRE names its own and moves what an earlier
 * build left behind.
 */
import { lstat, mkdir, readdir, rename, rmdir } from "node:fs/promises";
import { join } from "node:path";

/** Relative to the workspace, and inside the same `.cadre/` the client stages uploads under. */
export const STORAGE_DIR = join(".cadre", "asset-studio");
/** The upstream default, which builds before 2026-09-03 wrote to. */
export const LEGACY_STORAGE_DIR = join(".dsh", "asset-studio");

/** What sits at `path` without following a link: `"dir"`, `"file"`, `"link"`, `"other"`, or `undefined`. */
async function kindOf(path) {
  try {
    const info = await lstat(path);
    if (info.isSymbolicLink()) return "link";
    if (info.isDirectory()) return "dir";
    if (info.isFile()) return "file";
    return "other";
  } catch (error) {
    if (error.code === "ENOENT") return undefined;
    throw error;
  }
}

async function removeIfEmpty(path) {
  try {
    if ((await readdir(path)).length === 0) await rmdir(path);
  } catch (error) {
    if (error.code !== "ENOENT") throw error;
  }
}

/**
 * Move a legacy `.dsh/asset-studio/` store into `.cadre/asset-studio/` and report which entries
 * (`projects`, `index.json`) moved. `[]` means there was nothing to move, or nothing it was safe
 * to move; the caller opens the new location either way.
 *
 * The store is moved **as a unit or not at all**. Its two entries only mean something together --
 * an index beside someone else's projects directory hides or misattributes every project -- so a
 * target that already holds either entry is a newer store, and the legacy one is left where it is
 * for the user to inspect rather than clobbered, spliced or discarded. A target directory holding
 * neither is fine: the client creates `.cadre/asset-studio/.import-tmp/` before the first upload,
 * possibly before this service has run once.
 *
 * Nothing on either side is followed through a link. `lstat` everywhere: a symlink planted at
 * `.dsh`, `.dsh/asset-studio`, `.cadre` or `.cadre/asset-studio` would let a rename carry the store
 * out of the workspace before the upstream repository's own checks ever ran, and a legacy
 * `index.json` that is itself a link would become the live index of the new store. Any of those
 * means no migration.
 *
 * Two renames cannot be atomic together, so `projects` goes first and `index.json` second, and a
 * failure on the second puts the first back. A store with an index and no projects would be read
 * as "nothing here"; a store with projects and no index would be re-indexed empty -- both hide
 * data, so neither half is left standing alone. `rename` is injectable so that second failure can
 * be produced in a test; nothing else passes it.
 */
export async function migrateLegacyStore(workspace, { rename: move = rename } = {}) {
  const dshRoot = join(workspace, ".dsh");
  const legacy = join(workspace, LEGACY_STORAGE_DIR);
  if ((await kindOf(dshRoot)) !== "dir" || (await kindOf(legacy)) !== "dir") return [];
  const legacyProjects = await kindOf(join(legacy, "projects"));
  const legacyIndex = await kindOf(join(legacy, "index.json"));
  if (legacyProjects === undefined && legacyIndex === undefined) return [];
  if ((legacyProjects !== undefined && legacyProjects !== "dir") || (legacyIndex !== undefined && legacyIndex !== "file")) return [];

  const cadreRoot = join(workspace, ".cadre");
  const target = join(workspace, STORAGE_DIR);
  const cadreKind = await kindOf(cadreRoot);
  if (cadreKind !== undefined && cadreKind !== "dir") return [];
  const targetKind = await kindOf(target);
  if (targetKind !== undefined && targetKind !== "dir") return [];
  if ((await kindOf(join(target, "projects"))) !== undefined || (await kindOf(join(target, "index.json"))) !== undefined) return [];

  await mkdir(target, { recursive: true });
  const moved = [];
  for (const entry of ["projects", "index.json"]) {
    if ((await kindOf(join(legacy, entry))) === undefined) continue;
    try {
      await move(join(legacy, entry), join(target, entry));
    } catch (error) {
      for (const done of moved.reverse()) await move(join(target, done), join(legacy, done)).catch(() => {});
      throw error;
    }
    moved.push(entry);
  }
  await removeIfEmpty(legacy);
  await removeIfEmpty(dshRoot);
  return moved;
}
