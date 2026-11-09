import { ModelActions } from "./model-actions.js";
import { SpotEvidenceView } from "../game-preview/evidence.js";
import "../game-preview/evidence.css";
/**
 * CADRE's sandboxed frame around the upstream `pbr-render/client` renderer.
 *
 * The upstream client is appended to this frame at build time and exposes its existing
 * `renderFence` entry through `window.__ModuleLoader__`. Its three.js bundle is appended beside it.
 * Models, sibling textures and HDR environments cannot be fetched by an opaque `srcdoc` origin, so
 * this adapter intercepts only the synthetic URLs it mints and answers them with bytes transferred
 * over CADRE's MessagePort bridge. Everything else is refused.
 */
import { SceneBrowser } from "./scene-browser.js";
import { CadreBridge, randomId } from "@cadre/plugin-frame-runtime";
import {
  MAX_MODEL_RESOURCES,
  MAX_MODEL_TOTAL_BYTES,
  PBR_ASSET,
  PBR_LIST,
  PBR_READ,
  PBR_READ_RESOURCE,
  PBR_RENDERED,
  collectGltfExternalUris,
  gltfJsonOf,
  isViewerRefusal,
  requiredUnsupportedExtensions,
  type PbrEnvironment,
  type ViewerFile,
  type ViewerList,
  type ViewerReadPayload,
  type ViewerRendered,
  type ViewerStrings,
} from "./contract.js";

import { pbrClient, installImageSourceBridge, SYNTHETIC_ROOT } from "./renderer.js";
const CALL_TIMEOUT_MS = 90_000;

const DEFAULT_STRINGS: ViewerStrings = {
  title: "PBR models",
  empty: "No .glb, .gltf or .fbx files in this workspace.",
  refresh: "Refresh",
  loading: "Loading…",
  truncated: "The scan stopped early; some files may be missing.",
  tooLarge: "This model is larger than the viewer will load.",
  unsupported: "This model needs a decoder the viewer does not ship",
};

