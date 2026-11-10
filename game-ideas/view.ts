import { CHECK_LABELS, FIELD_LABELS, MAX_IMAGE_BYTES, checkCurrent, type Brief, type Idea } from "./model.js";

export interface IdeasBridge {
  connect(): Promise<void>;
  call(method: string, params?: unknown): Promise<unknown>;
  callBinary(method: string, bytes: Uint8Array, params?: unknown): Promise<unknown>;
}
type Draft = { title: string; engine: Idea["engine"]; brief: Brief; references: Idea["references"] };
type Summary = Pick<Idea, "id" | "title" | "engine">;
export class IdeasView {
  private idea?: Idea;
  private summaries: Summary[] = [];
  private busy = false;
  private error = "";
  private disposed = false;
  private generation = 0;
  private urls: string[] = [];
  private draft?: Draft;
  private recoveries = new Map<string, Draft>();
  private chatText = "";
  private chatDrafts = new Map<string, string>();
  private deleting = false;

  constructor(private readonly root: HTMLElement, private readonly bridge: IdeasBridge) {}
  private async call<T>(method: string, params: unknown = {}): Promise<T> {
    const raw = await this.bridge.call(`ideas.${method}`, params) as { bytes?: ArrayBuffer; ok?: boolean; value?: T; error?: string };
    const result = raw.bytes ? JSON.parse(new TextDecoder().decode(raw.bytes)) as typeof raw : raw;
    if (!result.ok) throw new Error(result.error || "The idea action could not be completed.");
    return result.value as T;
  }
  async start(): Promise<void> {
    await this.bridge.connect();
    await this.action(async () => { this.summaries = await this.call("list"); });
  }
  dispose(): void { this.disposed = true; this.generation++; this.clearImages(); this.root.replaceChildren(); }
  private clearImages(): void { this.urls.forEach(url => URL.revokeObjectURL(url)); this.urls = []; }
  private setIdea(idea: Idea): void {
    if (this.idea?.id !== idea.id) this.deleting = false;
    this.idea = idea;
    this.draft = structuredClone({ title: idea.title, engine: idea.engine, brief: idea.brief, references: idea.references });
  }
  private async action(operation: () => Promise<void>): Promise<void> {
    if (this.busy || this.disposed) return;
    this.busy = true; this.error = ""; this.render();
    try { await operation(); }
    catch (error) { this.error = error instanceof Error ? error.message : "The idea action failed."; }
    finally { this.busy = false; if (!this.disposed) this.render(); }
  }
  private current() { if (!this.idea) throw new Error("Open an idea first."); return { id: this.idea.id, expectedRevision: this.idea.revision }; }
  private async save(): Promise<void> {
    if (!this.idea || this.idea.handover?.status === "ready" || this.idea.handover?.status === "writing") return;
    this.setIdea(await this.call("save", { ...this.current(), patch: this.draft }));
    this.summaries = await this.call("list");
  }
  private element<K extends keyof HTMLElementTagNameMap>(tag: K, content?: string, className?: string): HTMLElementTagNameMap[K] {
    const node = document.createElement(tag); if (content !== undefined) node.textContent = content;
    if (className) node.className = className; return node;
  }
  private button(label: string, operation: () => Promise<void>, disabled = false): HTMLButtonElement {
    const button = this.element("button", label); button.type = "button"; button.disabled = disabled || this.busy;
    button.addEventListener("click", () => { void this.action(operation); }); return button;
  }
  private render(): void {
    this.clearImages(); const generation = ++this.generation;
    const layout = this.element("div", undefined, "ideas-layout"), sidebar = this.element("aside");
    sidebar.append(this.element("h1", "Game Ideas"), this.element("p", "Explore first. Choose a project when the design is ready."),
      this.button("New idea", async () => { await this.save(); this.setIdea(await this.call("create")); this.chatText = ""; this.summaries = await this.call("list"); }));
    for (const summary of this.summaries) {
      const button = this.button(`${summary.title} · ${summary.engine === "godot" ? "Godot" : "Web"}`, async () => {
        await this.save(); this.setIdea(await this.call("load", { id: summary.id })); this.chatText = this.chatDrafts.get(summary.id) ?? "";
      });
      button.className = "idea-link"; button.setAttribute("aria-current", String(this.idea?.id === summary.id)); sidebar.append(button);
    }
    const main = this.element("main"); layout.append(sidebar, main);
    if (this.error) { const error = this.element("p", this.error, "error"); error.setAttribute("role", "alert"); main.append(error); }
    if (this.busy) { const status = this.element("p", "Working…"); status.setAttribute("role", "status"); main.append(status); }
    const idea = this.idea, draft = this.draft;
    if (!idea || !draft) main.append(this.element("h2", "Start with a game idea"), this.element("p", "Keep the conversation, a structured brief and your reference images together, without creating game files."));
    else {
      const locked = idea.handover?.status === "ready" || idea.handover?.status === "writing";
      const title = this.element("input"); title.value = draft.title; title.maxLength = 100; title.setAttribute("aria-label", "Idea title");
      title.disabled = this.busy || locked; title.oninput = () => { draft.title = title.value; };
      const engine = this.element("select"); engine.setAttribute("aria-label", "Game engine"); engine.disabled = this.busy || locked;
      for (const [value, label] of [["godot", "Godot 4"], ["web", "Web (HTML/CSS/JavaScript)"]]) {
        const option = this.element("option", label); option.value = value!; engine.append(option);
      }
      engine.value = draft.engine; engine.onchange = () => { draft.engine = engine.value as Idea["engine"]; };
      main.append(title, engine);
      if (this.error) main.append(this.button("Reload saved idea", async () => {
        const recovered = await this.call<Idea>("load", { id: idea.id });
        if (!this.recoveries.has(idea.id)) this.recoveries.set(idea.id, structuredClone(draft));
        this.setIdea(recovered);
      }));
      if (this.recoveries.has(idea.id) && !locked) main.append(this.element("p", "Your previous brief edits are kept in this tab. Restore them to review before saving."),
        this.button("Restore my unsaved edits", async () => {
          const saved = this.draft!, recovery = this.recoveries.get(idea.id)!;
          this.draft = { ...structuredClone(recovery), references: saved.references.map(ref => {
            const previous = recovery.references.find(row => row.id === ref.id);
            return previous ? { ...ref, caption: previous.caption, inUse: previous.inUse } : ref;
          }) }; this.recoveries.delete(idea.id);
        }));
      if (this.deleting) main.append(this.element("p", "Delete this saved idea and its reference copies? Created game folders are kept."),
        this.button("Keep idea", async () => { this.deleting = false; }),
        this.button("Delete saved idea", async () => {
          await this.call("delete", this.current()); this.chatDrafts.delete(idea.id); this.recoveries.delete(idea.id);
          this.idea = undefined; this.draft = undefined; this.chatText = ""; this.deleting = false; this.summaries = await this.call("list");
        }));
      else main.append(this.button("Delete idea…", async () => { this.deleting = true; }, !!idea.pending || idea.handover?.status === "writing"));
      const columns = this.element("div", undefined, "idea-columns"), conversation = this.element("section"), board = this.element("section");
      conversation.append(this.element("h2", "Idea conversation"), this.element("p", "Uses this machine’s configured assistance model. It has no tools or project access. Images stay on the board; this assistant receives their captions only.", "hint"));
      for (const message of idea.messages) {
        const article = this.element("article", undefined, `message ${message.role}`);
        article.append(this.element("strong", message.role === "user" ? "You" : "Idea assistant"), this.element("p", message.text));
        if (message.suggestion) article.append(this.button("Apply suggested brief", async () => {
          await this.save(); this.setIdea(await this.call("apply", { ...this.current(), messageId: message.id }));
        }, locked));
        conversation.append(article);
      }
      const chat = this.element("textarea"); chat.value = this.chatText; chat.maxLength = 4000; chat.rows = 4;
      chat.placeholder = "What would you like to explore?"; chat.setAttribute("aria-label", "Idea message"); chat.disabled = this.busy || locked;
      chat.oninput = () => { this.chatText = chat.value; this.chatDrafts.set(idea.id, chat.value); };
      conversation.append(chat, this.button("Send idea message", async () => {
        await this.save();
        try { this.setIdea(await this.call("assist", { ...this.current(), mode: "chat", text: this.chatText })); this.chatText = ""; this.chatDrafts.delete(idea.id); }
        catch (error) { this.setIdea(await this.call("load", { id: idea.id })); throw error; }
      }, locked));
      const retryMessage = idea.messages.at(-1);
      if (idea.retryMessageId && retryMessage?.id === idea.retryMessageId && retryMessage.role === "user") {
        conversation.append(this.button("Retry idea reply", async () => {
          await this.save();
          try {
            this.setIdea(await this.call("assist", { ...this.current(), mode: "chat", retry: true }));
            if (this.chatText === retryMessage.text) { this.chatText = ""; this.chatDrafts.delete(idea.id); }
          } catch (error) { this.setIdea(await this.call("load", { id: idea.id })); throw error; }
        }, locked || !!idea.pending));
      }
      board.append(this.element("h2", "Design brief"));
      for (const key of Object.keys(FIELD_LABELS) as (keyof Brief)[]) {
        const label = this.element("label", FIELD_LABELS[key]), input = this.element("textarea"); input.rows = 3; input.maxLength = 1200;
        input.value = draft.brief[key]; input.disabled = this.busy || locked; input.oninput = () => { draft.brief[key] = input.value; };
        label.append(input); board.append(label);
      }
      board.append(this.button("Save brief", () => this.save(), locked), this.element("h2", "Reference board"),
        this.element("p", "Select the images and captions the game should keep. Put other images aside. PNG, JPEG or WebP; up to four images, 4 MiB each.", "hint"));
      for (const ref of draft.references) {
        const card = this.element("div", undefined, "reference"), image = this.element("img"); image.alt = ref.caption || ref.name;
        const label = this.element("label", ref.name), check = this.element("input"); check.type = "checkbox"; check.checked = ref.inUse;
        check.setAttribute("aria-label", `Use ${ref.name}`); check.disabled = this.busy || locked; check.onchange = () => { ref.inUse = check.checked; };
        label.prepend(check);
        const caption = this.element("textarea"); caption.value = ref.caption; caption.maxLength = 500; caption.rows = 2;
        caption.setAttribute("aria-label", `Caption for ${ref.name}`); caption.disabled = this.busy || locked; caption.oninput = () => { ref.caption = caption.value; };
        card.append(image, label, caption, this.button(`Remove ${ref.name}`, async () => {
          await this.save(); this.setIdea(await this.call("reference.remove", { ...this.current(), referenceId: ref.id }));
        }, locked)); board.append(card);
        void this.bridge.call("ideas.reference.get", { id: idea.id, referenceId: ref.id }).then(raw => {
          const answer = raw as { bytes?: ArrayBuffer; mime?: string };
          if (this.disposed || generation !== this.generation || !answer.bytes) return;
          const url = URL.createObjectURL(new Blob([answer.bytes], { type: answer.mime })); this.urls.push(url); image.src = url;
        }).catch(() => { if (generation === this.generation) image.alt = `Could not load ${ref.name}`; });
      }
      const upload = this.element("input"); upload.type = "file"; upload.accept = "image/png,image/jpeg,image/webp";
      upload.setAttribute("aria-label", "Add reference image"); upload.disabled = this.busy || locked || draft.references.length >= 4;
      upload.onchange = () => { const file = upload.files?.[0]; if (!file) return; void this.action(async () => {
        if (!file.size || file.size > MAX_IMAGE_BYTES) throw new Error("Reference images must be no larger than 4 MiB.");
        await this.save();
        const raw = await this.bridge.callBinary("ideas.reference.add", new Uint8Array(await file.arrayBuffer()), { ...this.current(), name: file.name });
        const answer = raw as { bytes?: ArrayBuffer; ok?: boolean; value?: Idea; error?: string };
        const result = answer.bytes ? JSON.parse(new TextDecoder().decode(answer.bytes)) as typeof answer : answer;
        if (!result.ok || !result.value) throw new Error(result.error || "Could not add this image.");
        this.setIdea(result.value);
      }); };
      board.append(upload, this.element("h2", "Seven-point design check"));
      if (idea.check) {
        board.append(this.element("p", checkCurrent(idea) ? "Current check" : "The design changed. Run a new check before handover.", "hint"));
        const list = this.element("ul");
        for (const point of idea.check.points) list.append(this.element("li", `${CHECK_LABELS[point.key]} · ${point.status}: ${point.note}`));
        board.append(list, this.element("p", `Top risk: ${idea.check.topRisk}`), this.element("small", `Checked by ${idea.check.vendor}${idea.check.model ? ` / ${idea.check.model}` : " (provider default model)"}`));
      } else board.append(this.element("p", "Fill all brief fields, then check the design for gaps and its largest risk.", "hint"));
      board.append(this.button("Check design", async () => {
        await this.save();
        try { this.setIdea(await this.call("assist", { ...this.current(), mode: "check" })); }
        catch (error) { this.setIdea(await this.call("load", { id: idea.id })); throw error; }
      }, locked));
      if (idea.error) { const error = this.element("p", idea.error, "error"); error.setAttribute("role", "alert"); board.append(error); }
      if (idea.handover) board.append(this.element("p", `${idea.handover.status === "ready" ? "Project created" : "Project creation may be incomplete"}: ${idea.handover.path}`));
      for (const previous of idea.handoverHistory ?? []) board.append(this.element("p", `Earlier project creation may be incomplete: ${previous.path}`));
      board.append(this.element("p", "Make it a game creates a new folder under a parent you choose, with this engine, brief and selected reference images. It prepares the first chat; work starts only after you choose a provider/model and press Send.", "hint"),
        this.button(idea.handover?.status === "ready" ? "Open prepared game chat" : "Make it a game", async () => {
          await this.save();
          try { this.setIdea(await this.call("handover", this.current())); }
          catch (error) { this.setIdea(await this.call("load", { id: idea.id })); throw error; }
        }, idea.handover?.status === "writing"));
      columns.append(conversation, board); main.append(columns);
    }
    this.root.replaceChildren(layout);
  }
}
