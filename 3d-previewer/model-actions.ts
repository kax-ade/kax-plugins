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
  constructor(private readonly bridge: Bridge, private readonly show: (path: string, current: () => boolean) => Promise<unknown>) {
    this.host.className = "model-actions";
    this.host.setAttribute("aria-label", "Game model actions");
    this.host.hidden = true;
  }
  async select(path: string) {
    ++this.ticket;
    this.path = path;
    this.info = undefined;
    this.notice = "";
    this.busy = false;
    this.sourcePath = this.sourceKey = this.mapping = this.thing = "";
    this.selected.clear();
    this.host.hidden = !path.endsWith(".glb");
    this.render();
    if (!this.host.hidden && !this.disposed) await this.load();
  }
  deactivate() { ++this.ticket; this.path = ""; this.info = undefined; this.busy = false; this.host.hidden = true; }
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
  }
}