const STYLE = `
[hidden] { display:none !important; }
.pbr-shell { position:relative; }
.pbr-evidence { position:absolute; right:8px; bottom:8px; z-index:40; max-width:calc(100% - 16px); max-height:85%; overflow:auto; border:1px solid #8885; border-radius:8px; background:Canvas; color:CanvasText; }
.dark .pbr-evidence { background:#1e1e23; color:#f2f2f5; color-scheme:dark; }
.pbr-evidence[open] { top:8px; bottom:auto; width:min(760px,calc(100% - 16px)); }
.pbr-side { width:280px !important; overflow:auto; }
.model-actions { padding:8px; border-top:1px solid #8885; font-size:12px; }
.model-actions input:not([type=checkbox]), .model-actions textarea, .model-actions select { box-sizing:border-box; width:100%; margin:4px 0; padding:6px; color:inherit; background:transparent; border:1px solid #8886; border-radius:5px; font:inherit; }
.model-actions pre { white-space:pre-wrap; overflow-wrap:anywhere; max-height:180px; overflow:auto; }
.model-actions label { display:block; }
.model-actions button { display:block; margin:6px 0; padding:6px 8px; color:inherit; background:transparent; border:1px solid #8886; border-radius:5px; cursor:pointer; font:inherit; }
.model-actions button:disabled { opacity:.45; cursor:default; }
.model-actions textarea { min-height:80px; font-family:monospace; }
.model-actions .blender-editor-card { overflow-wrap:anywhere; }
.model-actions .blender-editor-card > code, .model-actions .blender-editor-card > small { display:block; }
.model-actions :focus-visible { outline:2px solid #4c94eb; outline-offset:1px; }
.library-action-cards { display:grid; grid-template-columns:repeat(auto-fit,minmax(min(100%,220px),1fr)); gap:6px; margin:8px 0; }
.library-action-card { display:flex; align-items:center; gap:6px; padding:6px; border:1px solid #8885; border-radius:6px; min-width:0; }
.library-action-card svg { flex:none; color:inherit; background:#8881; border-radius:4px; }
.library-action-card > div { min-width:0; overflow-wrap:anywhere; }
.library-action-card label { cursor:pointer; }
.pbr-side:has(.scene-assets:not([hidden])) { width:330px!important; }
.scene-actions { display:flex; flex-wrap:wrap; gap:4px; padding:4px; }
.scene-assets { display:flex; flex:1; min-height:0; flex-direction:column; gap:6px; padding:8px; }
.scene-assets input, .scene-assets select, .scene-assets textarea { box-sizing:border-box; width:100%; min-width:0; font:inherit; padding:6px; color:inherit; background:transparent; border:1px solid #8886; border-radius:5px; }
.scene-assets button, .scene-actions button { color:inherit; background:transparent; border:1px solid #8886; border-radius:5px; padding:5px 8px; cursor:pointer; }
.scene-assets button:disabled { opacity:.45; cursor:default; }
.scene-nodes { flex:1; min-height:180px; overflow:auto; }
.scene-node { display:flex; align-items:center; gap:6px; padding:3px 0; cursor:pointer; }
.scene-node input { width:16px; flex-shrink:0; }
.scene-node span { overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.scene-details { font-size:11px; max-height:220px; overflow:auto; overflow-wrap:anywhere; opacity:.8; }
.scene-assets [role=status], .scene-assets small { font-size:11px; overflow-wrap:anywhere; }

.scene-cards { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); grid-auto-rows:max-content; align-content:start; gap:8px; padding:2px; }
.scene-card { border:1px solid #8884; border-radius:8px; overflow:hidden; min-width:0; background:#88808a08; }
.scene-card:has([aria-pressed=true]) { border-color:#4c94eb; box-shadow:inset 0 0 0 1px #4c94eb; }
.scene-assets .scene-thumbnail { width:100%; aspect-ratio:4/3; display:block; padding:0; border:0; border-radius:0; background:#20242c; color:#c9d2df; font-size:11px; }
.scene-thumbnail img { display:block; width:100%; height:100%; object-fit:contain; }
.scene-assets .scene-card-select { width:100%; border:0; border-radius:0; text-align:left; font:inherit; font-weight:600; overflow-wrap:anywhere; padding:6px 8px 2px; }
.scene-card small { display:block; padding:0 8px 7px; opacity:.65; }
.scene-assets button:focus-visible, .scene-assets summary:focus-visible { outline:2px solid #4c94eb; outline-offset:-2px; }
.scene-inspector { border-top:1px solid #8884; padding-top:7px; }
.scene-inspector summary, .scene-note summary { cursor:pointer; padding:3px; }
.scene-inspector > :not(summary) { margin-top:6px; }
.scene-details details button { display:block; width:100%; text-align:left; }
.scene-request { display:flex; flex-direction:column; gap:6px; }
.scene-request textarea { min-height:60px; max-height:150px; resize:vertical; }
.scene-note { font-size:11px; opacity:.75; }
@media(max-width:640px) { .pbr-side {width:220px!important} }
@media(max-width:760px) { .pbr-side:has(.scene-assets:not([hidden])) {width:240px!important} }
@media(max-width:520px) {
  .pbr-shell:has(.scene-assets:not([hidden])) {flex-direction:column;}
  .pbr-side:has(.scene-assets:not([hidden])) {width:100%!important; max-height:50%; flex:0 1 50%; border-bottom:1px solid #8884;}
  .pbr-side:has(.scene-assets:not([hidden])) .pbr-head > span, .scene-assets > strong {display:none;}
  .pbr-side:has(.scene-assets:not([hidden])) .pbr-head {padding:2px 8px;}
  .scene-assets .scene-thumbnail {aspect-ratio:16/9;}
  .scene-cards {grid-template-columns:repeat(2,minmax(0,1fr)); min-height:150px;}
  .pbr-shell:has(.scene-assets:not([hidden])) .pbr-stage {min-height:320px;}
}


:root { color-scheme: light dark; }
html, body, #root { margin: 0; width: 100%; height: 100%; overflow: hidden; }
.pbr-shell { display:flex; width:100%; height:100%; color:#1d1d1f; background:#f5f5f7;
  font:13px/1.4 system-ui,-apple-system,"Segoe UI",sans-serif; user-select:none; }
.pbr-shell.dark { color:#f2f2f5; background:#16161a; }
.pbr-side { width:200px; flex:none; display:flex; flex-direction:column; min-width:0;
  border-right:1px solid rgba(0,0,0,.12); background:#fbfbfc; }
.dark .pbr-side { border-color:rgba(255,255,255,.12); background:#1e1e23; }
.pbr-head { display:flex; align-items:center; justify-content:space-between; padding:8px 10px; font-weight:600; }
.pbr-head button { font:inherit; padding:3px 9px; border-radius:6px; border:1px solid rgba(0,0,0,.18);
  background:transparent; color:inherit; cursor:pointer; }
.dark .pbr-head button { border-color:rgba(255,255,255,.22); }
.pbr-list { flex:1; overflow:auto; margin:0; padding:0 6px 8px; list-style:none; }
.pbr-list li { padding:5px 8px; border-radius:6px; cursor:pointer; overflow-wrap:anywhere; }
.pbr-list li:hover { background:rgba(0,0,0,.06); }
.dark .pbr-list li:hover { background:rgba(255,255,255,.08); }
.pbr-list li[aria-selected="true"] { background:#2368c4; color:#fff; }
.pbr-list .kind { float:right; margin-left:6px; font-size:10px; opacity:.7; text-transform:uppercase; }
.pbr-note { padding:8px 12px; opacity:.72; }
.pbr-stage { position:relative; flex:1; min-width:0; min-height:240px; overflow:hidden; }
.pbr-stage .pbr-render-modes button, .pbr-stage .pbr-render-envs button { padding:3px 5px !important; }
.pbr-stage .pbr-render-envs { top:auto !important; bottom:30px; max-width:calc(100% - 16px) !important; gap:2px !important; }
.pbr-stage .pbr-render-envs > span { display:none; }
.pbr-status { position:absolute; left:12px; bottom:12px; z-index:20; max-width:calc(100% - 24px);
  padding:6px 10px; border-radius:8px; background:rgba(255,255,255,.92); color:#1d1d1f;
  box-shadow:0 2px 8px rgba(0,0,0,.15); overflow-wrap:anywhere; }
.dark .pbr-status { background:rgba(40,40,46,.94); color:#f2f2f5; }
.pbr-status.error { color:#b8323d; }
.dark .pbr-status.error { color:#ff7b86; }
`;

