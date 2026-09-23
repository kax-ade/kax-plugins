/**
 * What the 3d-previewer frame and its host agree on: the plugin's ids, the bridge methods, the
 * limits both sides enforce, the payload shapes, and the pure glTF helpers both sides use to find a
 * model's external resources. Nothing here touches the DOM or the filesystem, so the client's tests
 * import it directly.
 *
 * The frame runs at an opaque origin and can fetch nothing, so every byte it renders arrives over
 * the bridge as a transferred `ArrayBuffer`. A model is read by its own path (`pbr.read`); a
 * model's external buffer or image is read by *the model that references it* plus the `uri` as
 * written in that model (`pbr.readResource`). glTF resources must be named by the document; FBX
 * resources are limited to allowed sibling texture files because FBX has no cheap manifest pass.
 *
 * Paths cross the bridge **relative to the workspace root**, forward-slashed: the frame never
 * learns where the workspace is, and the host joins and fences every path it is handed.
 *
 * A refusal the reader should see (`tooLarge`, `noWorkspace`, `unreadable`) travels as a
 * {@link ViewerRefusal} result, not as a thrown error: the bridge collapses a handler's throw to
 * one generic string on purpose, so a message meant for a person has to be an ordinary answer.
 */

export const THREE_D_PREVIEWER_PLUGIN_ID = "cadre.3d-previewer";
export const THREE_D_PREVIEWER_EDITOR_CONTRIBUTION = "cadre.3d-previewer.editor";

/** Scan the session's workspace for models. Answers a {@link ViewerList} or a refusal. */
export const PBR_LIST = "pbr.list";
/** The bytes of one model. Params {@link ViewerReadParams}; answers a {@link ViewerReadPayload} or a refusal. */
export const PBR_READ = "pbr.read";
/**
 * The bytes of one resource a model references. Params {@link ViewerReadResourceParams}; answers a
 * {@link ViewerReadPayload} or a refusal.
 */
export const PBR_READ_RESOURCE = "pbr.readResource";
/** One bundled HDR environment. Params {@link PbrAssetParams}; answers binary bytes. */
export const PBR_ASSET = "pbr.asset";
/**
 * The frame's report that it finished drawing (or failed to draw) a model. Params
 * {@link ViewerRendered}; answers `true`. The frame's document is at an opaque origin, so this is
 * the only way the page learns that a model is on screen -- the scenario harness waits on it.
 */
export const PBR_RENDERED = "pbr.rendered";

/** How deep under the workspace root the scan descends; the root's own children are depth 1. */
export const SCAN_MAX_DEPTH = 6;
/** How many directory entries the scan looks at before it stops and says so (`truncated`). */
export const SCAN_MAX_ENTRIES = 5000;
/** How many models one `pbr.list` answer carries at most; the byte budget below may cut sooner. */
export const LIST_MAX_FILES = 300;
/**
 * The most JSON one `pbr.list` answer may weigh. The bridge refuses a result over 64 KiB with its
 * generic failure, so the list is trimmed to this before it is posted, and says so (`truncated`).
 */
export const LIST_JSON_BUDGET_BYTES = 48 * 1024;
/** Directories the scan never enters (compared case-insensitively), beside any whose name starts with a dot. */
export const SCAN_SKIP_DIRS: ReadonlySet<string> = new Set(["node_modules", ".git", "target", "dist", "build", ".cadre"]);

/**
 * The largest file the host hands over. Equal to the bridge's own binary ceiling
 * (`PLUGIN_BRIDGE_MAX_BLOB_BYTES`), which the host's test asserts, so a model the bridge would
 * refuse is refused before it is read rather than after.
 */
export const MAX_MODEL_BYTES = 32 * 1024 * 1024;
/** How many external resources one model may reference before both sides refuse it. */
export const MAX_MODEL_RESOURCES = 64;
/** How many bytes one model and all its resources may add up to before the frame stops loading it. */
export const MAX_MODEL_TOTAL_BYTES = 128 * 1024 * 1024;

