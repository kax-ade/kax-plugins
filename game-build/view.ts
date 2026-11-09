import { BUILTIN, BUILTIN_RECIPES, MAX_INPUT_BYTES, type Entry, type Kind, type Library, type PackagedSkill, type Run } from "./model.js";
import { BoardPanel } from "./board-view.js";
export interface BuildBridge { connect(): Promise<void>; call(method: string, params?: unknown): Promise<unknown>; callBinary(method: string, bytes: Uint8Array, params?: unknown): Promise<unknown> }
const TABS = ["Prepare", "Builds", "Flows", "Skills", "Recipes", "Lessons", "Snapshots"] as const;
type Tab = typeof TABS[number];
type Focus = { name: string; body: string };
type EditorDraft = { entry: Entry; focuses: Focus[] };
export class BuildView {
  private library?: Library; private tab: Tab = "Prepare"; private editing?: Entry; private recovery?: EditorDraft;
  private focuses: Focus[] = [];
  private editorBase?: EditorDraft;
  private confirming?: string;
  private packaged: PackagedSkill[] = []; private packagedText = ""; private selectedRun?: Run;
  private busy = false; private error = ""; private notice = ""; private disposed = false;
  private task = ""; private project = ""; private flowId = BUILTIN.id; private genre = ""; private engine = ""; private check = ""; private defect = ""; private hits?: Entry[];
  private board = new BoardPanel({ action: operation => { void this.action(operation); }, call: (method, params) => this.call(method, params), updated: library => { this.library = library; } });
  constructor(private readonly root: HTMLElement, private readonly bridge: BuildBridge) {}
  private async call<T>(method: string, params: unknown = {}): Promise<T> {
    const full = `build.${method}`, raw = (["save", "import", "skill.import", "prepare", "board.import"].includes(method)
      ? await this.bridge.callBinary(full, new TextEncoder().encode(JSON.stringify(params)), {}) : await this.bridge.call(full, params)) as { bytes?: ArrayBuffer; ok?: boolean; value?: T; error?: string };
    const result = raw.bytes ? JSON.parse(new TextDecoder().decode(raw.bytes)) as typeof raw : raw;
    if (!result.ok) throw new Error(result.error || "The build action failed."); return result.value as T;
  }
  async start(): Promise<void> { await this.bridge.connect(); await this.action(() => this.load()); }
  dispose(): void { this.disposed = true; this.board.dispose(); this.root.querySelectorAll("video").forEach(video => video.pause()); this.root.replaceChildren(); }
  private editorDraft(): EditorDraft | undefined {
    return this.editing ? { entry: structuredClone(this.editing), focuses: structuredClone(this.focuses) } : undefined;
  }
  private editorChanged(): boolean {
    if (!this.editing || this.editing.id === BUILTIN.id || BUILTIN_RECIPES.some(row => row.id === this.editing!.id)) return false;
    return JSON.stringify(this.editorDraft()) !== JSON.stringify(this.editorBase);
  }
  private retainEditor(): void {
    if (!this.editorChanged()) return;
    const draft = this.editorDraft()!;
    if (this.recovery && JSON.stringify(this.recovery) !== JSON.stringify(draft)) throw new Error("Restore or discard your retained edits before replacing another unsaved draft.");
    this.recovery ??= draft;
  }
  private setEditor(entry?: Entry): void {
    this.editing = entry ? structuredClone(entry) : undefined;
    this.focuses = Object.entries(entry?.focuses ?? {}).map(([name, body]) => ({ name, body }));
    const saved = entry && this.library?.entries.find(row => row.id === entry.id);
    const baseline = entry && (saved ?? { id: "", kind: entry.kind, title: "", body: "", enabled: true,
      ...(entry.kind === "flow" ? { category: "build" as const, focuses: {} } : {}) });
    this.editorBase = baseline ? { entry: structuredClone(baseline), focuses: Object.entries(baseline.focuses ?? {}).map(([name, body]) => ({ name, body })) } : undefined;
    this.confirming = undefined;
  }
  private switchEditor(entry: Entry): void { this.retainEditor(); this.setEditor(entry); }
  private async load(): Promise<void> {
    const result = await this.call<{ library: Library }>("load"); this.library = result.library;
    if (this.selectedRun) this.selectedRun = this.library.runs.find(run => run.id === this.selectedRun!.id);
  }
  private async action(operation: () => Promise<void>): Promise<void> {
    if (this.busy || this.disposed) return; this.busy = true; this.error = ""; this.notice = ""; this.render();
    try { await operation(); } catch (error) { this.error = error instanceof Error ? error.message : "The build action failed."; }
    finally { this.busy = false; if (!this.disposed) this.render(); }
  }
  private el<K extends keyof HTMLElementTagNameMap>(tag: K, content?: string, className?: string): HTMLElementTagNameMap[K] {
    const node = document.createElement(tag); if (content !== undefined) node.textContent = content; if (className) node.className = className; return node;
  }
  private button(label: string, action: () => Promise<void>, disabled = false): HTMLButtonElement {
    const node = this.el("button", label); node.type = "button"; node.disabled = this.busy || disabled; node.onclick = () => { void this.action(action); }; return node;
  }
  private field(label: string, value: string, update: (value: string) => void, multiline = false, max = 32_000): HTMLElement {
    const wrapper = this.el("label", label), input = multiline ? this.el("textarea") : this.el("input"); input.value = value; input.maxLength = max; input.disabled = this.busy;
    if (input instanceof HTMLTextAreaElement) input.rows = 6; input.oninput = () => update(input.value); wrapper.append(input); return wrapper;
  }
  private choice(label: string, value: string, choices: [string, string][], update: (value: string) => void): HTMLElement {
    const wrapper = this.el("label", label), select = this.el("select"); select.disabled = this.busy;
    for (const [key, title] of choices) { const option = this.el("option", title); option.value = key; select.append(option); }
    select.value = value; select.onchange = () => update(select.value); wrapper.append(select); return wrapper;
  }
  private download(): void {
    const blob = new Blob([JSON.stringify(this.library)], { type: "application/json" }), url = URL.createObjectURL(blob), link = this.el("a");
    link.href = url; link.download = "cadre-build-library.json"; link.click(); setTimeout(() => URL.revokeObjectURL(url), 0);
  }
  private fileInput(label: string, accept: string, action: (files: File[]) => Promise<void>, folder = false): HTMLElement {
    const wrapper = this.el("label", label), input = this.el("input"); input.type = "file"; input.accept = accept; input.disabled = this.busy;
    if (folder) { input.multiple = true; input.setAttribute("webkitdirectory", ""); }
    input.onchange = () => { const files = [...(input.files ?? [])]; if (files.length) void this.action(() => action(files)); }; wrapper.append(input); return wrapper;
  }
  private render(): void {
    const layout = this.el("div", undefined, "build-layout"), sidebar = this.el("aside"), main = this.el("main");
    sidebar.append(this.el("h1", "Game Build"), this.el("p", "Keep the way you work. Prepare the next playable change."));
    for (const tab of TABS) { const button = this.button(tab, async () => { this.retainEditor(); this.tab = tab; this.confirming = undefined; if (tab === "Skills") this.packaged = await this.call("packaged"); if (tab === "Builds" && this.library) await this.board.reload(this.library); }); button.setAttribute("aria-current", String(this.tab === tab)); sidebar.append(button); }
    sidebar.append(this.button("Reload library", async () => { this.retainEditor(); const editingId = this.editing?.id; await this.load(); if (editingId) this.setEditor(this.library!.entries.find(row => row.id === editingId)); }),
      this.button("Export backup", async () => this.download(), !this.library));
    layout.append(sidebar, main);
    if (this.error) { const error = this.el("p", this.error, "error"); error.setAttribute("role", "alert"); main.append(error); }
    if (this.notice) { const status = this.el("p", this.notice, "notice"); status.setAttribute("role", "status"); main.append(status); }
    if (this.busy) main.append(this.el("p", "Working…"));
    if (this.library) {
      if (this.tab === "Prepare") this.renderPrepare(main);
      else if (this.tab === "Builds") this.board.render(main, this.library, this.busy);
      else if (this.tab === "Snapshots") this.renderSnapshots(main);
      else this.renderLibrary(main, this.tab === "Flows" ? "flow" : this.tab === "Skills" ? "skill" : this.tab === "Recipes" ? "recipe" : "lesson");
    }
    this.root.querySelectorAll("video").forEach(video => video.pause()); this.root.replaceChildren(layout);
  }
  private renderPrepare(main: HTMLElement): void {
    const flows = [BUILTIN, ...this.library!.entries.filter(row => row.kind === "flow" && row.enabled)], flow = flows.find(row => row.id === this.flowId);
    const engines = [...new Set(["godot", "web", "unreal", ...this.library!.entries.filter(row => row.kind === "skill").flatMap(row => row.engines ?? []), ...(this.engine ? [this.engine] : [])])].sort();
    let freeze: HTMLButtonElement, findRecipes: HTMLButtonElement;
    const results = this.el("section");
    const failureChanged = () => { this.hits = undefined; results.replaceChildren(); findRecipes.disabled = this.busy || (!this.check.trim() && !this.defect.trim()); };
    main.append(this.el("h2", "Prepare game work"), this.el("p", "Choose a project and instructions, then review the frozen snapshot. Open it as an unsent chat and press Send there when ready."),
      this.choice("Flow", this.flowId, flows.map(row => [row.id, `${row.title} · ${row.category ?? "build"}`]), value => { this.flowId = value; this.genre = ""; this.render(); }),
      this.choice("Genre focus", this.genre, [["", "No additional focus"], ...Object.keys(flow?.focuses ?? {}).map(key => [key, key] as [string, string])], value => { this.genre = value; }),
      this.choice("Engine for user skills", this.engine, [["", "General skills only"], ...engines.map(engine => [engine, engine] as [string, string])], value => { this.engine = value; }),
      this.el("p", this.project || "No project chosen", "project"), this.button("Choose project", async () => { const project = await this.call<string | undefined>("choose"); if (project) { this.project = project; this.hits = undefined; } }),
      this.field("Work request", this.task, value => { this.task = value; freeze.disabled = this.busy || !this.project || !this.task.trim() || !flow; }, true, 12_000),
      this.el("h3", "Recipes for a reported failure"), this.el("p", "Optional. A failed check or a concrete defect retrieves matching techniques; recipes are never added as global rules."),
      this.field("Failed check id", this.check, value => { this.check = value; failureChanged(); }, false, 100),
      this.field("Reported defect", this.defect, value => { this.defect = value; failureChanged(); }, true, 2000),
      findRecipes = this.button("Find recipes", async () => { this.hits = await this.call("recipes", { check: this.check, defect: this.defect, project: this.project }); }, !this.check.trim() && !this.defect.trim()));
    if (this.hits) { results.append(this.el("p", this.hits.length ? `${this.hits.length} matching recipe(s)` : "No matching recipes.")); for (const hit of this.hits) results.append(this.el("h4", hit.title), this.el("pre", hit.body)); }
    main.append(results);
    main.append(freeze = this.button("Freeze prepared snapshot", async () => {
      this.library = await this.call("prepare", { revision: this.library!.revision, flowId: this.flowId, genre: this.genre, engine: this.engine, task: this.task, project: this.project, check: this.check, defect: this.defect });
      this.selectedRun = this.library!.runs.at(-1); this.tab = "Snapshots";
    }, !this.project || !this.task.trim() || !flow));
  }
  private renderSnapshots(main: HTMLElement): void {
    main.append(this.el("h2", "Prepared snapshots"), this.el("p", "Saved instructions stay fixed when flows, user skills or lessons change. Packaged skills are frozen separately by the daemon when a chat starts."));
    for (const run of this.library!.runs) main.append(this.button(`${run.task.slice(0, 65)} · Prepared`, async () => { this.selectedRun = run; }));
    const run = this.selectedRun; if (!run) return;
    main.append(this.el("h3", run.flow.title), this.el("p", `${run.project} · ${new Date(run.created).toLocaleString()}`), this.el("pre", run.prompt),
      this.button("Open unsent build chat", async () => { await this.call("open", { id: run.id, project: run.project }); this.notice = "The frozen instructions are in an unsent chat. Choose a provider and press Send there to start work."; }),
      this.button(this.confirming === `run:${run.id}` ? "Confirm snapshot deletion" : "Delete this snapshot", async () => {
        if (this.confirming !== `run:${run.id}`) { this.confirming = `run:${run.id}`; return; }
        this.library = await this.call("run.remove", { id: run.id, revision: this.library!.revision }); this.selectedRun = undefined; this.confirming = undefined;
      }));
    if (this.confirming === `run:${run.id}`) main.append(this.el("p", "Export a backup before deleting instructions you may need again."), this.button("Keep snapshot", async () => { this.confirming = undefined; }));
  }
  private renderLibrary(main: HTMLElement, kind: Kind): void {
    main.append(this.el("h2", this.tab), this.el("p", kind === "skill" ? "User skills apply as frozen instructions only to work prepared here. Packaged skills use the vendor's native loader for future chats." : kind === "lesson" ? "Your own lessons are preserved. Add or import them explicitly; automatic learning is disabled." : kind === "recipe" ? "Write a technique and its failed check or matching words. It is retrieved only for a reported failure." : "Edit reusable instructions and genre focuses. Quick flows suit small changes; build flows suit a longer playable change."),
      this.button(`New ${kind}`, async () => { this.switchEditor({ id: "", kind, title: "", body: "", enabled: true, ...(kind === "flow" ? { category: "build", focuses: {} } : {}) }); }));
    if (kind === "flow") main.append(this.button(`Read built-in: ${BUILTIN.title}`, async () => { this.switchEditor(BUILTIN); }),
      this.fileInput("Import flow Markdown", ".md,text/markdown", async files => { const file = files[0]!; if (file.size > 32_000) throw new Error("Flow Markdown is limited to 32 KiB."); this.switchEditor({ id: "", kind, title: file.name.replace(/\.md$/i, ""), body: await file.text(), enabled: true, category: "build", focuses: {} }); }));
    if (kind === "recipe") for (const recipe of BUILTIN_RECIPES) main.append(this.button(`Read starter recipe: ${recipe.title}`, async () => { this.switchEditor(recipe); }));
    if (kind === "lesson" || kind === "recipe") main.append(this.fileInput(`Import ${kind} Markdown`, ".md,text/markdown", async files => {
      const file = files[0]!; if (file.size > 32_000) throw new Error("Markdown is limited to 32 KiB.");
      this.switchEditor({ id: "", kind, title: file.name.replace(/\.md$/i, ""), body: await file.text(), enabled: true });
    }));
    if (kind === "skill") {
      const importFiles = async (files: File[]) => {
        if (files.length > 32 || files.reduce((sum, file) => sum + file.size, 0) > 256_000) throw new Error("Choose at most 32 Markdown files, no larger than 256 KiB together.");
        this.library = await this.call("skill.import", { revision: this.library!.revision, files: await Promise.all(files.map(async file => ({ path: file.webkitRelativePath || file.name, body: await file.text() }))) });
      };
      main.append(this.fileInput("Import SKILL.md", ".md", importFiles), this.fileInput("Import skill folder", ".md", importFiles, true));
    }
    main.append(this.fileInput("Import library backup (append)", ".json,application/json", async files => { if (files[0]!.size > MAX_INPUT_BYTES) throw new Error("Library imports are limited to 4 MiB."); this.library = await this.call("import", { revision: this.library!.revision, json: await files[0]!.text() }); this.notice = "Imported items were appended. Your existing lessons and snapshots were kept."; }));
    for (const item of this.library!.entries.filter(row => row.kind === kind)) {
      const row = this.el("div", undefined, "library-row"); row.append(this.button(`${item.title} · ${item.enabled ? "Enabled" : "Disabled"}`, async () => { this.switchEditor(item); })); main.append(row);
    }
    const draft = this.editing;
    if (draft?.kind === kind) {
      const builtin = draft.id === BUILTIN.id || BUILTIN_RECIPES.some(row => row.id === draft.id);
      main.append(this.el("h3", builtin ? "Built-in instructions (copy to edit)" : draft.id ? "Edit saved item" : "Create item"));
      if (builtin) main.append(this.el("pre", draft.body), this.button(`Copy built-in ${kind}`, async () => { this.switchEditor({ ...structuredClone(draft), id: "", title: `${draft.title} copy` }); }));
      else {
        main.append(this.field("Title", draft.title, value => { draft.title = value; }, false, 100), this.field("Instructions", draft.body, value => { draft.body = value; if (draft.files?.["SKILL.md"]) draft.files["SKILL.md"] = value; }, true));
        const label = this.el("label", "Enabled"), enabled = this.el("input"); enabled.type = "checkbox"; enabled.checked = draft.enabled; enabled.disabled = this.busy; enabled.onchange = () => { draft.enabled = enabled.checked; }; label.prepend(enabled); main.append(label);
        if (kind === "flow") {
          main.append(this.choice("Flow category", draft.category ?? "build", [["quick", "Quick change"], ["build", "Build"]], value => { draft.category = value as "quick" | "build"; }));
          for (const focus of this.focuses) main.append(this.field("Focus name", focus.name, value => { focus.name = value; }, true, 60),
            this.field("Focus instructions", focus.body, value => { focus.body = value; }, true, 2000),
            this.button("Remove focus", async () => { this.focuses = this.focuses.filter(row => row !== focus); }));
          main.append(this.button("Add focus", async () => { this.focuses.push({ name: "", body: "" }); }, this.focuses.length >= 20));
        }
        if (kind === "skill") {
          main.append(this.field("When to use", draft.description ?? "", value => { draft.description = value; }, false, 1000), this.field("Engines (comma separated; empty means all)", (draft.engines ?? []).join(", "), value => { draft.engines = value.split(",").map(word => word.trim()).filter(Boolean); }, false, 500));
          for (const [path, body] of Object.entries(draft.files ?? {}).filter(([path]) => path !== "SKILL.md")) main.append(this.field(`Reference: ${path}`, body, value => { draft.files![path] = value; }, true));
        }
        if (kind === "recipe") {
          main.append(this.field("Failed check id to match", draft.check ?? "", value => { draft.check = value; }, false, 100), this.field("Matching words (comma separated)", (draft.tags ?? []).join(", "), value => { draft.tags = value.split(",").map(word => word.trim()).filter(Boolean); }, false, 1000), this.field("Only this project (optional)", draft.project ?? "", value => { draft.project = value; }, false, 2000));
          const retired = this.el("input"), retireLabel = this.el("label", "Retired (excluded from retrieval)"); retired.type = "checkbox"; retired.checked = draft.retired === true; retired.disabled = this.busy; retired.onchange = () => { draft.retired = retired.checked; }; retireLabel.prepend(retired); main.append(retireLabel);
        }
        main.append(this.button("Save item", async () => {
          const focuses: Record<string, string> = Object.create(null) as Record<string, string>;
          for (const focus of this.focuses) { const name = focus.name.trim(); if (!name || Object.hasOwn(focuses, name)) throw new Error("Each genre focus needs a distinct name."); focuses[name] = focus.body; }
          this.library = await this.call("save", { revision: this.library!.revision, entry: { ...draft, ...(kind === "flow" ? { focuses } : {}), ...(draft.id ? {} : { id: undefined }) } }); this.setEditor();
        }),
          this.button(this.confirming === `item:${draft.id}` ? "Confirm item deletion" : "Delete item", async () => {
            if (this.confirming !== `item:${draft.id}`) { this.confirming = `item:${draft.id}`; return; }
            this.library = await this.call("remove", { revision: this.library!.revision, id: draft.id }); this.setEditor();
          }, !draft.id),
          this.button("Discard current edits", async () => { this.setEditor(this.library!.entries.find(row => row.id === draft.id)); }));
        if (this.confirming === `item:${draft.id}`) main.append(this.el("p", "Existing prepared snapshots keep their copies."), this.button("Keep item", async () => { this.confirming = undefined; }));
      }
    }
    if (this.recovery?.entry.kind === kind) main.append(this.button("Restore my unsaved edits for review", async () => {
      if (this.editorChanged() && JSON.stringify(this.editorDraft()) !== JSON.stringify(this.recovery)) throw new Error("Save or discard the current edits before restoring retained edits.");
      const recovery = this.recovery!, entry = structuredClone(recovery.entry);
      if (entry.id && !this.library!.entries.some(row => row.id === entry.id)) entry.id = "";
      this.setEditor(entry); this.focuses = structuredClone(recovery.focuses); this.recovery = undefined;
    }), this.button("Discard retained edits", async () => { this.recovery = undefined; }));
    if (kind === "skill") {
      main.append(this.el("h3", "Packaged skills · future chats"), this.el("p", "Individual switches require a current daemon and machine-owner permission. Plugin enablement and dependency checks still apply. Existing chats keep their copies."));
      if (!this.packaged.length) main.append(this.el("p", "No packaged skills were advertised. Older daemons need an update to expose individual skill controls."));
      for (const skill of this.packaged) main.append(this.el("h4", `${skill.pluginName} / ${skill.name}${skill.available ? "" : " · plugin unavailable"}`),
        this.button(`Read ${skill.name}`, async () => { this.packagedText = await this.call("packaged.read", { pluginId: skill.pluginId, name: skill.name }); }),
        this.button(`${skill.enabled ? "Disable" : "Enable"} ${skill.name} for future chats`, async () => { this.packaged = await this.call("packaged.toggle", { pluginId: skill.pluginId, name: skill.name, enabled: !skill.enabled }); }));
      if (this.packagedText) main.append(this.el("pre", this.packagedText));
    }
  }
}
