export type EvidenceBridge = { call(method: string, params: unknown): Promise<unknown> };
export type SpotMark = { kind: "point"; x: number; y: number } | { kind: "rectangle"; x: number; y: number; width: number; height: number };
export type SpotReceipt = { id: string; capturedAt: number; elapsedMs: number; representation: string; gameClock?: { timeMs: number }; film?: { basis: string; pickedId: string; frames: { id: string; offsetMs: number }[] }; image: { width: number; height: number; mime: string; sha256: string }; source: { resources?: { path: string; sha256: string }[]; settings?: string; kind: string; runId?: string; revision?: string; entry?: string; path?: string; association?: string } };
type Pixels = { receipt: SpotReceipt; bytes: ArrayBuffer; stopped?: boolean; problem?: string; url: string };
type Draft = { document: { id: string; kind: "frame" | "comment" | "comparison"; text: string; mark?: SpotMark; attachments: SpotReceipt[] }; revision: number; saved: boolean };
const clamp = (value: number) => Math.max(0, Math.min(1, value));
/** Client coordinates map to the actual image content box, including scroll and CSS scaling. */
export function spotCoordinate(rect: Pick<DOMRect, "left" | "top" | "width" | "height">, x: number, y: number): { x: number; y: number } | undefined {
  if (![rect.left, rect.top, rect.width, rect.height, x, y].every(Number.isFinite) || rect.width <= 0 || rect.height <= 0
    || x < rect.left || y < rect.top || x > rect.left + rect.width || y > rect.top + rect.height) return undefined;
  return { x: clamp((x - rect.left) / rect.width), y: clamp((y - rect.top) / rect.height) };
}
export function receiptLabel(receipt: SpotReceipt): string {
  const source = receipt.source;
  const time = receipt.gameClock ? `${(receipt.gameClock.timeMs / 1000).toFixed(2)} s game-reported time` : `${Math.round(receipt.elapsedMs)} ms host elapsed`;
  return `${receipt.image.width} × ${receipt.image.height} · ${receipt.representation}\n${new Date(receipt.capturedAt).toLocaleString()} · ${time}${source.kind === "native-game" ? " · replay unavailable" : ""}\n${source.kind === "native-game" ? `Run ${source.runId}\nBuild ${source.revision}\n${source.entry}` : source.kind === "image" ? `${source.path}\nRevision ${source.revision}` : `Model view · viewer-supplied association, unverified\n${source.resources?.map(r => `${r.path} · ${r.sha256}`).join("\n") ?? ""}\nView settings (unverified): ${source.settings ?? "unavailable"}`}`;
}

