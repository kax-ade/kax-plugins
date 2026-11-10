type BlenderEditor = { id: string; gameId: string; thing: string; sourcePath: string; sourceVersion: string; savedVersion: string; savedAt: number | null; revision: number; watchUntil: number; available: boolean };
type Bridge = { call(method: string, params?: unknown): Promise<unknown> };
type BlenderReceipt = { id: string; status: string; createdAt: number; expiresAt: number; sourcePath: string; sourceVersion: string; gameId: string; options: { operation: string }; size: number; sha256: string; report: unknown; importedPath?: string; importedIntegrity?: string };
type BlenderStoredReceipt = { id: string; createdAt: number; status: string };
type Bone = { index: number; name: string };
type Info = {
  gameId: string; path: string; version: string; bones: Bone[];
  clips: { index: number; name: string; channels: number }[];
  thingsVersion: string | null;
  things: { id: string; name: string; file: string | null; final: boolean }[];
  history: { id: string; status: string; thing: string; before: string; after: string; originalPath?: string }[];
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
  readonly recoveryHost = document.createElement("section");
  private recoveryRows: BlenderEditor[]=[];
  private recoveryBusy=false;
  private recoveryNotice="";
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
  private blenderBindThing = "";
  private blenderStored: BlenderStoredReceipt[] = [];
  private blenderOperation = "simplify";
  private blenderTriangles = 2000;
  private blenderHeight = 1;
  private blenderTurn = 0;
  private blenderHistory: BlenderReceipt[] = [];
  private blenderEditors: BlenderEditor[] = [];
  private editorStorage: {id:string;status:string}[]=[];
  private editorTimer?: ReturnType<typeof setInterval>;
  private editorCards?: HTMLElement;
  private editorRead?: { ticket: number; pending: Promise<void> };
  private blenderResult?: { id: string; size: number; report: unknown; sourcePath: string; sourceVersion: string; gameId: string; sha256?: string };
  private blenderInspection?: { report: unknown; sourceVersion: string; version: string };
  constructor(private readonly bridge: Bridge, private readonly show: (path: string, current: () => boolean) => Promise<unknown>) {
    this.host.className = "model-actions";
    this.host.setAttribute("aria-label", "Game model actions");
    this.host.hidden = true;
    this.renderRecovery();
  }
  private renderRecovery() {
    if(this.disposed)return;
    const host=this.recoveryHost;host.className="model-actions";host.setAttribute("aria-label","Retained Blender editing recovery");host.replaceChildren();
    const details=this.el("details");details.open=this.recoveryBusy||this.recoveryRows.length>0||!!this.recoveryNotice;
    details.append(this.el("summary","Retained Blender editors"),this.el("small","Find private editors in this workspace even when the original game model is missing. Reopening never changes game assets."));
    const input=this.el("input");input.value=this.blenderExecutable;input.disabled=this.recoveryBusy;input.setAttribute("aria-label","Blender executable path for recovery");input.addEventListener("input",()=>{this.blenderExecutable=input.value;});details.append(input);
    const action=(label:string,run:()=>Promise<void>)=>{const button=this.el("button",label);button.type="button";button.disabled=this.recoveryBusy;button.addEventListener("click",()=>{
      if(this.recoveryBusy||this.disposed)return;this.recoveryBusy=true;this.recoveryNotice="";this.renderRecovery();
      void run().catch(error=>{if(!this.disposed)this.recoveryNotice=error instanceof Error?error.message:"Retained editor recovery failed.";}).finally(()=>{this.recoveryBusy=false;this.renderRecovery();});
    });return button;};
    details.append(action("Find retained Blender editors",async()=>{const result=unwrap<{editors:BlenderEditor[]}>(await this.bridge.call("blender.editor.history",{}));if(!this.disposed){this.recoveryRows=result.editors;this.recoveryNotice=result.editors.length?"Choose an editor to reopen. Resolve original-source conflicts before exporting.":"No retained editors in this workspace.";}}));
    for(const editor of this.recoveryRows){const card=this.el("article");card.append(this.el("p",`${editor.gameId} · ${editor.thing} · saved revision ${editor.revision}`),this.el("code",editor.sourcePath));if(editor.available)card.append(action("Reopen retained Blender editor",async()=>{unwrap(await this.bridge.call("blender.editor.reopen",{id:editor.id,expectedGameId:editor.gameId,executable:this.blenderExecutable}));if(!this.disposed)this.recoveryNotice="Retained Blender editor reopened. Game assets were kept.";}));details.append(card);}
    if(this.recoveryNotice){const notice=this.el("p",this.recoveryNotice);notice.setAttribute("role","status");details.append(notice);}host.append(details);
  }
  async select(path: string) {
    const ticket = ++this.ticket;
    if (this.editorTimer) clearInterval(this.editorTimer);
    this.editorTimer = undefined; this.blenderEditors = []; this.editorStorage=[];
    this.path = path;
    this.info = undefined;
    if (this.blenderRunning) { void this.bridge.call("blender.cancel", {}).catch(() => undefined); this.blenderRunning = false; }
    this.notice = "";
    this.blenderInspection = undefined;
    this.busy = false;
    this.sourcePath = this.sourceKey = this.mapping = this.thing = "";
    this.blenderBindThing = "";
    this.selected.clear();
    this.host.hidden = !path.endsWith(".glb");
    this.render();
    if (!this.host.hidden && !this.disposed) { await this.load(undefined, ticket); if (this.info && this.active(ticket)) { void this.refreshEditors(); this.editorTimer=setInterval(()=>{if (!this.busy) void this.refreshEditors();},2500); (this.editorTimer as unknown as {unref?:()=>void}).unref?.(); } }
  }
  deactivate() { if (this.editorTimer) clearInterval(this.editorTimer); this.editorTimer=undefined; this.blenderEditors=[]; if (this.blenderRunning) { void this.bridge.call("blender.cancel", {}).catch(() => undefined); this.blenderRunning = false; } ++this.ticket; this.path = ""; this.info = undefined; this.busy = false; this.host.hidden = true; }
  dispose() { this.disposed = true; this.deactivate(); this.host.remove(); this.recoveryHost.remove(); }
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
      if (this.blenderResult && (this.blenderResult.gameId !== info.gameId || this.blenderResult.sourcePath !== info.path || this.blenderResult.sourceVersion !== info.version) && !this.blenderImportId) this.blenderResult = undefined;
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
  private async refreshEditors(ticket=this.ticket, explicit=false): Promise<void> {
    const gameId=this.info?.gameId; if (!gameId || this.busy) return;
    if (this.editorRead?.ticket===ticket) return this.editorRead.pending;
    const read={ticket,pending:Promise.resolve()};
    read.pending=(async()=>{
      try {
        const result=unwrap<{ editors: BlenderEditor[] }>(await this.bridge.call("blender.editor.history",{expectedGameId:gameId}));
        if (Array.isArray(result.editors) && this.active(ticket) && !this.busy && this.info?.gameId===gameId && JSON.stringify(result.editors)!==JSON.stringify(this.blenderEditors)) {
          this.blenderEditors=result.editors;
          if (this.editorCards) { this.editorCards.replaceChildren(); this.renderEditorCards(this.editorCards,this.info); }
        }
      } catch(error) { if(explicit) throw error; }
      finally { if(this.editorRead===read) this.editorRead=undefined; }
    })();
    this.editorRead=read;
    return read.pending;
  }
  private renderEditors(section: HTMLElement, info: Info) {
    section.append(this.el("h4","Edit in Blender’s own window"),this.el("small","Retained editing files stay outside the game. Saving records a card; exporting and putting back require separate confirmations. Close Blender before forgetting a private editor."));
    const select=this.el("select"); select.setAttribute("aria-label","Game thing for Blender editing");
    for (const row of info.things.filter(row=>row.file===info.path && !row.final)) { const option=this.el("option",row.name);option.value=row.id;select.append(option); }
    select.value=this.thing;select.disabled=this.busy;select.addEventListener("change",()=>{this.thing=select.value;});section.append(select);
    section.append(this.button("Open retained model in Blender",async ticket=>{
      if (!this.thing) throw new Error("Choose a non-Final thing currently wearing this model.");
      const params={path:info.path,expectedGameId:info.gameId,expectedVersion:info.version,thing:this.thing,executable:this.blenderExecutable};
      this.busy=true;this.blenderRunning=true;this.render();
      try { unwrap(await this.bridge.call("blender.editor.open",params));if (this.active(ticket)) {this.notice="Blender opened the retained editing file. Save there, then review its saved card here.";} }
      finally {if(this.active(ticket)){this.busy=false;this.blenderRunning=false;await this.refreshEditors(ticket);this.render();}}
    }),this.button("Refresh Blender saved cards",async ticket=>{
      await this.refreshEditors(ticket,true);
    }));
    section.append(this.button("Review retained editor storage",async ticket=>{
      const storage=unwrap<{editors:{id:string;status:string}[]}>(await this.bridge.call("blender.editor.storage",{}));if(this.active(ticket)){this.editorStorage=storage.editors;this.render();}
    }));
    for(const stored of this.editorStorage){
      const card=this.el("article");card.append(this.el("p",`Private editor ${stored.id} · ${stored.status}`),this.button("Forget private stored editor",async ticket=>{
        this.busy=true;this.render();try {unwrap(await this.bridge.call("blender.editor.forgetStored",{id:stored.id}));if(this.active(ticket)){this.editorStorage=this.editorStorage.filter(row=>row.id!==stored.id);this.blenderEditors=this.blenderEditors.filter(row=>row.id!==stored.id);this.notice="Private stored editor forgotten. Game models and imported assets were kept.";}}finally{if(this.active(ticket)){this.busy=false;this.render();}}
      }));section.append(card);
    }
    this.editorCards=this.el("div");section.append(this.editorCards);this.renderEditorCards(this.editorCards,info);
  }
  private renderEditorCards(section:HTMLElement, info:Info) {
    for (const editor of this.blenderEditors.filter(row=>row.gameId===info.gameId)) {
      const card=this.el("article");card.className="blender-editor-card";card.setAttribute("aria-label",`Blender saved editor ${editor.thing}`);
      card.append(this.el("p",`${editor.thing} · ${editor.revision ? `Blender saved revision ${editor.revision}` : "Retained editor created; no later save observed"}`),this.el("code",editor.sourcePath),this.el("small",`Saved digest ${editor.savedVersion} · watch until ${new Date(editor.watchUntil*1000).toLocaleString()}`));
      const matches=editor.sourcePath===info.path && editor.sourceVersion===info.version && info.things.some(row=>row.id===editor.thing && row.file===info.path && !row.final);
      if (!matches) card.append(this.el("p","The original model or thing changed. Retained edits are kept; resolve the game conflict before exporting or putting back."));
      if (editor.available) card.append(this.button("Reopen retained Blender editor",async ticket=>{
        this.busy=true;this.blenderRunning=true;this.render();
        try {unwrap(await this.bridge.call("blender.editor.reopen",{id:editor.id,expectedGameId:editor.gameId,executable:this.blenderExecutable}));if(this.active(ticket))this.notice="Retained editor reopened. Game conflicts still require review before export.";}
        finally {if(this.active(ticket)){this.busy=false;this.blenderRunning=false;this.render();}}
      }));
      if (matches && editor.available) card.append(this.button("Export saved Blender edits for review",async ticket=>{
        if(this.blenderResult||this.blenderImportId)throw new Error("Import or discard the previous result first.");
        const params={id:editor.id,path:editor.sourcePath,expectedGameId:editor.gameId,expectedVersion:editor.sourceVersion,expectedSavedVersion:editor.savedVersion,thing:editor.thing,executable:this.blenderExecutable};
        this.busy=true;this.blenderRunning=true;this.render();
        try {const result=unwrap<{id:string;size:number;report:unknown;sourceVersion:string;sha256:string}>(await this.bridge.call("blender.editor.export",params));if(this.active(ticket)){this.blenderResult={...result,sourcePath:editor.sourcePath,gameId:editor.gameId};this.notice="Review this saved export, then explicitly put it back or keep it as a separate asset.";}}
        finally {if(this.active(ticket)){this.busy=false;this.blenderRunning=false;this.render();}}
      }));
      card.append(this.button("Forget private Blender editor",async ticket=>{
        this.busy=true;this.render();try {unwrap(await this.bridge.call("blender.editor.forget",{id:editor.id,expectedGameId:editor.gameId}));if(this.active(ticket)){this.blenderEditors=this.blenderEditors.filter(row=>row.id!==editor.id);this.notice="Private editing file forgotten. Game models and imported versions were kept.";}}finally{if(this.active(ticket)){this.busy=false;this.render();}}
      }));section.append(card);
    }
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
    this.renderEditors(section,info);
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
    const inspection = this.blenderInspection?.sourceVersion === info.version ? this.blenderInspection : undefined;
    if (inspection) section.append(this.el("pre", JSON.stringify(inspection.report, null, 2)));
    const bindable = info.things.filter(row => row.file === info.path && !row.final);
    if (bindable.length) {
      const label = this.el("label", "Game thing for Blender result");
      const thing = this.el("select");
      thing.setAttribute("aria-label", "Game thing for Blender result");
      for (const row of bindable) thing.append(this.el("option", row.name));
      if (!bindable.some(row => row.id === this.blenderBindThing)) this.blenderBindThing = bindable[0]!.id;
      thing.value = this.blenderBindThing;
      thing.disabled = this.busy;
      thing.addEventListener("change", () => { this.blenderBindThing = thing.value; });
      label.append(thing);
      section.append(label, this.el("small", "Binding is explicit and version-checked. Final things and stale edits are refused; a failed bind keeps the imported asset."));
    }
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
        if (this.active(ticket)) { this.blenderResult = { ...result, sourcePath: info.path, gameId: info.gameId }; this.notice = "Review the report, then explicitly import the result. The private result is retained for seven days, including daemon restarts."; }
      } finally { if (this.active(ticket)) { this.blenderRunning = false; this.busy = false; this.render(); } }
    }));
    if (this.blenderRunning) {
      const stop = this.el("button", "Cancel Blender job"); stop.type = "button";
      stop.addEventListener("click", () => { void this.bridge.call("blender.cancel", {}).catch(() => undefined); }); section.append(stop);
    }
    const result = this.blenderResult?.gameId === info.gameId ? this.blenderResult : undefined;
    if (result) {
      const editor=(result.report as {editor?:BlenderEditor})?.editor;
      if(editor && result.sha256) section.append(this.button("Put saved Blender edits back into game",async ticket=>{
        const review={thing:editor.thing,sourcePath:editor.sourcePath,sourceVersion:editor.sourceVersion,savedVersion:editor.savedVersion,resultSha256:result.sha256};
        this.blenderImportId=result.id;this.busy=true;this.render();
        try {
          const imported=unwrap<{path:string;bound:boolean;bindError?:string}>(await this.bridge.call("blender.putBack",{id:result.id,expectedGameId:result.gameId,expectedThingsVersion:info.thingsVersion,review}));
          if(this.blenderResult?.id===result.id)this.blenderResult=undefined;
          this.blenderImportedPath=imported.path;this.blenderImportedGameId=result.gameId;
          if(this.active(ticket)){this.notice=imported.bound?"Saved model put back. The previous version remains available for rollback.":`Imported asset kept; game binding needs inspection: ${imported.bindError}`;if(imported.bound)await this.show(imported.path,()=>this.active(ticket));}
        }finally{if(this.blenderImportId===result.id)this.blenderImportId="";if(this.active(ticket)){this.busy=false;this.render();}}
      }));
      const bind = bindable.find(row => row.id === this.blenderBindThing);
      if (!editor && bind) section.append(this.button("Import and bind Blender result", async ticket => {
        if (this.blenderImportId) throw new Error("A Blender import is still running. Wait for its receipt before binding again.");
        const current = this.info;
        const currentBind = current?.things.find(row => row.id === this.blenderBindThing && row.file === current.path && !row.final);
        if (!current || current.path !== result.sourcePath || current.version !== result.sourceVersion) {
          this.blenderResult = undefined;
          this.notice = "The inspected model changed. Refresh and review the Blender result before binding.";
          this.render();
          return;
        }
        if (!currentBind) throw new Error("Choose the exact editable game thing currently wearing this model.");
        this.blenderImportId = result.id; this.busy = true; this.render();
        try {
          const imported = unwrap<{ path: string; version: string }>(await this.bridge.call("blender.import", { id: result.id, expectedGameId: result.gameId }));
          this.blenderImportedPath = imported.path;
          this.blenderImportedGameId = result.gameId;
          // The native result is consumed by import even when the later CAS bind refuses.
          // Clear its review card so a stale id cannot be submitted a second time.
          if (this.blenderResult?.id === result.id) this.blenderResult = undefined;
          const latest = this.info;
          if (!this.active(ticket) || !latest || latest.gameId !== result.gameId || latest.path !== result.sourcePath || latest.version !== result.sourceVersion) {
            if (this.active(ticket)) {
              this.notice = "The inspected model changed while importing. The asset was kept; review it before binding.";
              this.render();
            }
            return;
          }
          try {
            const bound = unwrap<{ path: string; version: string }>(await this.bridge.call("model.replace", {
              expectedGameId: result.gameId, path: current.path, expectedVersion: current.version,
              thing: currentBind.id, expectedThingsVersion: current.thingsVersion, source: imported.path,
              expectedSourceVersion: imported.version,
            }));
            if (this.blenderResult?.id === result.id) this.blenderResult = undefined;
            if (this.active(ticket)) { this.notice = "Blender result bound to the selected game thing. The previous model remains available for rollback."; await this.show(bound.path, () => this.active(ticket)); }
          } catch (error) {
            if (this.active(ticket)) this.notice = `Imported asset kept; game binding needs inspection: ${error instanceof Error ? error.message : String(error)}`;
          }
        } catch (error) {
          if (this.blenderResult?.id === result.id) this.blenderResult = undefined;
          throw error;
        } finally {
          if (this.blenderImportId === result.id) this.blenderImportId = "";
          if (this.active(ticket)) this.busy = false;
          if (!this.disposed) this.render();
        }
      }));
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
          if (this.active(ticket)) { this.blenderResult = { ...restored, sourcePath: restored.sourcePath, gameId: info.gameId }; this.notice = "Restored for review only. Inspect the report and existing assets, then explicitly import. No job was rerun."; }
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
    section.open = this.busy || !!result || !!inspection || !!this.blenderImportId || !!this.blenderImportedPath || this.blenderHistory.length > 0 || this.blenderStored.length > 0 || this.blenderEditors.length > 0 || this.editorStorage.length>0;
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
        if (item.status === "applied" && (item.after === info.path || item.before === info.path || item.originalPath === info.path)) history.append(this.button(item.after === info.path || item.originalPath === info.path ? "Roll back game thing" : "Reconcile rollback receipt", async ticket => {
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
