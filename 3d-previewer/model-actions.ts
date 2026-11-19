type Bridge = { call(method: string, params?: unknown): Promise<unknown> };
type Bone = { index: number; name: string };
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
  private info?: Info;
  private notice = "";
  private sourcePath = "";
  private sourceKey = "";
  private mapping = "";
  private selected = new Set<number>();
  private thing = "";
  private blenderExecutable = "/Applications/Blender.app/Contents/MacOS/Blender";
  private blenderVersion = "";
  private blenderRunning = false;
  private blenderImportId = "";
  private blenderImportedPath = "";
  private blenderOperation = "simplify";
  private blenderTriangles = 2000;
  private blenderHeight = 1;
  private blenderTurn = 0;
  private blenderResult?: { id: string; size: number; report: unknown; sourceVersion: string; gameId: string };
  private blenderInspection?: { report: unknown; sourceVersion: string; version: string };
  constructor(private readonly bridge: Bridge, private readonly show: (path: string, current: () => boolean) => Promise<unknown>) {
    this.host.className = "model-actions";
    this.host.setAttribute("aria-label", "Game model actions");
    this.host.hidden = true;
  }
  async select(path: string) {
    ++this.ticket;
    this.path = path;
    this.info = undefined;
    if (this.blenderRunning) { void this.bridge.call("blender.cancel", {}).catch(() => undefined); this.blenderRunning = false; }
    this.notice = "";
    this.blenderInspection = undefined;
    this.busy = false;
    this.sourcePath = this.sourceKey = this.mapping = this.thing = "";
    this.selected.clear();
    this.host.hidden = !path.endsWith(".glb");
    this.render();
    if (!this.host.hidden && !this.disposed) await this.load();
  }
  deactivate() { if (this.blenderRunning) { void this.bridge.call("blender.cancel", {}).catch(() => undefined); this.blenderRunning = false; } ++this.ticket; this.path = ""; this.info = undefined; this.busy = false; this.host.hidden = true; }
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
      void run(ticket).catch(error => {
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
    section.append(this.button("Inspect model with Blender", async ticket => {
      if (this.blenderResult || this.blenderImportId) throw new Error("Finish the pending import, or import/discard the previous result before inspecting again.");
      this.blenderRunning = true; this.busy = true; this.render();
      try {
        const result = unwrap<{ report: unknown; sourceVersion: string; version: string }>(await this.bridge.call("blender.inspect", {
          path: info.path, expectedVersion: info.version, executable: this.blenderExecutable,
        }));
        if (this.active(ticket)) { this.blenderInspection = result; this.notice = "Read-only inspection complete; no Blender asset was created."; }
      } finally { if (this.active(ticket)) { this.blenderRunning = false; this.busy = false; this.render(); } }
    }));
    if (this.blenderInspection) section.append(this.el("pre", JSON.stringify(this.blenderInspection.report, null, 2)));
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
      const params = { path: info.path, expectedVersion: info.version, executable: this.blenderExecutable, operation: this.blenderOperation, triangles: this.blenderTriangles, height: this.blenderHeight, turn: this.blenderTurn };
      this.blenderRunning = true; this.busy = true; this.render();
      try {
        const result = unwrap<{ id: string; size: number; report: unknown; sourceVersion: string }>(await this.bridge.call("blender.run", params));
        if (this.active(ticket)) { this.blenderResult = { ...result, gameId: info.gameId }; this.notice = "Review the report, then explicitly import the result. It expires after 15 minutes or a daemon restart."; }
      } finally { if (this.active(ticket)) { this.blenderRunning = false; this.busy = false; this.render(); } }
    }));
    if (this.blenderRunning) {
      const stop = this.el("button", "Cancel Blender job"); stop.type = "button";
      stop.addEventListener("click", () => { void this.bridge.call("blender.cancel", {}).catch(() => undefined); }); section.append(stop);
    }
    const result = this.blenderResult;
    if (result) {
      section.append(this.el("p", `${result.size} bytes · private result, not bound to a game thing`), this.el("pre", JSON.stringify(result.report, null, 2)), this.button("Import Blender result as new asset", async ticket => {
        if (this.blenderImportId) throw new Error("A Blender import is still running. Wait for its receipt before importing again.");
        this.blenderImportId = result.id; this.busy = true; this.render();
        try {
          const imported = unwrap<{ path: string }>(await this.bridge.call("blender.import", { id: result.id, expectedGameId: result.gameId }));
          if (this.blenderResult?.id === result.id) this.blenderResult = undefined;
          this.blenderImportedPath = imported.path;
          if (this.active(ticket)) await this.show(imported.path, () => this.active(ticket));
        } finally {
          if (this.blenderImportId === result.id) this.blenderImportId = "";
          if (this.active(ticket)) this.busy = false;
          if (!this.disposed) this.render();
        }
      }), this.button("Discard private Blender result", async ticket => {
        if (this.blenderImportId) throw new Error("A Blender import is still running. Wait before discarding its result.");
        this.busy = true; this.render();
        try { unwrap(await this.bridge.call("blender.discard", { id: result.id })); if (this.active(ticket)) { this.blenderResult = undefined; this.notice = "Private result discarded; original model kept."; } }
        finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
      }));
    }
    if (this.blenderImportId) {
      section.append(this.el("p", "Import is still running for the reviewed Blender result."));
      for (const button of section.querySelectorAll("button")) button.disabled = true;
    }
    if (this.blenderImportedPath) {
      const path = this.blenderImportedPath;
      section.append(this.el("p", `Imported Blender asset: ${path}`), this.button("Open last imported Blender asset", ticket => this.show(path, () => this.active(ticket))));
    }
    // Preserve the open review while a job is active and whenever it has a result.
    section.open = this.busy || !!result || !!this.blenderInspection || !!this.blenderImportId || !!this.blenderImportedPath;
    this.host.append(section);
  }
  private render() {
    this.host.replaceChildren();
    if (this.host.hidden) return;
    this.host.append(this.el("h3", "Model actions"));
    if (this.notice) { const notice = this.el("p", this.notice); notice.setAttribute("role", "status"); this.host.append(notice); }
    if (this.busy) this.host.append(this.el("p", "Working…"));
    const info = this.info;
    if (!info) { if (!this.busy) this.host.append(this.button("Inspect game model", ticket => this.load(undefined, ticket))); return; }
    this.host.append(this.el("p", `${info.bones.length} skin joints · ${info.clips.length} clips`), this.el("small", "Existing playback controls preview clips. Actions below create a new file and update one non-Final game thing; code references are kept."));
    const bones = this.el("details");
    bones.append(this.el("summary", "Inspect bones and clips"), this.el("pre", JSON.stringify({ target: { bones: info.bones, clips: info.clips }, ...(info.source ? { source: { path: info.source.path, bones: info.source.bones, clips: info.source.clips } } : {}) }, null, 2)));
    this.host.append(bones);
    const source = this.el("input");
    source.placeholder = "assets/actions.glb"; source.setAttribute("aria-label", "Action library GLB path");
    source.value = this.sourcePath; source.disabled = this.busy;
    source.addEventListener("input", () => { this.sourcePath = source.value; });
    this.host.append(source, this.button("Inspect action file", ticket => this.load(this.sourcePath.trim(), ticket)), this.el("small", "Local action files only. Matching rest transforms and joint hierarchy are required. General retargeting, rig creation and bundled motion packs are not available."));
    if (info.source) {
      const choices = this.el("div");
      for (const clip of info.source.clips) {
        const label = this.el("label"), box = this.el("input");
        box.type = "checkbox"; box.disabled = this.busy; box.checked = this.selected.has(clip.index);
        box.addEventListener("change", () => { if (box.checked) this.selected.add(clip.index); else this.selected.delete(clip.index); });
        label.append(box, this.el("span", clip.name)); choices.append(label);
      }
      const map = this.el("textarea");
      map.value = this.mapping; map.setAttribute("aria-label", "Source to target joint map"); map.disabled = this.busy;
      map.addEventListener("input", () => { this.mapping = map.value; });
      const thing = this.el("select");
      thing.setAttribute("aria-label", "Game thing for model actions");
      for (const row of info.things.filter(row => row.file === info.path && !row.final)) { const option = this.el("option", row.name); option.value = row.id; thing.append(option); }
      thing.value = this.thing; thing.disabled = this.busy;
      thing.addEventListener("change", () => { this.thing = thing.value; });
      const sourceInfo = info.source;
      this.host.append(this.el("h4", "Choose actions"), choices, this.el("small", "Mapping uses source node indices as keys and target joint indices as values. Review the bone list before applying."), map, thing, this.button("Apply actions to game thing", async ticket => {
        if (this.sourcePath.trim() !== sourceInfo.path) throw new Error("Inspect the displayed action file before applying clips.");
        if (!this.selected.size || !this.thing) throw new Error("Choose action clips and an exact game thing.");
        const mapping: unknown = JSON.parse(this.mapping);
        const params = { expectedGameId: info.gameId, path: info.path, expectedVersion: info.version, source: sourceInfo.path, expectedSourceVersion: sourceInfo.version, expectedThingsVersion: info.thingsVersion, thing: this.thing, clips: [...this.selected], mapping };
        this.busy = true; this.render();
        try {
          const result = unwrap<{ path: string }>(await this.bridge.call("model.apply", params));
          if (this.active(ticket)) await this.show(result.path, () => this.active(ticket));
        } finally { if (this.active(ticket)) { this.busy = false; this.render(); } }
      }));
    }
    if (info.history.length) {
      const history = this.el("details"); history.append(this.el("summary", "Retained model versions"));
      for (const item of info.history) {
        history.append(this.el("p", `${item.status} · ${item.thing}: ${item.before} → ${item.after}`));
        if (item.status === "applied" && (item.after === info.path || item.before === info.path)) history.append(this.button(item.after === info.path ? "Roll back game thing" : "Reconcile rollback receipt", async ticket => {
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