/** A model's external resources the host will read for the frame, by extension. */
export const SIBLING_EXTENSIONS: readonly string[] = [
  ".bin", ".ktx2", ".png", ".jpg", ".jpeg", ".webp", ".avif",
];
/** FBXLoader asks only for images beside an FBX; unlike glTF it has no external binary buffers. */
export const FBX_TEXTURE_EXTENSIONS: readonly string[] = [
  ".png", ".jpg", ".jpeg", ".webp", ".avif",
];

export const PBR_ENVIRONMENTS = ["studio", "sunset", "outdoor", "sunrise", "night"] as const;
export type PbrEnvironment = typeof PBR_ENVIRONMENTS[number];

/** glTF extensions whose decoders need a fetchable wasm or worker, which this frame has no way to load. */
export const UNSUPPORTED_GLTF_EXTENSIONS: readonly string[] = [
  "KHR_draco_mesh_compression",
  "KHR_texture_basisu",
  "EXT_meshopt_compression",
];

export type ModelKind = "glb" | "gltf" | "fbx";

export interface ViewerFile {
  /** Forward-slash path under the workspace root: what the sidebar shows and what `pbr.read` takes. */
  relative: string;
  kind: ModelKind;
  size?: number;
}

/** The host's own catalogue, so the frame speaks the reader's language without an i18n bundle of its own. */
export interface ViewerStrings {
  title: string;
  empty: string;
  refresh: string;
  loading: string;
  truncated: string;
  tooLarge: string;
  unsupported: string;
}

/** A refusal meant for the reader, as an ordinary result. */
export interface ViewerRefusal {
  error: string;
}

export function isViewerRefusal(value: unknown): value is ViewerRefusal {
  return typeof value === "object" && value !== null && typeof (value as { error?: unknown }).error === "string";
}

export interface ViewerList {
  files: ViewerFile[];
  truncated: boolean;
  dark: boolean;
  strings: ViewerStrings;
}

export interface ViewerReadParams {
  /** Relative to the workspace root, as {@link ViewerFile.relative}. */
  path: string;
}

export interface ViewerReadResourceParams {
  /** The model that references the resource, as {@link ViewerFile.relative}. */
  model: string;
  /** The `uri` exactly as the model's document writes it. */
  uri: string;
}

export interface PbrAssetParams {
  name: PbrEnvironment;
}

/** What the frame receives for a read: the bridge's binary payload plus the host's metadata. */
export interface ViewerReadPayload {
  bytes: ArrayBuffer;
  /** The relative path that was read, echoed. */
  path: string;
  size: number;
}

export interface ViewerRendered {
  model: string;
  ok: boolean;
  error?: string;
}

const GLB_MAGIC = 0x46546c67;
const GLB_CHUNK_JSON = 0x4e4f534a;

function extensionOf(name: string): string {
  const slash = Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\"));
  const base = slash === -1 ? name : name.slice(slash + 1);
  const dot = base.lastIndexOf(".");
  return dot <= 0 ? "" : base.slice(dot).toLowerCase();
}

/** Which kind of model this path names, by extension, case-insensitively; `undefined` for anything else. */
export function isModelPath(name: string): ModelKind | undefined {
  switch (extensionOf(name)) {
    case ".glb": return "glb";
    case ".gltf": return "gltf";
    case ".fbx": return "fbx";
    default: return undefined;
  }
}

/** Is this a file a model may point at and the host will read on its behalf? */
export function isSiblingPath(name: string): boolean {
  return SIBLING_EXTENSIONS.includes(extensionOf(name));
}

/** Is this a texture FBXLoader may ask for after its model was read? */
export function isFbxTexturePath(name: string): boolean {
  return FBX_TEXTURE_EXTENSIONS.includes(extensionOf(name));
}

/** Is this a directory the scan stays out of? Case-insensitive, and any dot-directory. */
export function isSkippedDirectory(name: string): boolean {
  return name.startsWith(".") || SCAN_SKIP_DIRS.has(name.toLowerCase());
}

function viewOf(bytes: ArrayBuffer | Uint8Array): { array: Uint8Array; view: DataView } {
  const array = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  return { array, view: new DataView(array.buffer, array.byteOffset, array.byteLength) };
}