function isReadPayload(value: unknown): value is ViewerReadPayload {
  return typeof value === "object" && value !== null && (value as { bytes?: unknown }).bytes instanceof ArrayBuffer;
}

function response(bytes: Uint8Array, contentType: string): Response {
  return new Response(bytes.slice().buffer, { status: 200, headers: { "content-type": contentType } });
}

function contentType(path: string): string {
  const lower = path.toLowerCase();
  if (lower.endsWith(".gltf")) return "model/gltf+json";
  if (lower.endsWith(".glb")) return "model/gltf-binary";
  if (lower.endsWith(".hdr")) return "image/vnd.radiance";
  if (lower.endsWith(".png")) return "image/png";
  if (lower.endsWith(".jpg") || lower.endsWith(".jpeg")) return "image/jpeg";
  if (lower.endsWith(".webp")) return "image/webp";
  if (lower.endsWith(".avif")) return "image/avif";
  if (lower.endsWith(".ktx2")) return "image/ktx2";
  return "application/octet-stream";
}

type ActiveModel = {
  token: string;
  file: ViewerFile;
  modelPath: string;
  modelBytes: Uint8Array;
  resources: Map<string, string>;
  cache: Map<string, Uint8Array>;
  totalBytes: number;
  preview?: boolean;
};

export class Viewer {
  private readonly evidence: SpotEvidenceView;
  private evidenceAvailable = false;
  private readonly sceneBrowser: SceneBrowser;
  private readonly modelActions: ModelActions;
  private readonly bridge = new CadreBridge({ label: "3d-previewer", callTimeoutMs: CALL_TIMEOUT_MS });
  private readonly root: HTMLDivElement;
  private readonly list: HTMLUListElement;
  private readonly note: HTMLDivElement;
  private readonly refresh: HTMLButtonElement;
  private readonly stage: HTMLElement;
  private readonly status: HTMLDivElement;
  private readonly title: HTMLSpanElement;
  private readonly nativeFetch = globalThis.fetch.bind(globalThis);
  private readonly installedFetch: typeof fetch;
  private readonly restoreImageSource: () => void;
  private strings = DEFAULT_STRINGS;
  private files: ViewerFile[] = [];
  private selected?: ViewerFile;
  private active?: ActiveModel;
  private readonly frames = new Map<string, { model: ActiveModel; element: HTMLElement; current: () => boolean }>();
  private readonly assets = new Map<PbrEnvironment, Uint8Array>();
  private loadCounter = 0;
  private reloadCounter = 0;
  private disposed = false;

