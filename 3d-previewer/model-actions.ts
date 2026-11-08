type Bridge = { call(method: string, params?: unknown): Promise<unknown> };
type BlenderReceipt = { id: string; status: string; createdAt: number; expiresAt: number; sourcePath: string; sourceVersion: string; gameId: string; options: { operation: string }; size: number; sha256: string; report: unknown; importedPath?: string; importedIntegrity?: string };
type BlenderStoredReceipt = { id: string; createdAt: number; status: string };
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
  private blenderImportedGameId = "";
  private blenderStored: BlenderStoredReceipt[] = [];
  private blenderOperation = "simplify";
  private blenderTriangles = 2000;
  private blenderHeight = 1;
  private blenderTurn = 0;
  private blenderHistory: BlenderReceipt[] = [];
  private blenderResult?: { id: string; size: number; report: unknown; sourceVersion: string; gameId: string };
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