/** Is this buffer a GLB container rather than a `.gltf` text document? */
export function isGlb(bytes: ArrayBuffer | Uint8Array): boolean {
  const { view } = viewOf(bytes);
  return view.byteLength >= 20 && view.getUint32(0, true) === GLB_MAGIC;
}

/**
 * The glTF document inside a model's bytes: the first chunk of a GLB, or the whole of a `.gltf`.
 * Throws for a container whose first chunk is not JSON, or for text that is not JSON -- both sides
 * treat that as "not a model".
 */
export function gltfJsonOf(bytes: ArrayBuffer | Uint8Array): unknown {
  const { array, view } = viewOf(bytes);
  if (isGlb(array)) {
    const length = view.getUint32(12, true);
    if (view.getUint32(16, true) !== GLB_CHUNK_JSON || 20 + length > array.byteLength) {
      throw new Error("the GLB's first chunk is not its JSON");
    }
    return JSON.parse(new TextDecoder().decode(array.subarray(20, 20 + length)));
  }
  return JSON.parse(new TextDecoder().decode(array));
}

/**
 * Where a model's relative `uri` lives beside it, as a workspace-relative path like `modelPath`
 * itself, or `undefined` for a URI the frame must not ask for: one with a scheme (`http:`, `data:`,
 * `C:`), an absolute path, or one that walks above the model's own directory (`..` is refused
 * outright, even where it would have normalised back inside: a model that needs it is rarer than
 * one probing the fence). Percent-encoding is decoded, as the glTF spec has it; a malformed escape
 * is refused rather than passed through.
 */
export function resolveGltfSibling(modelPath: string, uri: string): string | undefined {
  if (typeof uri !== "string" || uri.length === 0) return undefined;
  const suffix = uri.search(/[?#]/);
  const pathname = suffix === -1 ? uri : uri.slice(0, suffix);
  if (pathname.length === 0) return undefined;
  let decoded: string;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return undefined;
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(decoded) || decoded.startsWith("/") || decoded.startsWith("\\")) return undefined;
  const segments: string[] = [];
  for (const segment of decoded.split(/[\\/]/)) {
    if (segment === "" || segment === ".") continue;
    if (segment === "..") return undefined;
    segments.push(segment);
  }
  if (segments.length === 0) return undefined;
  const slash = Math.max(modelPath.lastIndexOf("/"), modelPath.lastIndexOf("\\"));
  const dir = slash === -1 ? "" : modelPath.slice(0, slash);
  return dir.length === 0 ? segments.join("/") : `${dir}/${segments.join("/")}`;
}

/** True when an unknown value names one of the five bundled HDR environments. */
export function isPbrEnvironment(value: unknown): value is PbrEnvironment {
  return typeof value === "string" && (PBR_ENVIRONMENTS as readonly string[]).includes(value);
}

interface GltfDocument {
  buffers?: { uri?: unknown }[];
  images?: { uri?: unknown }[];
  extensionsRequired?: unknown;
}

/** The `uri`s a glTF document points at outside itself: buffers and images that are not `data:`, once each. */
export function collectGltfExternalUris(json: unknown): string[] {
  if (typeof json !== "object" || json === null) return [];
  const document = json as GltfDocument;
  const seen = new Set<string>();
  for (const list of [document.buffers, document.images]) {
    if (!Array.isArray(list)) continue;
    for (const entry of list) {
      const uri = (entry as { uri?: unknown } | null)?.uri;
      if (typeof uri !== "string" || uri.length === 0 || uri.startsWith("data:")) continue;
      seen.add(uri);
    }
  }
  return [...seen];
}

/** The extensions a glTF document requires that this frame cannot decode. */
export function requiredUnsupportedExtensions(json: unknown): string[] {
  if (typeof json !== "object" || json === null) return [];
  const required = (json as GltfDocument).extensionsRequired;
  if (!Array.isArray(required)) return [];
  return required.filter((name): name is string => typeof name === "string" && UNSUPPORTED_GLTF_EXTENSIONS.includes(name));
}