/** Bounded annotation UI. All authority, sealing, saving, review and composer mutation stay in host. */
export class SpotEvidenceView {
  readonly root: HTMLElement;
  private readonly document: Document;
  private readonly win: Window & typeof globalThis;
  private readonly bridge: EvidenceBridge;
  private images = new Map<string, Pixels>();
  private selected: string[] = [];
  private currentStill?: string;
  private filmId?: string;
  private history: SpotReceipt[] = [];
  private draft?: Draft;
  private mark?: SpotMark;
  private dirty = false;
  private busy = false;
  private disposed = false;
  private epoch = 0;
  private operation = 0;
  private recordingVersion = 0;
  private uncertain = false;
  private frameOnly = false;
  private available = false;
  private running = false;
  private beforeId?: string;
  private afterId?: string;
  private mode: "point" | "rectangle" = "point";
  private pointerStart?: { x: number; y: number };
  readonly sourceKind: "native-game" | "image" | "model-view";
  constructor(host: HTMLElement, bridge: EvidenceBridge, sourceKind: "native-game" | "image" | "model-view" = "native-game") {
    this.sourceKind = sourceKind; this.document = host.ownerDocument; this.win = this.document.defaultView!; this.bridge = bridge;
    this.root = this.document.createElement("section"); this.root.className = "spot-evidence";
    this.root.innerHTML = `<div class="spot-tools"><button type="button" data-spot="comment">Comment on a spot</button><button type="button" data-spot="frame">Save a game frame</button><label><input type="checkbox" data-spot="record"> Keep recent frames</label><button type="button" data-spot="shelf">Saved evidence</button><button type="button" data-spot="outbox">Pending drafts</button></div>
      <p class="spot-status" role="status">Earlier frames are unavailable until you enable recent frames.</p><p class="spot-problem" role="alert" hidden></p>
      <div class="spot-stop" hidden><p>Stop is unconfirmed. This is a valid still; the game may still be running. Annotation is unavailable until stopping is confirmed.</p><button type="button" data-spot="retry">Retry stop</button><button type="button" data-spot="save-still">Save still</button><button type="button" data-spot="discard-still">Discard still</button></div>
      <section class="spot-editor" aria-label="Spot comment" hidden><div class="spot-heading"><h2>Selected evidence</h2><button type="button" data-spot="close">Close annotation</button></div><p class="spot-custody">Local profile custody · not relay verified</p>
      <label class="spot-history" hidden>Recent frame <input type="range" min="0" value="0" step="1" data-spot="scrub"><span class="spot-history-label"></span></label>
      <div class="spot-images"></div><div class="spot-mark-tools"><label>Mark <select data-spot="mode"><option value="point">Point</option><option value="rectangle">Rectangle</option></select></label><button type="button" data-spot="clear-mark">Clear mark</button><span>Click a point or drag a rectangle on the still.</span></div>
      <label class="spot-comment-label">Your comment<textarea data-spot="text" maxlength="8192" rows="4" placeholder="What should change at this spot?"></textarea></label>
      <div class="spot-actions"><button type="button" data-spot="save-comment">Save comment</button><button type="button" data-spot="save-frame">Save frame</button><button type="button" data-spot="save-comparison">Save comparison</button><button type="button" data-spot="reverse">Reverse Before / After</button><button type="button" class="primary" data-spot="prepare">Prepare comment</button></div>
      <p class="spot-saved" role="status">Unsaved</p></section>
      <div class="spot-close-review" role="alertdialog" aria-label="Unsaved evidence" hidden><p>Save your evidence before closing?</p><button type="button" data-spot="close-save">Save</button><button type="button" data-spot="close-discard">Discard</button><button type="button" data-spot="close-keep">Keep editing</button></div>
      <section class="spot-shelf" aria-label="Saved evidence" hidden><h2>Saved evidence</h2><p>Choose retained pixels for Before and After. Different revisions and views remain labelled.</p><ul></ul></section><section class="spot-outbox" aria-label="Retained evidence drafts" hidden><h2>Retained evidence drafts</h2><p>These entries never send or reinsert themselves. Inspect or copy their exact text, or discard after clearing any open destination draft.</p><ul></ul></section>`;
    if (sourceKind !== "native-game") {
      this.get("frame").textContent = "Save still";
      this.get("record").closest("label")!.hidden = true;
      this.status(sourceKind === "image" ? "Comment on the exact displayed image pixels." : "Model view pixels are supplied by this viewer. Resource association and settings are unverified.");
    }
    host.append(this.root);
    this.root.addEventListener("click", event => {
      const button = (event.target as Element).closest<HTMLButtonElement>("button[data-spot]");
      if (button && !button.disabled) void this.action(button.dataset.spot!);
    });
    this.get<HTMLInputElement>("record").addEventListener("change", () => { this.recordingVersion++; void this.work(async () => {
      const value = await this.call<{ recording: boolean }>("evidence.history", { enabled: this.get<HTMLInputElement>("record").checked });
      this.get<HTMLInputElement>("record").checked = value.recording;
      this.status(value.recording ? "Sampling recent game frames · up to 15 per second, 150 frames, shared 48 MiB budget. Slows down when busy; gaps remain visible." : "Recent frame sampling is off. Retained frames do not expire with time.");
    }); });
    this.get<HTMLSelectElement>("mode").addEventListener("change", () => { this.mode = this.get<HTMLSelectElement>("mode").value === "rectangle" ? "rectangle" : "point"; });
    this.get<HTMLTextAreaElement>("text").addEventListener("input", () => this.changed());
    this.get<HTMLInputElement>("scrub").addEventListener("change", () => { void this.work(() => this.scrub(Number(this.get<HTMLInputElement>("scrub").value))); });
    this.root.addEventListener("keydown", event => { if (event.key === "Escape") { event.preventDefault(); this.requestClose(); } });
  }
  private get<T extends HTMLElement = HTMLElement>(name: string): T { return this.root.querySelector<T>(`[data-spot="${name}"]`)!; }
  private section(name: string): HTMLElement { return this.root.querySelector<HTMLElement>(`.spot-${name}`)!; }
  private status(text: string): void { this.section("status").textContent = text; }
  private problem(error?: unknown): void { const element = this.section("problem"); element.hidden = !error; element.textContent = error ? error instanceof Error ? error.message : String(error) : ""; }
  private current(epoch: number): boolean { return !this.disposed && this.available && this.epoch === epoch; }
  private check(epoch: number): void { if (!this.current(epoch)) throw new Error("Evidence context changed"); }
  private async call<T>(method: string, params: unknown = {}): Promise<T> {
    const epoch = this.epoch;
    this.check(epoch);
    const answer = await this.bridge.call(method, params) as { ok?: boolean; value?: T; error?: { message?: string } };
    this.check(epoch);
    if (!answer?.ok) throw new Error(answer?.error?.message ?? "Evidence is unavailable in this context");
    return answer.value as T;
  }
  private async work(task: () => Promise<void>): Promise<void> {
    if (this.busy || this.disposed || !this.available) return;
    const epoch = this.epoch;
    const operation = ++this.operation;
    this.busy = true; this.problem(); this.updateButtons();
    try { await task(); } catch (error) { if (this.current(epoch)) this.problem(error); }
    finally { if (operation === this.operation) { this.busy = false; if (!this.disposed) this.updateButtons(); } }
  }
  setAvailable(evidence: boolean, running: boolean, reason?: string): void {
    if (this.running && !running) this.recordingVersion++;
    if (!evidence && this.available) {
      this.reset();
    }
    this.available = evidence; this.running = running;
    for (const name of ["comment", "frame", "record"]) this.get<HTMLButtonElement>(name).disabled = !evidence || !running || this.busy;
    for (const name of ["shelf", "outbox"]) this.get<HTMLButtonElement>(name).disabled = !evidence || this.busy;
    if (!evidence && reason) this.status(reason);
    if (!running) this.get<HTMLInputElement>("record").checked = false;
  }
  async refresh(): Promise<void> {
    if (this.disposed || !this.get<HTMLInputElement>("record").checked) return;
    const epoch = this.epoch, recordingVersion = this.recordingVersion;
    try {
      const value = await this.call<{ recording: boolean; problem?: string }>("evidence.history");
      if (!this.current(epoch) || !this.running || recordingVersion !== this.recordingVersion) return;
      this.get<HTMLInputElement>("record").checked = value.recording;
      if (value.problem) this.status(`A sampled frame was skipped: ${value.problem}`);
      else if (!value.recording) this.status("Recent frame recording stopped.");
    } catch { if (this.current(epoch) && recordingVersion === this.recordingVersion) { this.get<HTMLInputElement>("record").checked = false; this.status("Recording stopped: evidence authorization is unavailable."); } }
  }
  private pixels(answer: unknown): Pixels | undefined {
    if (this.disposed) return undefined;
    const value = answer as { ok?: boolean; error?: { message?: string }; value?: { cancelled?: boolean }; bytes?: ArrayBuffer; receipt?: SpotReceipt; stopped?: boolean; problem?: string };
    if (value?.ok === false) throw new Error(value.error?.message ?? "Evidence pixels are unavailable");
    if (value?.ok && value.value?.cancelled) return undefined;
    if (!value?.receipt || !(value.bytes instanceof ArrayBuffer) || value.bytes.byteLength > 16 * 1024 * 1024 || !["image/png", "image/jpeg", "image/webp"].includes(value.receipt.image.mime)
      || !value.receipt.id || ![value.receipt.image.width, value.receipt.image.height].every(n => Number.isInteger(n) && n > 0 && n <= 8192)) throw new Error("Invalid evidence pixels");
    const prior = this.images.get(value.receipt.id); if (prior) { prior.stopped = value.stopped; prior.problem = value.problem; return prior; }
    const pixels = { receipt: value.receipt, bytes: value.bytes, stopped: value.stopped, problem: value.problem,
      url: this.win.URL.createObjectURL(new this.win.Blob([value.bytes], { type: value.receipt.image.mime })) };
    this.images.set(pixels.receipt.id, pixels); return pixels;
  }
  private async readPixels(method: string, params: unknown, epoch = this.epoch): Promise<Pixels | undefined> {
    const answer = await this.bridge.call(method, params);
    this.check(epoch);
    return this.pixels(answer);
  }
  private async action(action: string): Promise<void> {
    if (action === "close") { this.requestClose(); return; }
    if (action === "close-keep") { this.section("close-review").hidden = true; return; }
    if (action === "close-discard") { await this.work(async () => { await this.call("evidence.discard"); await this.hideEditor(); }); return; }
    await this.work(async () => {
      if (action === "comment" || action === "frame" || action === "retry") {
        if (this.uncertain && action !== "retry") throw new Error("Confirm the pending stop before selecting other evidence.");
        if (this.dirty) throw new Error("Save or close the current annotation first.");
        let epoch = this.epoch;
        if (action !== "retry") { await this.hideEditor(); epoch = this.epoch; }
        this.check(epoch);
        const image = await this.readPixels(action === "comment" ? "evidence.comment" : action === "retry" ? "evidence.retryStop" : "evidence.capture", {}, epoch);
        if (!image) return;
        this.beforeId = undefined; this.afterId = undefined; this.frameOnly = action === "frame";
        this.currentStill = image.receipt.id; this.selected = [image.receipt.id]; this.draft = undefined; this.mark = undefined;
        this.get<HTMLTextAreaElement>("text").value = "";
        this.uncertain = action !== "frame" && image.stopped !== true;
        this.section("stop").hidden = !this.uncertain; this.section("editor").hidden = this.uncertain;
        this.get<HTMLInputElement>("record").checked = false;
        this.recordingVersion++;
        if (this.uncertain) { this.problem(image.problem ?? "Game stop was not confirmed"); return; }
        const recent = this.sourceKind === "native-game" ? await this.call<{ receipts: SpotReceipt[] }>("evidence.history") : { receipts: [] };
        this.check(epoch);
        this.history = recent.receipts; this.renderHistory(); this.showImages(); this.changed();
        this.section("editor").scrollIntoView?.({ block: "start" }); return;
      }
      if (action === "discard-still") {
        const id = this.currentStill; this.currentStill = undefined; this.selected = [];
        if (id) await this.release(id);
        return;
      }
      if (action === "save-still") { await this.save("frame"); this.status("Still saved. The game stop remains unconfirmed."); return; }
      if (action === "clear-mark") { this.mark = undefined; this.drawMark(); this.changed(); return; }
      if (action === "reverse") { [this.beforeId, this.afterId] = [this.afterId, this.beforeId]; this.selected.reverse(); this.showImages(); this.changed(); return; }
      if (action === "save-comment" || action === "save-frame" || action === "save-comparison" || action === "close-save") {
        await this.save(action === "save-frame" || action === "close-save" && this.frameOnly ? "frame" : action === "save-comparison" || this.selected.length === 2 ? "comparison" : "comment", action === "close-save"); return;
      }
      if (action === "prepare") {
        await this.syncDraft(this.selected.length === 2 ? "comparison" : "comment");
        const result = await this.call<{ status: string; problem?: string; sessionId?: string }>("evidence.prepare");
        this.status(result.status === "inserted" ? `Unsent draft prepared in ${result.sessionId}. Review it there and use Send.` : result.problem ?? result.status); return;
      }
      if (action === "shelf") { await this.shelf(); return; }
      if (action === "outbox") { await this.outbox(); return; }
    });
  }
  private changed(): void { this.dirty = true; this.section("saved").textContent = "Unsaved"; this.updateButtons(); }
  private updateButtons(): void {
    for (const name of ["comment", "frame", "record"]) this.get<HTMLButtonElement>(name).disabled = !this.available || !this.running || this.busy;
    for (const name of ["shelf", "outbox"]) this.get<HTMLButtonElement>(name).disabled = !this.available || this.busy;
    const choosingComparison = !!this.beforeId || !!this.afterId;
    this.section("comment-label").hidden = this.frameOnly;
    this.get<HTMLButtonElement>("save-comment").hidden = this.frameOnly;
    this.get<HTMLButtonElement>("prepare").hidden = this.frameOnly;

    for (const button of this.root.querySelectorAll<HTMLButtonElement>(".spot-editor button,.spot-stop button,.spot-shelf button,.spot-outbox button")) button.disabled = this.busy || !this.available;
    const actionDisabled = this.busy || !this.available;
    for (const name of ["save-still", "discard-still"]) this.get<HTMLButtonElement>(name).disabled = actionDisabled || !this.currentStill;
    this.get<HTMLButtonElement>("save-comparison").disabled = actionDisabled || this.selected.length !== 2;
    this.get<HTMLButtonElement>("reverse").disabled = actionDisabled || this.selected.length !== 2;
    this.get<HTMLButtonElement>("save-frame").disabled = actionDisabled || this.selected.length !== 1 || !!this.mark || !!this.get<HTMLTextAreaElement>("text").value || choosingComparison;
    this.get<HTMLButtonElement>("save-comment").disabled = actionDisabled || this.selected.length !== 1 || choosingComparison;
    this.get<HTMLButtonElement>("prepare").disabled = actionDisabled || !this.selected.length || this.uncertain || choosingComparison && this.selected.length !== 2;
    this.section("mark-tools").hidden = this.selected.length !== 1 || this.frameOnly || choosingComparison;
  }
  private showImages(): void {
    const container = this.section("images"); container.replaceChildren(); container.classList.toggle("spot-comparison", this.selected.length === 2);
    for (const [index, id] of this.selected.entries()) {
      const pixels = this.images.get(id); if (!pixels) continue;
      const figure = this.document.createElement("figure"), caption = this.document.createElement("figcaption");
      caption.textContent = `${this.selected.length === 2 ? index === 0 ? "Before\n" : "After\n" : ""}${receiptLabel(pixels.receipt)}`;
      const viewport = this.document.createElement("div"); viewport.className = "spot-image-scroll";
      const content = this.document.createElement("div"); content.className = "spot-image-content";
      const image = this.document.createElement("img"); image.src = pixels.url; image.alt = this.selected.length === 2 ? index === 0 ? "Before retained evidence" : "After retained evidence" : "Still to annotate";
      image.width = pixels.receipt.image.width; image.height = pixels.receipt.image.height; image.draggable = false;
      content.append(image); viewport.append(content); figure.append(caption, viewport); container.append(figure);
      if (this.selected.length === 1 && !this.frameOnly && !this.beforeId && !this.afterId) {
        content.tabIndex = 0; content.setAttribute("aria-label", "Annotate still: click a point, drag a rectangle, or use arrow keys to move a point");
        content.addEventListener("pointerdown", event => { const point = spotCoordinate(image.getBoundingClientRect(), event.clientX, event.clientY); if (point) { event.preventDefault(); this.pointerStart = point; content.setPointerCapture?.(event.pointerId); } });
        content.addEventListener("pointerup", event => {
          const start = this.pointerStart; this.pointerStart = undefined;
          const end = spotCoordinate(image.getBoundingClientRect(), event.clientX, event.clientY);
          if (!start || !end) return;
          if (this.mode === "point") this.mark = { kind: "point", ...end };
          else { const width = Math.abs(end.x - start.x), height = Math.abs(end.y - start.y); if (!width || !height) return; this.mark = { kind: "rectangle", x: Math.min(start.x, end.x), y: Math.min(start.y, end.y), width, height }; }
          this.drawMark(); this.changed();
        });
        content.addEventListener("keydown", event => { const direction = { ArrowLeft: [-.01, 0], ArrowRight: [.01, 0], ArrowUp: [0, -.01], ArrowDown: [0, .01] }[event.key];
          if (!direction) return; event.preventDefault(); this.mark = { kind: "point", x: clamp((this.mark?.x ?? .5) + direction[0]), y: clamp((this.mark?.y ?? .5) + direction[1]) }; this.drawMark(); this.changed(); });
      }
    }
    if (this.filmId) {
      const pixels = this.images.get(this.filmId);
      if (pixels) {
        const figure = this.document.createElement("figure"), caption = this.document.createElement("figcaption"), image = this.document.createElement("img");
        caption.textContent = `Sampled contact sheet · ${pixels.receipt.film?.frames.length ?? 0} retained frames · ${pixels.receipt.film?.basis ?? "time unavailable"}\nOffsets are relative to the selected frame. Replay unavailable.`;
        image.src = pixels.url; image.alt = "Sampled contact sheet around the selected frame"; image.width = pixels.receipt.image.width; image.height = pixels.receipt.image.height;
        figure.className = "spot-film-sheet"; figure.append(caption, image); container.append(figure);
      }
    }
    this.drawMark(); this.updateButtons();
  }
  private drawMark(): void {
    this.root.querySelector(".spot-image-content svg")?.remove();
    if (!this.mark || this.selected.length !== 1) return;
    const parent = this.root.querySelector(".spot-image-content"); if (!parent) return;
    const svg = this.document.createElementNS("http://www.w3.org/2000/svg", "svg"); svg.setAttribute("viewBox", "0 0 1000 1000"); svg.setAttribute("preserveAspectRatio", "none"); svg.setAttribute("aria-label", "Annotation overlay");
    const shape = this.document.createElementNS("http://www.w3.org/2000/svg", this.mark.kind === "point" ? "circle" : "rect");
    if (this.mark.kind === "point") { shape.setAttribute("cx", String(this.mark.x * 1000)); shape.setAttribute("cy", String(this.mark.y * 1000)); shape.setAttribute("r", "15"); }
    else for (const name of ["x", "y", "width", "height"] as const) shape.setAttribute(name, String(this.mark[name] * 1000));
    shape.setAttribute("vector-effect", "non-scaling-stroke"); svg.append(shape); parent.append(svg);
  }
  private renderHistory(): void {
    const frames = [...this.history, ...(this.currentStill ? [this.images.get(this.currentStill)!.receipt] : [])];
    this.section("history").hidden = frames.length < 2;
    const slider = this.get<HTMLInputElement>("scrub"); slider.max = String(Math.max(0, frames.length - 1)); slider.value = slider.max;
    this.section("history-label").textContent = frames.length < 2 ? "Earlier frames unavailable" : "Actual sampled frames; gaps remain visible in elapsed times.";
  }
  private async scrub(index: number): Promise<void> {
    const epoch = this.epoch;
    if (this.dirty && (this.mark || this.get<HTMLTextAreaElement>("text").value)) throw new Error("Save or discard this annotation before selecting another frame.");
    const receipt = [...this.history, ...(this.currentStill ? [this.images.get(this.currentStill)!.receipt] : [])][index]; if (!receipt) return;
    if (!this.images.has(receipt.id)) await this.readPixels("evidence.select", { id: receipt.id }, epoch);
    this.check(epoch);
    const previous = this.selected[0], previousFilm = this.filmId; this.selected = [receipt.id]; this.filmId = undefined;
    this.mark = undefined; this.draft = undefined; this.showImages(); this.changed();
    this.section("history-label").textContent = `${receipt.gameClock ? `${(receipt.gameClock.timeMs / 1000).toFixed(2)} s game-reported time` : `${Math.round(receipt.elapsedMs)} ms host elapsed`} · ${receipt.image.width} × ${receipt.image.height} · ${receipt.representation} · replay unavailable`;
    if (previousFilm) await this.release(previousFilm);
    if (previous && previous !== this.currentStill && previous !== receipt.id) await this.release(previous);
    this.check(epoch);
    if (!this.frameOnly && receipt.id !== this.currentStill) {
      const sheet = await this.readPixels("evidence.film", { id: receipt.id }, epoch);
      this.filmId = sheet?.receipt.id;
      this.showImages();
    }
  }
  private async syncDraft(kind: Draft["document"]["kind"]): Promise<void> {
    const epoch = this.epoch;
    if (!this.selected.length || kind === "comparison" && this.selected.length !== 2) throw new Error("Choose retained evidence first.");
    const text = this.get<HTMLTextAreaElement>("text").value, mark = kind === "comment" ? this.mark : undefined;
    const state = await this.call<{ draft?: Draft }>("evidence.state");
    this.check(epoch);
    const same = state.draft && this.draft?.document.id === state.draft.document.id && state.draft.document.kind === kind
      && JSON.stringify(state.draft.document.attachments.map(r => r.id)) === JSON.stringify([...this.selected, ...(kind === "comment" && this.filmId ? [this.filmId] : [])]);
    if (same && state.draft!.document.text === text && JSON.stringify(state.draft!.document.mark) === JSON.stringify(mark)) { this.draft = state.draft; return; }
    const result = same ? await this.call<{ draft: Draft }>("evidence.edit", { text, ...(mark ? { mark } : {}) })
      : await this.call<{ draft?: Draft; cancelled?: boolean }>("evidence.begin", { kind, ids: [...this.selected, ...(kind === "comment" && this.filmId ? [this.filmId] : [])], text, ...(mark ? { mark } : {}) });
    this.check(epoch);
    if (!("draft" in result) || !result.draft) throw new Error("Evidence review was cancelled");
    this.draft = result.draft;
  }
  private async save(kind: Draft["document"]["kind"], closeAfterSave = false): Promise<void> {
    const epoch = this.epoch;
    const text = this.get<HTMLTextAreaElement>("text").value, mark = JSON.stringify(this.mark), selected = this.selected.join();
    await this.syncDraft(kind);
    this.check(epoch);
    const result = await this.call<{ status: string; draft: Draft }>("evidence.save");
    this.check(epoch);
    this.draft = result.draft;
    this.dirty = result.status !== "saved" || text !== this.get<HTMLTextAreaElement>("text").value || mark !== JSON.stringify(this.mark) || selected !== this.selected.join();
    this.section("saved").textContent = this.dirty ? "Newer edits are unsaved" : "Saved";
    if (closeAfterSave && !this.dirty) await this.hideEditor();
  }
  private requestClose(): void { if (this.busy) { this.status("Wait for the current evidence action before closing."); return; } if (this.dirty) this.section("close-review").hidden = false; else void this.work(() => this.hideEditor()); }
  private async hideEditor(): Promise<void> {
    this.epoch++;
    const ids = [...this.images.keys()];
    for (const image of this.images.values()) this.win.URL.revokeObjectURL(image.url);
    this.images.clear(); this.currentStill = undefined; this.filmId = undefined; this.beforeId = undefined; this.afterId = undefined; this.history = [];
    this.section("editor").hidden = true; this.section("close-review").hidden = true; this.section("images").replaceChildren();
    this.get<HTMLTextAreaElement>("text").value = ""; this.dirty = false; this.mark = undefined; this.draft = undefined; this.selected = [];
    const epoch = this.epoch, released = await Promise.allSettled(ids.map(id => this.call("evidence.release", { id })));
    const failed = released.find(result => result.status === "rejected");
    if (failed?.status === "rejected" && this.current(epoch)) this.problem(failed.reason);
  }
  private async release(id: string): Promise<void> {
    const image = this.images.get(id);
    try { await this.call("evidence.release", { id }); }
    finally { if (image) this.win.URL.revokeObjectURL(image.url); if (this.images.get(id) === image) this.images.delete(id); }
  }
  private async shelf(): Promise<void> {
    const epoch = this.epoch;
    const rows = await this.call<{ document: Draft["document"]; revision: number }[]>("evidence.list"), list = this.section("shelf").querySelector("ul")!;
    this.check(epoch);
    list.replaceChildren(); this.section("shelf").hidden = false;
    if (!rows.length) { list.textContent = "No saved evidence in this authorized profile and workspace."; return; }
    for (const row of rows) {
      const item = this.document.createElement("li"), label = this.document.createElement("p"); label.textContent = `${row.document.kind} · ${row.document.text || row.document.id}`; item.append(label);
      for (const action of ["Open", "Use as Before", "Use as After", "Delete"] as const) {
        const button = this.document.createElement("button"); button.type = "button"; button.textContent = action;
        button.addEventListener("click", () => { void this.work(async () => {
          const actionEpoch = this.epoch;
          this.check(actionEpoch);
          if (this.uncertain && action !== "Delete") throw new Error("Confirm the pending stop before selecting other evidence.");
          if (this.dirty && !((action === "Use as Before" || action === "Use as After") && (this.beforeId || this.afterId) && !this.mark && !this.get<HTMLTextAreaElement>("text").value)) throw new Error("Save or discard the current annotation first.");
          if (action === "Delete") { await this.call("evidence.delete", { id: row.document.id, revision: row.revision }); await this.shelf(); return; }
          if (action === "Open") {
            const result = await this.call<{ opened: boolean; draft?: Draft }>("evidence.reopen", { id: row.document.id });
            this.check(actionEpoch);
            if (!result.opened || !result.draft) return; this.beforeId = undefined; this.afterId = undefined; this.frameOnly = result.draft.document.kind === "frame"; this.draft = result.draft; this.filmId = result.draft.document.attachments.find(r => r.representation === "film-sheet")?.id; this.selected = result.draft.document.attachments.filter(r => r.representation !== "film-sheet").map(r => r.id);
            this.mark = result.draft.document.mark; this.get<HTMLTextAreaElement>("text").value = result.draft.document.text; this.dirty = false; this.section("saved").textContent = "Saved";
          } else {
            if (row.document.attachments.length !== 1) throw new Error("Choose a saved frame or single-image comment for each comparison side.");
            const receipts = await this.call<SpotReceipt[]>("evidence.retainSaved", { id: row.document.id }); if (!receipts.length) return;
            this.check(actionEpoch);
            const id = receipts[0].id;
            if (action === "Use as Before" ? this.afterId === id : this.beforeId === id) throw new Error("Choose two distinct retained captures.");
            if (action === "Use as Before") this.beforeId = id; else this.afterId = id;
            this.selected = this.beforeId && this.afterId ? [this.beforeId, this.afterId] : [id];
            this.frameOnly = false; this.draft = undefined; this.mark = undefined; this.changed();
            this.section("history").hidden = true;
            this.status(this.beforeId && this.afterId ? "Before and After are selected. Their view and revision labels remain separate." : `${action === "Use as Before" ? "Before" : "After"} selected. Choose the other side from Saved evidence.`);
          }
          this.currentStill = undefined; this.history = [];
          this.section("history").hidden = true;
            for (const id of [...this.images.keys()]) if (!this.selected.includes(id) && id !== this.filmId) { await this.release(id); this.check(actionEpoch); }
            for (const id of [...this.selected, ...(this.filmId ? [this.filmId] : [])]) if (!this.images.has(id)) { await this.readPixels("evidence.select", { id }, actionEpoch); }
          this.check(actionEpoch);
          this.section("editor").hidden = false; this.showImages();
        }); }); item.append(button);
      }
      list.append(item);
    }
  }
  private async outbox(): Promise<void> {
    const epoch = this.epoch;
    const rows = await this.call<{ id: string; status: string; sessionId: string; text: string; attachments?: { id: string; name?: string }[] }[]>("evidence.outbox"), list = this.section("outbox").querySelector("ul")!;
    this.check(epoch);
    list.replaceChildren(); this.section("outbox").hidden = false;
    if (!rows.length) list.textContent = "No retained draft operations in this scope.";
    for (const row of rows) {
      const item = this.document.createElement("li"), label = this.document.createElement("p"), text = this.document.createElement("textarea");
      label.textContent = `${row.status} · ${row.sessionId}`; text.readOnly = true; text.value = row.text; text.setAttribute("aria-label", "Retained unsent text to inspect or copy"); item.append(label, text);
      for (const attachment of row.attachments ?? []) { const note = this.document.createElement("p"); note.textContent = `Retained attachment: ${attachment.name ?? attachment.id}. Inspect evidence to review its content and download its retained original.`; item.append(note); }
      const inspect = this.document.createElement("button"); inspect.textContent = "Inspect evidence"; inspect.addEventListener("click", () => { void this.work(async () => { this.check(epoch); await this.call("evidence.inspectOperation", { id: row.id }); }); });
      const discard = this.document.createElement("button"); discard.textContent = "Discard retained operation"; discard.addEventListener("click", () => { void this.work(async () => { this.check(epoch); await this.call("evidence.discardOperation", { id: row.id }); this.check(epoch); await this.outbox(); }); });
      item.append(inspect, discard); list.append(item);
    }
  }
  reset(): void {
    if (this.disposed) return;
    this.operation++; this.busy = false; this.recordingVersion++;
    this.epoch++;
    const ids = [...this.images.keys()];
    for (const id of ids) void this.bridge.call("evidence.release", { id }).catch(() => undefined);
    for (const image of this.images.values()) this.win.URL.revokeObjectURL(image.url);
    this.images.clear(); this.selected = []; this.currentStill = undefined; this.filmId = undefined; this.history = []; this.draft = undefined; this.mark = undefined; this.dirty = false;
    for (const name of ["editor", "stop", "shelf", "outbox", "close-review"]) this.section(name).hidden = true;
    this.section("images").replaceChildren(); this.get<HTMLTextAreaElement>("text").value = "";
    this.section("shelf").querySelector("ul")!.replaceChildren(); this.section("outbox").querySelector("ul")!.replaceChildren();
    this.beforeId = undefined; this.afterId = undefined; this.uncertain = false; this.pointerStart = undefined;
    this.updateButtons();
  }
  dispose(): void { this.reset(); this.disposed = true; }
}
