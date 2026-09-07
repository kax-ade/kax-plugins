import type { AssetCategory, SceneGroup, SceneNode, SceneRef } from "./scene-contract.js";

export interface SceneAsset { id: string; name: string; paths: string[]; category: AssetCategory; parts: number; stale: boolean; search: string }
export const includesPath = (parent: string, path: string): boolean => parent === "." || path === parent || path.startsWith(parent + "/");
export const isHistoryScene = (ref: SceneRef): boolean => /(^|\/)(evidence|backup|backups|tests?|fixtures)(\/|$)/i.test(ref.path.replace(/^res:\/\//, ""));

export function assetCategory(name: string): AssetCategory {
  if (/tree|canopy|trunk|fern|grass|meadow|flower|leaves|reeds|lily|树|植|草|花|苔|枝/i.test(name)) return "vegetation";
  if (/chest|pot|puzzle|plate|shrine|lantern|宝箱|陶罐|机关|灯|祭坛/i.test(name)) return "props";
  if (/gate|temple|wall|column|carving|rubble|建筑|神殿|门|柱|墙/i.test(name)) return "architecture";
  if (/ground|water|shore|rock|path|limestone|地面|地形|水|岩|路/i.test(name)) return "terrain";
  return "unorganized";
}

/** Saved groups define ownership; unnamed siblings cannot establish a whole object. */
export function sceneAssets(nodes: SceneNode[], groups: SceneGroup[], fingerprint: string): SceneAsset[] {
  const assets: SceneAsset[] = [];
  const owned: string[] = [];
  const add = (id: string, name: string, paths: string[], category: AssetCategory, stale = false) => {
    const parts = nodes.filter(n => paths.some(p => includesPath(p, n.path)));
    const roots = parts.filter(n => paths.includes(n.path) && !paths.some(p => p !== n.path && includesPath(p, n.path)));
    assets.push({ id, name, paths, category, stale,
      parts: roots.reduce((sum, n) => sum + n.meshes, 0),
      search: [name, ...parts.flatMap(n => [n.name, n.path, n.type, n.meshKind ?? "", ...n.materials])].join(" ").toLocaleLowerCase() });
    if (!stale) owned.push(...paths);
  };
  for (const group of groups) add("group:" + group.name, group.name, group.nodes, group.category ?? assetCategory(group.name),
    group.fingerprint !== fingerprint || group.nodes.some(p => !nodes.some(n => n.path === p)));
  for (const node of [...nodes].sort((a, b) => a.path.split("/").length - b.path.split("/").length)) {
    if (node.path === "." || !node.visible || owned.some(p => includesPath(p, node.path))) continue;
    // Do not offer a parent which would silently re-include another asset's children.
    if (owned.some(p => includesPath(node.path, p))) continue;
    const anonymous = node.path.split("/").at(-1)!.startsWith("@");
    const name = anonymous ? (node.meshKind ?? node.type) + " · " + node.path.split("/").at(-1) : node.name;
    add("node:" + node.path, name, [node.path], anonymous ? "unorganized" : assetCategory(node.name));
  }
  return assets;
}