  constructor(host: HTMLElement) {
    const style = document.createElement("style");
    style.textContent = STYLE;
    document.head.appendChild(style);
    this.installedFetch = (input, init) => this.fetch(input, init);
    globalThis.fetch = this.installedFetch;
    this.restoreImageSource = installImageSourceBridge(this.installedFetch);

    this.root = document.createElement("div");
    this.root.className = "pbr-shell";
    this.root.dataset.testid = "3d-previewer";
    const side = document.createElement("aside");
    side.className = "pbr-side";
    const head = document.createElement("div");
    head.className = "pbr-head";
    this.title = document.createElement("span");
    this.refresh = document.createElement("button");
    this.refresh.type = "button";
    this.refresh.addEventListener("click", () => { void (this.sceneBrowser.host.hidden ? this.reload() : this.sceneBrowser.reload()); });
    const catalogue = document.createElement("button"); catalogue.type = "button"; catalogue.textContent = "Game Assets";
    catalogue.addEventListener("click", () => { void this.bridge.call("host.catalogue.open", {target:"catalogue"}).catch(error => { this.note.hidden = false; this.note.textContent = error instanceof Error ? error.message : "Game Assets could not open."; }); });
    head.append(this.title, this.refresh, catalogue);
    this.list = document.createElement("ul");
    this.list.className = "pbr-list";
    this.list.setAttribute("role", "listbox");
    this.note = document.createElement("div");
    this.note.className = "pbr-note";
    this.note.hidden = true;
    this.modelActions = new ModelActions(this.bridge, (path, current) => this.reload(path, current), (bytes, current) => this.preview(bytes, current));
    side.append(head, this.list, this.note, this.modelActions.recoveryHost, this.modelActions.host);

    this.stage = document.createElement("main");
    this.stage.className = "pbr-stage";
    this.status = document.createElement("div");
    this.status.className = "pbr-status";
    this.status.hidden = true;
    this.stage.append(this.status);
    this.sceneBrowser = new SceneBrowser(this.bridge, this.stage, file => this.select(file), () => { this.loadCounter++; this.active = undefined; this.clearStage(); });
    const modes = document.createElement("div"); modes.className = "scene-actions";
    const models = document.createElement("button"); models.textContent = "模型文件";
    const scenes = document.createElement("button"); scenes.textContent = "Godot 场景";
    models.addEventListener("click", () => { this.loadCounter++; this.clearStage(); this.sceneBrowser.deactivate(); this.list.hidden = false; void this.reload(); });
    scenes.addEventListener("click", () => { this.reloadCounter++; this.refresh.disabled = false; this.modelActions.deactivate(); this.loadCounter++; this.clearStage(); this.list.hidden = true; void this.sceneBrowser.activate(); });
    modes.append(models, scenes); side.insertBefore(modes, this.list); side.append(this.sceneBrowser.host);
    this.root.append(side, this.stage);
    const evidencePanel = document.createElement("details"); evidencePanel.className = "pbr-evidence";
    const summary = document.createElement("summary"); summary.textContent = "Spot comments and saved evidence"; summary.style.padding = "10px";
    const evidenceHost = document.createElement("div"); evidenceHost.style.padding = "0 10px 10px"; evidencePanel.append(summary, evidenceHost);
    this.evidence = new SpotEvidenceView(evidenceHost, { call: async (method, params) => {
      if (method === "evidence.capture" || method === "evidence.comment") return this.captureEvidence();
      return this.bridge.call(method, params);
    } }, "model-view");
    this.evidence.setAvailable(false, false); this.root.append(evidencePanel);
    host.append(this.root);
    this.applyStrings();
  }

  async start(): Promise<void> {
    await this.bridge.connect();
    if (!this.disposed) {
      const capabilities = await this.bridge.call("scene.capabilities") as { canWrite?: boolean };
      this.evidenceAvailable = capabilities.canWrite === true;
      this.evidence.setAvailable(this.evidenceAvailable, false);
      await this.reload();
    }
  }

  dispose(): void {
    this.modelActions.dispose();
    this.disposed = true;
    this.reloadCounter++;
    this.evidence.dispose(); this.disposed = true;
    this.loadCounter += 1;
    this.clearStage();
    this.sceneBrowser.deactivate();
    this.bridge.dispose();
    this.restoreImageSource();
    if (globalThis.fetch === this.installedFetch) globalThis.fetch = this.nativeFetch;
  }

