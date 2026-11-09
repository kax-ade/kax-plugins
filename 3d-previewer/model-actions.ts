import { motionPoseFigure, validMotionPose, type MotionPose } from "./action-pose.js";
import type { FbxSnapshot } from "./fbx-converter.js";

type Bridge = { call(method: string, params?: unknown): Promise<unknown>; callBinary?(method:string,bytes:Uint8Array,params?:unknown):Promise<unknown> };
type FbxConvert = (snapshot:FbxSnapshot,bytes:ArrayBuffer,signal:AbortSignal)=>Promise<Uint8Array>;
const convertFbx: FbxConvert = async (...args) => (await import("./fbx-converter.js")).convertFbx(...args);
type BlenderReceipt = { id: string; status: string; createdAt: number; expiresAt: number; sourcePath: string; sourceVersion: string; gameId: string; options: { operation: string }; size: number; sha256: string; report: unknown; importedPath?: string; importedIntegrity?: string };
type BlenderStoredReceipt = { id: string; createdAt: number; status: string };
type Bone = { index: number; name: string };
type Library = {
  version: string; total: number; matched: number; next: number | null; targetVersion: string;
  bones: Bone[]; suggestedMapping: Record<string, number>; suggestedRootMotionScale: number;
  actions: { id: string; name: string; seconds: number; loop: boolean; pose?: MotionPose }[];
};
type Info = {
  gameId: string; path: string; version: string; bones: Bone[];
  clips: { index: number; name: string; channels: number }[];
  thingsVersion: string | null;
  things: { id: string; name: string; file: string | null; final: boolean }[];
  history: { id: string; status: string; thing: string; before: string; after: string }[];
  source?: { path: string; version: string; bones: Bone[]; clips: Info["clips"] };
  suggestedMapping?: Record<string, number>;
};
function unwrap<T>(raw: unknown): T {
  const reply = raw as { ok?: boolean; value?: T; error?: { message?: string } };
  if (reply?.ok !== true) throw new Error(reply?.error?.message ?? "Model actions are unavailable.");
  return reply.value as T;
}
/** Extends the existing renderer; it never replaces the playback/material controls. */
export class ModelActions {
  readonly host = document.createElement("section");
  private ticket = 0;
  private path = "";
  private busy = false;
  private disposed = false;
  private fbxAbort?: AbortController;
  private fbxResult?: {snapshot:FbxSnapshot;bytes:Uint8Array;imported?:string};
  private fbxHistory: {path:string;version:string;sourceVersion:string}[] = [];
  private info?: Info;
  private notice = "";
  private sourcePath = "";
  private sourceKey = "";
  private mapping = "";
  private selected = new Set<number>();
  private thing = "";
  private library?: Library;
  private libraryQuery = "";
  private libraryMap = "";
  private libraryKey = "";
  private librarySelected = new Set<string>();
  private libraryRootScale = 1;
  private importedMode = "exact";
  private importedRootScale = 1;
  private blenderExecutable = "/Applications/Blender.app/Contents/MacOS/Blender";
  private blenderVersion = "";
  private blenderRunning = false;
  private blenderImportId = "";
  private blenderImportedPath = "";
  private blenderImportedGameId = "";
  private blenderStored: BlenderStoredReceipt[] = [];
  private blenderOperation = "simplify";
  private blenderTriangles = 2000;
  private blenderHeight = 1;
  private blenderTurn = 0;
  private blenderHistory: BlenderReceipt[] = [];
  private blenderResult?: { id: string; size: number; report: unknown; sourceVersion: string; gameId: string };
  constructor(private readonly bridge: Bridge, private readonly show: (path: string, current: () => boolean) => Promise<unknown>,
    private readonly preview?: (bytes: Uint8Array, current: () => boolean) => Promise<unknown>,
    private readonly convert: FbxConvert = convertFbx) {
    this.host.className = "model-actions";
    this.host.setAttribute("aria-label", "Game model actions");
    this.host.hidden = true;
  }
  async select(path: string) {
    this.fbxAbort?.abort(); this.fbxAbort = undefined; this.fbxResult = undefined; this.fbxHistory = [];
    ++this.ticket;
    this.path = path;
    this.info = undefined;
    if (this.blenderRunning) { void this.bridge.call("blender.cancel", {}).catch(() => undefined); this.blenderRunning = false; }
    this.notice = "";
    this.busy = false;
    this.sourcePath = this.sourceKey = this.mapping = this.thing = "";
    this.library = undefined; this.libraryKey = this.libraryMap = this.libraryQuery = ""; this.librarySelected.clear();
    this.libraryRootScale = this.importedRootScale = 1; this.importedMode = "exact";
    this.selected.clear();
    this.host.hidden = !/\.(?:glb|fbx)$/i.test(path);
    this.render();
    if (!this.host.hidden && !this.disposed && /\.glb$/i.test(path)) await this.load();
    if (!this.host.hidden && !this.disposed && /\.fbx$/i.test(path)) await this.loadFbxHistory(this.ticket);
  }
  deactivate() { this.fbxAbort?.abort(); this.fbxAbort = undefined; this.fbxResult = undefined; if (this.blenderRunning) { void this.bridge.call("blender.cancel", {}).catch(() => undefined); this.blenderRunning = false; } ++this.ticket; this.path = ""; this.info = undefined; this.busy = false; this.host.hidden = true; }
  dispose() { this.disposed = true; this.deactivate(); this.host.remove(); }
  private active(ticket: number) { return !this.disposed && ticket === this.ticket; }
  private async load(source?: string, ticket = ++this.ticket) {
    const path = this.path;
    if (source && this.info?.source && source !== this.info.source.path) {
      this.info = { ...this.info, source: undefined };
      this.sourceKey = ""; this.selected.clear(); this.mapping = "";
    }
    this.busy = true;
    this.render();
    try {
      const info = unwrap<Info>(await this.bridge.call("model.read", { path, ...(source ? { source } : {}) }));
      if (!this.active(ticket)) return;
      this.info = info;
      if (this.blenderResult && this.blenderResult.gameId !== info.gameId && !this.blenderImportId) this.blenderResult = undefined;
      const key = info.source ? `${info.source.path}\n${info.source.version}` : "";
      if (key !== this.sourceKey) {
        this.sourceKey = key;
        this.sourcePath = info.source?.path ?? this.sourcePath;
        this.mapping = JSON.stringify(info.suggestedMapping ?? {}, null, 2);
        this.selected.clear();
      }
      const things = info.things.filter(row => row.file === info.path && !row.final);
      if (!things.some(row => row.id === this.thing)) this.thing = things[0]?.id ?? "";
      this.notice = "";
    } catch (error) {
      if (this.active(ticket)) this.notice = error instanceof Error ? error.message : "Model inspection failed.";
    } finally {
      if (this.active(ticket)) { this.busy = false; this.render(); }
    }
  }
  private button(text: string, run: (ticket: number) => Promise<unknown>) {
    const button = document.createElement("button");
    button.type = "button"; button.textContent = text; button.disabled = this.busy;
    button.addEventListener("click", () => {
      if (this.busy || this.disposed) return;
      const ticket = ++this.ticket;
      void (async () => { await run(ticket); })().catch(error => {
        if (!this.active(ticket)) return;
        this.notice = error instanceof Error ? error.message : "Model action failed.";
        this.busy = false;
        this.render();
      });
    });
    return button;
  }
  private el<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string) {
    const element = document.createElement(tag);
    if (text !== undefined) element.textContent = text;
    return element;
  }
  private async previewAction(params: unknown, ticket: number) {
    if (!this.preview) throw new Error("In-memory model preview is unavailable in this viewer.");
    this.busy = true; this.render();
    try {
      const raw = await this.bridge.call("model.preview", params);
      const answer = unwrap<{ size: number; sha256: string }>(raw);
      if (!this.active(ticket)) return;
      const buffer = (raw as {bytes?: unknown}).bytes;
      if (!(buffer instanceof ArrayBuffer) || !Number.isSafeInteger(answer.size) || answer.size < 20 || answer.size > 4194304 || !/^[a-f0-9]{64}$/.test(answer.sha256)) throw new Error("Invalid in-memory model preview.");
      if (buffer.byteLength !== answer.size) throw new Error("The model preview was truncated.");
      // Host verified SHA-256 before transferring these bytes. The opaque frame cannot use
      // SubtleCrypto, and never accepts base64 inside its bounded JSON channel.
      const bytes = new Uint8Array(buffer);
      if (!this.active(ticket)) return;
      await this.preview(bytes, () => this.active(ticket));
      if (this.active(ticket)) this.notice = "In-memory preview only. Use the viewer's clip controls; no game file or thing was changed. Reload the original to leave this preview.";
    } finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
  }
  private thingChoices(info: Info, label = "Game thing for model actions") {
    const select = this.el("select"); select.setAttribute("aria-label", label);
    const separate = this.el("option", "Keep as a separate asset"); separate.value = ""; select.append(separate);
    for (const row of info.things.filter(row => row.file === info.path && !row.final)) { const option = this.el("option", row.name); option.value = row.id; select.append(option); }
    select.value = this.thing; select.disabled = this.busy;
    select.addEventListener("change", () => { this.thing = select.value; this.render(); });
    return select;
  }
  private rootScale(label: string, value: number, set: (value: number) => void) {
    const field = this.el("label", label), input = this.el("input");
    input.type = "number"; input.min = ".001"; input.max = "1000"; input.step = ".01"; input.value = String(value); input.disabled = this.busy;
    input.setAttribute("aria-label", label); input.addEventListener("input", () => set(Number(input.value))); field.append(input); return field;
  }
  private async loadLibrary(ticket: number, offset = 0) {
    const info = this.info;
    if (!info) return;
    this.busy = true; this.render();
    try {
      const library = unwrap<Library>(await this.bridge.call("model.library", { path: info.path, expectedGameId: info.gameId, expectedVersion: info.version, query: this.libraryQuery, offset }));
      if (!this.active(ticket)) return;
      if (typeof library?.version !== "string" || library.version.length > 128 || library.total !== 252 || !Number.isSafeInteger(library.matched) || library.matched < 0 || library.matched > 252 ||
        !(library.next === null || Number.isSafeInteger(library.next) && library.next > offset && library.next <= 252) ||
        !Array.isArray(library.bones) || library.bones.length !== 52 || !Array.isArray(library.actions) || library.actions.length > 32 ||
        library.actions.some(action => typeof action?.id !== "string" || action.id.length > 160 || typeof action.name !== "string" || action.name.length > 160 || !Number.isFinite(action.seconds) || action.seconds <= 0 || action.seconds > 120 || typeof action.loop !== "boolean" || action.pose !== undefined && !validMotionPose(action.pose)) ||
        !library.suggestedMapping || typeof library.suggestedMapping !== "object" || Array.isArray(library.suggestedMapping) ||
        !Number.isFinite(library.suggestedRootMotionScale) || library.suggestedRootMotionScale < .001 || library.suggestedRootMotionScale > 1000) throw new Error("Invalid offline motion inventory.");
      if (library.targetVersion !== info.version) throw new Error("The model changed. Inspect it again.");
      const key = `${info.version}:${library.version}`;
      if (this.libraryKey !== key) { this.libraryKey = key; this.libraryMap = JSON.stringify(library.suggestedMapping,null,2); this.libraryRootScale = library.suggestedRootMotionScale; this.librarySelected.clear(); }
      this.library = library;
      this.notice = "";
    } catch (error) {
      if (this.active(ticket)) { this.library = undefined; this.libraryKey = ""; this.librarySelected.clear(); }
      throw error;
    } finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
  }
  private renderLibrary(info: Info) {
    const section = this.el("details"); section.open = !!this.library;
    section.append(this.el("summary", "Offline action library · 252 free motions"), this.el("small", "Quaternius CC0 humanoid motions. Works offline without sign-in or generation charges. Inspect every suggested joint; unmapped or ambiguous bones are never guessed. Incomplete fingers stay at rest."));
    const query = this.el("input"); query.value = this.libraryQuery; query.disabled = this.busy; query.setAttribute("aria-label", "Search offline actions");
    query.addEventListener("input", () => { this.libraryQuery = query.value; });
    section.append(query, this.button("Search offline actions", ticket => this.loadLibrary(ticket)));
    const library = this.library;
    if (library) {
      section.append(this.el("p", `${library.matched} matching / ${library.total} motions · ${this.librarySelected.size}/24 selected`), this.el("small", "Library-person poses. Preview a motion on your model before applying it."));
      const cards = this.el("div"); cards.className = "library-action-cards";
      for (const action of library.actions) {
        const card = this.el("article"); card.className = "library-action-card";
        if (action.pose) card.append(motionPoseFigure(action.pose));
        const controls = this.el("div");
        const row = this.el("label"), box = this.el("input"); box.type = "checkbox"; box.checked = this.librarySelected.has(action.id);
        const exists = info.clips.some(clip => clip.name === action.id);
        box.disabled = this.busy || exists;
        box.dataset.libraryAction = action.id;
        box.addEventListener("change", () => {
          if (box.checked) { if (this.librarySelected.size >= 24) { box.checked = false; this.notice = "Choose up to 24 motions."; } else this.librarySelected.add(action.id); } else this.librarySelected.delete(action.id);
          const focused = this.host.ownerDocument.activeElement === box;
          this.render();
          if (focused) [...this.host.querySelectorAll<HTMLInputElement>("input[data-library-action]")].find(input => input.dataset.libraryAction === action.id)?.focus();
        });
        row.append(box, this.el("span", `${action.name} · ${action.seconds.toFixed(1)}s${action.loop ? " · loop" : ""}${exists ? " · already in model" : ""}`));
        const preview = this.button(`Preview ${action.name}`, ticket => this.previewAction({ mode:"library", expectedGameId:info.gameId, path:info.path, expectedVersion:info.version, expectedLibraryVersion:library.version, actions:[action.id], mapping:JSON.parse(this.libraryMap) as unknown, rootMotionScale:this.libraryRootScale }, ticket));
        preview.disabled = this.busy || exists;
        if (exists) preview.title = "This clip is already in the model. Use the viewer's clip controls.";
        controls.append(row, preview);
        card.append(controls); cards.append(card);
      }
      section.append(cards);
      if (library.next !== null) section.append(this.button("Next actions", ticket => this.loadLibrary(ticket, library.next!)));
      if (this.librarySelected.size) {
        section.append(this.el("p", `Selected: ${[...this.librarySelected].join(", ")}`), this.button("Clear selected actions", async () => { this.librarySelected.clear(); this.render(); }));
      }
      const bones = this.el("details"); bones.append(this.el("summary", "Review library and model joints"), this.el("pre", JSON.stringify({ library:library.bones, target:info.bones },null,2))); section.append(bones);
      const map = this.el("textarea"); map.value = this.libraryMap; map.disabled = this.busy; map.setAttribute("aria-label", "Library to model joint map"); map.addEventListener("input", () => { this.libraryMap = map.value; });
      section.append(map, this.rootScale("Library root motion scale",this.libraryRootScale,value => { this.libraryRootScale = value; }), this.thingChoices(info, "Game thing for offline actions"));
      const params = () => ({ mode:"library", expectedGameId:info.gameId, path:info.path, expectedVersion:info.version, expectedThingsVersion:info.thingsVersion,
        expectedLibraryVersion:library.version, actions:[...this.librarySelected], mapping:JSON.parse(this.libraryMap) as unknown, rootMotionScale:this.libraryRootScale, thing:this.thing, keepSeparate:!this.thing });
      section.append(this.button("Preview selected offline actions", ticket => this.previewAction(params(),ticket)), this.button("Apply selected offline actions", async ticket => {
        if (!this.librarySelected.size) throw new Error("Choose at least one offline motion.");
        const input = params(); this.busy = true; this.render();
        try { const result = unwrap<{ path: string }>(await this.bridge.call("model.apply",input)); if (this.active(ticket)) await this.show(result.path,() => this.active(ticket)); }
        finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
      }));
    }
    this.host.append(section);
  }
  private renderBlender(info: Info) {
    const section = this.el("details");
    section.append(this.el("summary", "Local Blender mesh tools"), this.el("small", "Static self-contained GLBs only. Runs Blender 4.2–5.x with your OS access. Originals stay unchanged; inspect and import a result explicitly. No isolation, installer or arbitrary scripts."));
    const executable = this.el("input"); executable.value = this.blenderExecutable; executable.disabled = this.busy;
    executable.setAttribute("aria-label", "Blender executable path");
    executable.addEventListener("input", () => { this.blenderExecutable = executable.value; this.blenderVersion = ""; });
    section.append(executable, this.button("Check Blender", async ticket => {
      this.blenderRunning = true; this.busy = true; this.render();
      try {
        const result = unwrap<{ version: string }>(await this.bridge.call("blender.probe", { executable: this.blenderExecutable }));
        if (this.active(ticket)) { this.blenderVersion = result.version; this.notice = result.version; }
      } finally { if (this.active(ticket)) { this.blenderRunning = false; this.busy = false; this.render(); } }
    }));
    if (this.blenderVersion) section.append(this.el("p", this.blenderVersion));
    const operation = this.el("select"); operation.setAttribute("aria-label", "Blender mesh operation");
    for (const [id, label] of [["simplify", "Fewer triangles"], ["repair", "Repair mesh"], ["fit", "Height and facing"]]) { const option = this.el("option", label); option.value = id; operation.append(option); }
    operation.value = this.blenderOperation; operation.disabled = this.busy;
    operation.addEventListener("change", () => { this.blenderOperation = operation.value; }); section.append(operation);
    const field = (label: string, initial: number, set: (value: number) => void, min: number, max: number, step: number) => {
      const wrapper = this.el("label", label), input = this.el("input"); input.type = "number"; input.min = String(min); input.max = String(max); input.step = String(step); input.value = String(initial); input.disabled = this.busy;
      input.setAttribute("aria-label", label); input.addEventListener("input", () => set(Number(input.value))); wrapper.append(input); section.append(wrapper);
    };
    field("Target triangles", this.blenderTriangles, value => { this.blenderTriangles = value; }, 12, 50000, 1);
    field("Height in metres", this.blenderHeight, value => { this.blenderHeight = value; }, .05, 50, .05);
    field("Turn in degrees", this.blenderTurn, value => { this.blenderTurn = value; }, 0, 270, 90);
    section.append(this.button("Run fixed Blender tool", async ticket => {
      if (this.blenderImportId || this.blenderResult) throw new Error("Finish the pending import, or import/discard the previous result before running another tool.");
      const params = { path: info.path, expectedGameId: info.gameId, expectedVersion: info.version, executable: this.blenderExecutable, operation: this.blenderOperation, triangles: this.blenderTriangles, height: this.blenderHeight, turn: this.blenderTurn };
      this.blenderRunning = true; this.busy = true; this.render();
      try {
        const result = unwrap<{ id: string; size: number; report: unknown; sourceVersion: string }>(await this.bridge.call("blender.run", params));
        if (this.active(ticket)) { this.blenderResult = { ...result, gameId: info.gameId }; this.notice = "Review the report, then explicitly import the result. The private result is retained for seven days, including daemon restarts."; }
      } finally { if (this.active(ticket)) { this.blenderRunning = false; this.busy = false; this.render(); } }
    }));
    if (this.blenderRunning) {
      const stop = this.el("button", "Cancel Blender job"); stop.type = "button";
      stop.addEventListener("click", () => { void this.bridge.call("blender.cancel", {}).catch(() => undefined); }); section.append(stop);
    }
    const result = this.blenderResult?.gameId === info.gameId ? this.blenderResult : undefined;
    if (result) {
      section.append(this.el("p", `${result.size} bytes · private result, not bound to a game thing`), this.el("pre", JSON.stringify(result.report, null, 2)), this.button("Import Blender result as new asset", async ticket => {
        if (this.blenderImportId) throw new Error("A Blender import is still running. Wait for its receipt before importing again.");
        this.blenderImportId = result.id; this.busy = true; this.render();
        try {
          const imported = unwrap<{ path: string }>(await this.bridge.call("blender.import", { id: result.id, expectedGameId: result.gameId }));
          if (this.blenderResult?.id === result.id) this.blenderResult = undefined;
          this.blenderImportedPath = imported.path;
          this.blenderImportedGameId = result.gameId;
          if (this.active(ticket)) await this.show(imported.path, () => this.active(ticket));
        } catch (error) {
          if (this.blenderResult?.id === result.id) this.blenderResult = undefined;
          throw error;
        } finally {
          if (this.blenderImportId === result.id) this.blenderImportId = "";
          if (this.active(ticket)) this.busy = false;
          if (!this.disposed) this.render();
        }
      }), this.button("Discard private Blender result", async ticket => {
        if (this.blenderImportId) throw new Error("A Blender import is still running. Wait before discarding its result.");
        this.busy = true; this.render();
        try { unwrap(await this.bridge.call("blender.discard", { id: result.id })); if (this.blenderResult?.id === result.id) this.blenderResult = undefined; this.blenderHistory = this.blenderHistory.map(row => row.id === result.id ? { ...row, status: "discarded" } : row); if (this.active(ticket)) this.notice = "Private result discarded; original model kept."; }
        finally { if (this.active(ticket)) this.busy = false; if (!this.disposed) this.render(); }
      }));
    }
    section.append(this.button("Refresh retained Blender history", async ticket => {
      this.busy = true; this.render();
      try {
        const history = unwrap<{ receipts: BlenderReceipt[] }>(await this.bridge.call("blender.history", {}));
        if (this.active(ticket)) { this.blenderHistory = history.receipts; this.notice = "History does not rerun jobs or import assets. A lost import acknowledgement may leave an asset already imported; inspect existing assets before importing again."; }
      } finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
    }));
    for (const receipt of this.blenderHistory) {
      const row = this.el("article"); row.setAttribute("aria-label", `Retained Blender ${receipt.id}`);
      row.append(this.el("p", `${receipt.status} · ${receipt.options.operation} · ${receipt.sourcePath}`), this.el("small", `Created ${new Date(receipt.createdAt * 1000).toLocaleString()} · output retained until ${new Date(receipt.expiresAt * 1000).toLocaleString()}`), this.el("p", `SHA-256: ${receipt.sha256 || "No published output"}`), this.el("pre", JSON.stringify(receipt.report, null, 2)));
      if (receipt.gameId === info.gameId && (receipt.status === "ready" || receipt.status === "import-uncertain")) row.append(this.button(receipt.status === "import-uncertain" ? "Reconcile uncertain import and restore (may duplicate)" : "Restore retained Blender result for review", async ticket => {
        if (this.blenderImportId || this.blenderResult) throw new Error("Finish or discard the current reviewed result before restoring another.");
        this.busy = true; this.render();
        try {
          const restored = unwrap<BlenderReceipt>(await this.bridge.call("blender.restore", { id: receipt.id, expectedGameId: info.gameId, ...(receipt.status === "import-uncertain" ? { reconcileUncertain: true } : {}) }));
          if (this.active(ticket)) { this.blenderResult = { ...restored, gameId: info.gameId }; this.notice = "Restored for review only. Inspect the report and existing assets, then explicitly import. No job was rerun."; }
        } finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
      }));
      else if (receipt.gameId !== info.gameId) row.append(this.el("p", "This receipt belongs to another game in this workspace; only private cleanup is offered."));
      else if (receipt.status !== "imported") row.append(this.el("p", "This receipt cannot be restored or imported. Nothing will be replayed automatically."));
      if (receipt.status === "importing") row.append(this.el("p", "Import acknowledgement is pending. Wait for completion; if the host was lost, restart the daemon to mark the attempt uncertain."));
      if (receipt.importedPath) {
        row.append(this.el("p", `Recorded imported asset: ${receipt.importedPath} · ${receipt.importedIntegrity ?? "unverified"}`));
        if (receipt.gameId === info.gameId && receipt.importedIntegrity === "verified") row.append(this.button("Open recorded Blender asset", ticket => this.show(receipt.importedPath!, () => this.active(ticket))));
      }
      if (receipt.status !== "running" && receipt.status !== "importing") row.append(this.button("Forget private Blender receipt and output", async ticket => {
        if (this.blenderImportId) throw new Error("Wait for the pending import receipt before cleanup.");
        this.busy = true; this.render();
        try { unwrap(await this.bridge.call("blender.forget", { id: receipt.id })); this.blenderHistory = this.blenderHistory.filter(r => r.id !== receipt.id); if (this.blenderResult?.id === receipt.id) this.blenderResult = undefined; if (this.active(ticket)) this.notice = "Private Blender custody forgotten. Source and imported assets are kept."; }
        finally { if (this.active(ticket)) this.busy = false; if (!this.disposed) this.render(); }
      }));
      section.append(row);
    }
    if (this.blenderImportedPath && this.blenderImportedGameId === info.gameId) {
      const path = this.blenderImportedPath;
      section.append(this.el("p", `Imported Blender asset: ${path}`), this.button("Open last imported Blender asset", ticket => this.show(path, () => this.active(ticket))));
    }
    section.append(this.button("Review private Blender storage capacity", async ticket => {
      this.busy = true; this.render();
      try { const storage=unwrap<{ receipts: BlenderStoredReceipt[]; totalReceipts: number }>(await this.bridge.call("blender.storage", {})); if (this.active(ticket)) {this.blenderStored=storage.receipts;this.notice=`${storage.totalReceipts} of 64 private Blender receipts retained. Other-workspace custody can only be forgotten here; sources and imported assets stay on disk.`;} }
      finally {if(this.active(ticket)){this.busy=false;this.render();}}
    }));
    for(const stored of this.blenderStored) {
      const row=this.el("article");row.append(this.el("p",`Other-workspace or orphan private custody · ${stored.status} · ${stored.id}`));
      if(stored.status!=="running" && stored.status!=="importing")row.append(this.button("Forget other-workspace private Blender custody",async ticket=>{
        if(this.blenderImportId)throw new Error("Wait for the pending import before private cleanup.");this.busy=true;this.render();
        try{unwrap(await this.bridge.call("blender.forgetStored",{id:stored.id}));this.blenderStored=this.blenderStored.filter(r=>r.id!==stored.id);if(this.active(ticket))this.notice="Other-workspace private custody forgotten. Sources and imported assets are kept.";}
        finally{if(this.active(ticket))this.busy=false;if(!this.disposed)this.render();}
      }));section.append(row);
    }
    if (this.blenderImportId) {
      section.append(this.el("p", "Import is still running for the reviewed Blender result."));
      for (const button of section.querySelectorAll("button")) button.disabled = true;
    }
    // Preserve the open review while a job is active and whenever it has a result.
    section.open = this.busy || !!result || !!this.blenderImportId || !!this.blenderImportedPath || this.blenderHistory.length > 0 || this.blenderStored.length > 0;
    this.host.append(section);
  }
  private renderFbx() {
    this.host.append(this.el("h4","Convert FBX for offline actions"),this.el("small","Binary FBX 7.4/7.5 only, with an existing humanoid skin. Local conversion preserves supported PNG/JPEG textures; Phong/Lambert materials use a GLB PBR approximation. Constraints, layered/unsupported maps and general rig creation are refused. Inspect the preview before importing. Source plus sibling textures and the output each fit 4 MiB; textures fit 2048 × 2048. No account or native installer is needed."));
    this.host.append(this.button("Convert and preview FBX",async ticket => {
      if (!this.preview) throw new Error("In-memory model preview is unavailable in this viewer.");
      this.fbxResult = undefined; this.fbxAbort?.abort();
      const controller = new AbortController(); this.fbxAbort = controller;
      this.busy = true; this.notice = "Converting in an isolated worker…"; this.render();
      try {
        const raw = await this.bridge.call("model.fbx.source",{path:this.path});
        const snapshot = unwrap<FbxSnapshot>(raw), buffer = (raw as {bytes?:unknown}).bytes;
        if (!this.active(ticket)) return;
        if (!(buffer instanceof ArrayBuffer) || snapshot.path !== this.path || typeof snapshot.gameId !== "string" || typeof snapshot.sourceVersion !== "string") throw new Error("Invalid FBX source snapshot.");
        const bytes = await this.convert(snapshot,buffer,controller.signal);
        if (!this.active(ticket)) return;
        await this.preview(bytes,() => this.active(ticket));
        if (this.active(ticket)) {
          this.fbxResult = {snapshot,bytes};
          this.notice = "Converted preview only. Inspect skin, texture appearance and scale. Import creates a separate GLB; the original and game catalogue stay intact.";
        }
      } finally {
        if (this.active(ticket)) { this.busy = false; this.fbxAbort = undefined; this.render(); }
      }
    }));
    for (const imported of this.fbxHistory) this.host.append(this.el("p",`Retained import: ${imported.path}`),this.button("Open retained converted GLB",ticket => this.show(imported.path,() => this.active(ticket))));
    const result = this.fbxResult;
    if (!result) return;
    if (result.imported) {
      this.host.append(this.el("p",`Imported separately: ${result.imported}`),this.button("Open imported GLB for offline actions",ticket => this.show(result.imported!,() => this.active(ticket))));
    } else {
      this.host.append(this.button("Import separate GLB",async ticket => {
        if (!this.bridge.callBinary) throw new Error("Binary model import is unavailable in this viewer.");
        this.busy = true; this.render();
        try {
          const snapshot = result.snapshot;
          const imported = unwrap<{path:string;version:string;sourceVersion:string}>(await this.bridge.callBinary("model.fbx.import",result.bytes,{path:snapshot.path,expectedGameId:snapshot.gameId,expectedSourceVersion:snapshot.sourceVersion,expectedResources:snapshot.resources.map(({path,version})=>({path,version})),converterVersion:"cadre-three-0.185.1-v1",size:result.bytes.length}));
          if (!this.active(ticket)) return;
          if (!/^[a-f0-9]{64}$/.test(imported.version) || imported.path !== `assets/imported/models/${imported.version}.glb` || imported.sourceVersion !== snapshot.sourceVersion) throw new Error("Invalid converted-model import receipt. Inspect retained files before retrying.");
          result.imported = imported.path; this.notice = "Imported as a separate immutable asset. Open it to inspect the offline action library; no game thing was rebound.";
        } catch (error) { if (this.active(ticket)) this.fbxResult = undefined; throw error; }
        finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
      }));
    }
  }
  private async loadFbxHistory(ticket: number) {
    try {
      const answer = unwrap<{gameId:string;imports:{path:string;version:string;sourceVersion:string}[];truncated:boolean}>(await this.bridge.call("model.fbx.history",{path:this.path}));
      if (!this.active(ticket)) return;
      if (!Array.isArray(answer.imports) || answer.imports.length > 8 || answer.imports.some(row => !/^[a-f0-9]{64}$/.test(row.version) || row.path !== `assets/imported/models/${row.version}.glb` || !/^[a-f0-9]{64}$/.test(row.sourceVersion))) throw new Error("Invalid retained FBX import inventory.");
      this.fbxHistory = answer.imports;
      if (answer.truncated) this.notice = "Showing eight retained source associations. Older receipts remain in .cadre/fbx-imports for inspection.";
    } catch (error) { if (this.active(ticket)) { this.fbxHistory = []; this.notice = error instanceof Error ? error.message : "Retained FBX imports are unavailable."; } }
    finally { if (this.active(ticket)) this.render(); }
  }
  private render() {
    this.host.replaceChildren();
    if (this.host.hidden) return;
    this.host.append(this.el("h3", "Model actions"));
    if (this.notice) { const notice = this.el("p", this.notice); notice.setAttribute("role", "status"); this.host.append(notice); }
    if (this.busy) this.host.append(this.el("p", "Working…"));
    if (/\.fbx$/i.test(this.path)) { this.renderFbx(); return; }
    const info = this.info;
    if (!info) { if (!this.busy) this.host.append(this.button("Inspect game model", ticket => this.load(undefined, ticket))); return; }
    this.host.append(this.el("p", `${info.bones.length} skin joints · ${info.clips.length} clips`), this.el("small", "Preview actions in memory, then explicitly keep a new asset or replace one exact non-Final game thing. Original files and code references are kept."));
    this.renderLibrary(info);
    const bones = this.el("details");
    bones.append(this.el("summary", "Inspect bones and clips"), this.el("pre", JSON.stringify({ target: { bones: info.bones, clips: info.clips }, ...(info.source ? { source: { path: info.source.path, bones: info.source.bones, clips: info.source.clips } } : {}) }, null, 2)));
    this.host.append(bones);
    const source = this.el("input");
    source.placeholder = "assets/actions.glb"; source.setAttribute("aria-label", "Action library GLB path");
    source.value = this.sourcePath; source.disabled = this.busy;
    source.addEventListener("input", () => { this.sourcePath = source.value; });
    this.host.append(source, this.button("Inspect action file", ticket => this.load(this.sourcePath.trim(), ticket)), this.el("small", "Import a local action GLB with an explicit map. Choose exact-rest copy or sampled world-rest retargeting. Rig creation is separate."));
    if (info.source) {
      const choices = this.el("div");
      for (const clip of info.source.clips) {
        const label = this.el("label"), box = this.el("input");
        box.type = "checkbox"; box.disabled = this.busy; box.checked = this.selected.has(clip.index);
        box.addEventListener("change", () => { if (box.checked) { if (this.selected.size >= 24) { box.checked = false; this.notice = "Choose up to 24 motions."; this.render(); return; } this.selected.add(clip.index); } else this.selected.delete(clip.index); });
        label.append(box, this.el("span", clip.name)); choices.append(label);
      }
      const map = this.el("textarea");
      map.value = this.mapping; map.setAttribute("aria-label", "Source to target joint map"); map.disabled = this.busy;
      map.addEventListener("input", () => { this.mapping = map.value; });
      const mode = this.el("select"); mode.setAttribute("aria-label", "Imported action transfer mode"); mode.disabled = this.busy;
      for (const [value,label] of [["exact","Exact matching rest transforms"],["retarget","World-rest pose retarget · 30 Hz"]]) { const option = this.el("option",label); option.value = value; mode.append(option); }
      mode.value = this.importedMode; mode.addEventListener("change", () => { this.importedMode = mode.value; });
      const thing = this.thingChoices(info);
      const sourceInfo = info.source;
      const params = () => ({ mode:this.importedMode, rootMotionScale:this.importedRootScale, expectedGameId:info.gameId, path:info.path, expectedVersion:info.version, source:sourceInfo.path, expectedSourceVersion:sourceInfo.version, expectedThingsVersion:info.thingsVersion, thing:this.thing, keepSeparate:!this.thing, clips:[...this.selected], mapping:JSON.parse(this.mapping) as unknown });
      this.host.append(this.el("h4", "Choose actions"), choices, this.el("small", "Mapping uses source node indices as keys and target joint indices as values. World-rest transfer keeps target limb lengths, samples linear/step rotation at 30 Hz and transfers only reviewed root displacement. Uniform positive scale is required."), map, mode, this.rootScale("Imported root motion scale",this.importedRootScale,value => { this.importedRootScale = value; }), thing, this.button("Preview imported actions", async ticket => {
        if (this.sourcePath.trim() !== sourceInfo.path) throw new Error("Inspect the displayed action file before previewing clips.");
        await this.previewAction(params(),ticket);
      }), this.button("Apply imported actions", async ticket => {
        if (this.sourcePath.trim() !== sourceInfo.path) throw new Error("Inspect the displayed action file before applying clips.");
        if (!this.selected.size) throw new Error("Choose action clips and an exact game thing, or keep a separate asset.");
        const input = params();
        this.busy = true; this.render();
        try {
          const result = unwrap<{ path: string }>(await this.bridge.call("model.apply", input));
          if (this.active(ticket)) await this.show(result.path, () => this.active(ticket));
        } finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
      }));
    }
    if (info.history.length) {
      const history = this.el("details"); history.append(this.el("summary", "Retained model versions"));
      for (const item of info.history) {
        history.append(this.el("p", `${item.status} · ${item.thing}: ${item.before} → ${item.after}`));
        if (item.status === "applied" && item.thing && (item.after === info.path || item.before === info.path)) history.append(this.button(item.after === info.path ? "Roll back game thing" : "Reconcile rollback receipt", async ticket => {
          this.busy = true; this.render();
          try {
            const result = unwrap<{ path: string }>(await this.bridge.call("model.rollback", { expectedGameId: info.gameId, id: item.id, expectedThingsVersion: info.thingsVersion }));
            if (this.active(ticket)) await this.show(result.path, () => this.active(ticket));
          } finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
        }));
      }
      this.host.append(history);
    }
    this.renderBlender(info);
  }
}