  private async reload(preferred?: string, current: () => boolean = () => true): Promise<void> {
    const ticket = ++this.reloadCounter;
    const valid = () => !this.disposed && ticket === this.reloadCounter && current() && this.sceneBrowser.host.hidden;
    this.refresh.disabled = true;
    try {
      const answer = await this.bridge.call(PBR_LIST);
      if (!valid()) return;
      if (isViewerRefusal(answer)) throw new Error(answer.error);
      const list = answer as ViewerList;
      this.strings = { ...DEFAULT_STRINGS, ...list.strings };
      this.root.classList.toggle("dark", list.dark === true);
      this.files = Array.isArray(list.files) ? list.files : [];
      this.applyStrings();
      this.renderList();
      this.note.hidden = !(list.truncated || this.files.length === 0);
      this.note.textContent = this.files.length === 0 ? this.strings.empty : this.strings.truncated;
      this.root.dataset.pbrFiles = String(this.files.length);
      const next = (preferred ? this.files.find(file => file.relative === preferred) : this.selected && this.files.find((file) => file.relative === this.selected!.relative)) || this.files[0];
      if (next) await this.select(next, true);
      else { this.loadCounter++; this.selected = undefined; this.modelActions.deactivate(); this.clearStage(); }
    } catch (error) {
      if (valid()) this.fail(error);
    } finally {
      if (ticket === this.reloadCounter) this.refresh.disabled = false;
    }
  }

  private renderList(): void {
    this.list.replaceChildren();
    for (const file of this.files) {
      const item = document.createElement("li");
      item.setAttribute("role", "option");
      item.setAttribute("aria-selected", String(this.selected?.relative === file.relative));
      item.dataset.path = file.relative;
      const kind = document.createElement("span");
      kind.className = "kind";
      kind.textContent = file.kind;
      item.append(document.createTextNode(file.relative), kind);
      item.addEventListener("click", () => { void this.select(file); });
      this.list.append(item);
    }
  }

  private markSelected(): void {
    for (const item of this.list.children) {
      item.setAttribute("aria-selected", String((item as HTMLElement).dataset.path === this.selected?.relative));
    }
  }

  private async select(file: ViewerFile, fromReload = false): Promise<boolean> {
    if (!fromReload) { this.reloadCounter++; this.refresh.disabled = false; }
    if (this.sceneBrowser.host.hidden) void this.modelActions.select(file.relative);
    else this.modelActions.deactivate();
    this.selected = file;
    this.markSelected();
    const ticket = ++this.loadCounter;
    delete this.root.dataset.pbrModel;
    delete this.root.dataset.pbrError;
    this.clearStage();
    if (file.kind === "fbx") {
      // FBXLoader expands geometry synchronously. The explicit bounded worker owns that parse.
      this.showStatus("Choose Convert and preview FBX to inspect this model safely.", false);
      this.root.dataset.pbrReady = "1";
      return true;
    }
    this.showStatus(`${this.strings.loading} ${file.relative}`, false);
    try {
      const answer = await this.bridge.call(PBR_READ, { path: file.relative });
      if (isViewerRefusal(answer)) throw new Error(answer.error);
      if (!isReadPayload(answer)) throw new Error("the host answered a model read with no bytes");
      if (this.disposed || ticket !== this.loadCounter) return false;
      const modelBytes = new Uint8Array(answer.bytes);
      const token = randomId();
      const name = file.relative.split("/").at(-1) ?? `model.${file.kind}`;
      const modelPath = `${SYNTHETIC_ROOT}${token}/${encodeURIComponent(name)}`;
      const resources = new Map<string, string>();
      {
        const document = gltfJsonOf(modelBytes);
        const unsupported = requiredUnsupportedExtensions(document);
        if (unsupported.length > 0) throw new Error(`${this.strings.unsupported}: ${unsupported.join(", ")}`);
        const uris = collectGltfExternalUris(document);
        if (uris.length > MAX_MODEL_RESOURCES) throw new Error(`this model references too many files (${uris.length})`);
        for (const uri of uris) resources.set(new URL(uri, `https://cadre.invalid${modelPath}`).pathname, uri);
      }
      const model = { token, file, modelPath, modelBytes, resources, cache: new Map(), totalBytes: modelBytes.byteLength };
      if (!await this.renderModel(model, () => !this.disposed && ticket === this.loadCounter)) return false;
      this.status.hidden = true;
      this.root.dataset.pbrReady = "1";
      this.root.dataset.pbrModel = file.relative;
      this.evidence.setAvailable(this.evidenceAvailable, true);
      this.report({ model: file.relative, ok: true });
      return true;
    } catch (error) {
      if (this.disposed || ticket !== this.loadCounter) return false;
      this.clearStage();
      this.fail(error);
      this.report({ model: file.relative, ok: false, error: error instanceof Error ? error.message : String(error) });
      return false;
    }
  }

  /** Preview bytes never become workspace paths or external-resource read capabilities. */
  private async preview(bytes: Uint8Array, current: () => boolean): Promise<void> {
    const file = this.selected;
    if (!file || !current() || this.disposed || !this.sceneBrowser.host.hidden) return;
    const document = gltfJsonOf(bytes);
    const unsupported = requiredUnsupportedExtensions(document);
    if (unsupported.length || collectGltfExternalUris(document).length) throw new Error("The action preview must be a self-contained supported GLB.");
    const ticket = ++this.loadCounter;
    const token = randomId();
    const model: ActiveModel = { token, file, modelPath: `${SYNTHETIC_ROOT}${token}/preview.glb`, modelBytes: bytes,
      resources: new Map(), cache: new Map(), totalBytes: bytes.byteLength, preview: true };
    const valid = () => !this.disposed && ticket === this.loadCounter && current() && this.sceneBrowser.host.hidden;
    if (await this.renderModel(model, valid)) {
      this.root.dataset.pbrPreview = "1";
      this.showStatus("Action preview only · original game asset unchanged", false);
    }
  }

  /** Each asynchronous renderer owns a container; a late load cannot overwrite a newer view. */
  private async renderModel(model: ActiveModel, current: () => boolean): Promise<boolean> {
    const element = document.createElement("div");
    Object.assign(element.style, { position: "absolute", inset: "0", visibility: "hidden" });
    this.frames.set(model.token, { model, element, current });
    this.stage.append(element);
    let committed = false;
    element.addEventListener("pbr-object-select", event => {
      if (committed && this.active === model && current()) this.stage.dispatchEvent(new CustomEvent("pbr-object-select", { detail: (event as CustomEvent).detail }));
    });
    try {
      const client = await pbrClient;
      if (!current()) return false;
      await client.renderFence(element, { model: model.modelPath, env: "studio", locale: "zh-CN", exposure: 1,
        label: `${model.file.relative}${model.preview ? " · action preview" : ""}` });
      if (!current()) return false;
      if (!element.querySelector("canvas")) throw new Error("PBRRender could not draw this model");
      for (const [token, frame] of this.frames) {
        if (token === model.token) continue;
        frame.element._pbrCleanup?.(); frame.element.remove(); this.frames.delete(token);
      }
      this.active = model;
      this.stage._pbrSelect = (paths, isolate) => { if (this.active === model && current()) element._pbrSelect?.(paths, isolate); };
      this.stage._pbrThumbnail = paths => this.active === model && current() ? element._pbrThumbnail?.(paths) ?? "" : "";
      element.style.visibility = "visible";
      delete this.root.dataset.pbrPreview;
      committed = true;
      return true;
    } finally {
      if (!committed) { element._pbrCleanup?.(); element.remove(); this.frames.delete(model.token); }
    }
  }

  private clearStage(): void {
    this.evidence?.reset();
    for (const frame of this.frames.values()) { frame.element._pbrCleanup?.(); frame.element.remove(); }
    this.frames.clear();
    this.active = undefined;
    delete this.stage._pbrSelect;
    delete this.stage._pbrThumbnail;
    this.stage._pbrCleanup?.();
    this.stage._pbrCleanup = undefined;
    this.stage.replaceChildren(this.status);
    this.status.hidden = true;
    delete this.root.dataset.pbrModel;
    delete this.root.dataset.pbrReady;
    delete this.root.dataset.pbrPreview;
  }

  private async captureEvidence(): Promise<unknown> {
    const active = this.active, ticket = this.loadCounter, canvas = this.stage.querySelector("canvas");
    if (!active || !canvas || !canvas.width || !canvas.height || !this.evidenceAvailable) throw new Error("Load a writable model view first.");
    const scale = Math.min(1, 2048 / canvas.width, 2048 / canvas.height), still = document.createElement("canvas");
    still.width = Math.max(1, Math.floor(canvas.width * scale)); still.height = Math.max(1, Math.floor(canvas.height * scale));
    const context = still.getContext("2d"); if (!context) throw new Error("Model view capture is unavailable.");
    await new Promise<void>(resolve => requestAnimationFrame(() => { context.drawImage(canvas, 0, 0, still.width, still.height); resolve(); }));
    const blob = await new Promise<Blob>((resolve, reject) => still.toBlob(value => value ? resolve(value) : reject(new Error("Model view capture failed")), "image/png"));
    if (this.disposed || active !== this.active || ticket !== this.loadCounter) throw new Error("The selected model changed during capture.");
    if (blob.size > 4 * 1024 * 1024) throw new Error("This model view is too large to retain; reduce the viewport size.");
    const settings = JSON.stringify({ association: "viewer-supplied-unverified", camera: "Displayed orbit view; camera parameters unavailable",
      controls: Array.from(this.stage.querySelectorAll("button[aria-pressed=true],select,input")).map(element => ({ label: element.getAttribute("title") ?? element.getAttribute("aria-label") ?? element.textContent, value: (element as HTMLInputElement).value })),
      resolution: [still.width, still.height] });
    return this.bridge.callBinary("evidence.model", new Uint8Array(await blob.arrayBuffer()), { model: active.file.relative, settings });
  }

  private async fetch(input: RequestInfo | URL, init?: RequestInit): Promise<Response> {
    const raw = input instanceof Request ? input.url : String(input);
    const url = new URL(raw, raw.startsWith("/") ? "https://cadre.invalid" : location.href);
    if (url.protocol === "blob:" || url.protocol === "data:") return this.nativeFetch(input, init);
    const env = /^\/plugins\/pbr-render\/assets\/env\/(studio|sunset|outdoor|sunrise|night)\.hdr$/.exec(url.pathname)?.[1] as PbrEnvironment | undefined;
    if (env) {
      let bytes = this.assets.get(env);
      if (!bytes) {
        const answer = await this.bridge.call(PBR_ASSET, { name: env });
        if (!isReadPayload(answer)) throw new Error(`PBRRender could not load the ${env} environment`);
        bytes = new Uint8Array(answer.bytes);
        this.assets.set(env, bytes);
      }
      return response(bytes, "image/vnd.radiance");
    }
    const token = url.pathname.startsWith(SYNTHETIC_ROOT) ? url.pathname.slice(SYNTHETIC_ROOT.length).split("/")[0] : "";
    const frame = this.frames.get(token);
    const active = frame?.model;
    if (!active || !frame?.current()) {
      throw new TypeError(`PBRRender refused fetch outside its byte bridge: ${url.pathname}`);
    }
    if (url.pathname === active.modelPath) return response(active.modelBytes, contentType(active.file.relative));
    if (active.preview) throw new TypeError("Action previews cannot read workspace resources.");
    const prefix = `${SYNTHETIC_ROOT}${active.token}/`;
    const uri = active.resources.get(url.pathname) ?? decodeURIComponent(url.pathname.slice(prefix.length));
    let bytes = active.cache.get(uri);
    if (!bytes) {
      const answer = await this.bridge.call(PBR_READ_RESOURCE, { model: active.file.relative, uri });
      if (isViewerRefusal(answer)) throw new Error(answer.error);
      if (!isReadPayload(answer)) throw new Error("the host answered a resource read with no bytes");
      bytes = new Uint8Array(answer.bytes);
      active.totalBytes += bytes.byteLength;
      if (active.totalBytes > MAX_MODEL_TOTAL_BYTES) throw new Error(this.strings.tooLarge);
      active.cache.set(uri, bytes);
      this.root.dataset.pbrResources = String(active.cache.size);
    }
    return response(bytes, contentType(uri));
  }

  private applyStrings(): void {
    this.title.textContent = this.strings.title;
    this.refresh.textContent = this.strings.refresh;
  }

  private showStatus(text: string, error: boolean): void {
    this.status.textContent = text;
    this.status.classList.toggle("error", error);
    this.status.hidden = false;
  }

  private fail(error: unknown): void {
    const message = error instanceof Error ? error.message : String(error);
    this.root.dataset.pbrError = message;
    this.showStatus(message, true);
  }

  private report(report: ViewerRendered): void {
    void this.bridge.call(PBR_RENDERED, report).catch(() => undefined);
  }
}

/** Mount the upstream PBR viewer and its CADRE byte bridge. */
export function mountThreeDPreviewer(root: HTMLElement): () => void {
  const viewer = new Viewer(root);
  void viewer.start();
  return () => viewer.dispose();
}
