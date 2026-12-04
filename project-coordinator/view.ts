import { randomId } from "@cadre/plugin-frame-runtime";
import type { CoordinatorBridge, NestedInspection, NestedSnapshot, Project, Thread } from "./model.js";
function operationId(): string { const id = randomId(); return id.length === 32 ? `${id.slice(0, 8)}-${id.slice(8, 12)}-4${id.slice(13, 16)}-8${id.slice(17, 20)}-${id.slice(20)}` : id; }
export class CoordinatorView {
  private project: Project = { threads: [] }; private selected?: string; private busy = false; private disposed = false;
  private createOperation?: string; private connected = false; private uncertain = true;
  private nested?: NestedInspection;
  private operations = new Map<string, string>();
  private error = ""; private notice = ""; private title = ""; private prompt = ""; private vendor = "codex"; private model = "";
  private nextPrompt = ""; private note = ""; private noteKind = "progress"; private showDeleted = false;
  constructor(private readonly root: HTMLElement, private readonly bridge: CoordinatorBridge) {}
  async start(): Promise<void> { await this.action(async () => { await this.reconnect(); }); }
  dispose(): void { this.disposed = true; this.root.replaceChildren(); }
  private async call<T>(method: string, params: unknown = {}): Promise<T> {
    const raw = await this.bridge.call(method, params, { timeoutMs: 180_000 });
    const binary = raw as { encoding?: string; bytes?: ArrayBuffer };
    const response = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer
      ? JSON.parse(new TextDecoder().decode(binary.bytes)) : raw) as { ok?: boolean; value?: T; error?: { message?: string } };
    if (!response?.ok) throw new Error(response?.error?.message ?? "The coordinator could not complete this action. Refresh to inspect the retained work.");
    return response.value as T;
  }
  private async reconnect(): Promise<void> { this.uncertain = true; if (!this.connected) { await this.bridge.connect(); this.connected = true; } await this.load(); }
  private async load(): Promise<void> {
    this.uncertain = true;
    const project = await this.call<Project>("thread.list"), nested = await this.call<NestedInspection>("nested.inspect");
    this.project = project; this.nested = nested; this.uncertain = false;
  }
  private select(id?: string): void { if (this.selected !== id) { this.nextPrompt = ""; this.note = ""; this.noteKind = "progress"; } this.selected = id; }
  private operation(method: string, thread: Thread, request = ""): string { const key = `${method}:${thread.id}:${thread.revision}:${request}`; let id = this.operations.get(key); if (!id) { id = operationId(); this.operations.set(key, id); } return id; }
  private async retain(result: Thread): Promise<void> {
    this.project.threads = [...this.project.threads.filter(row => row.id !== result.id), result]; this.select(result.id);
    try { await this.load(); } catch { this.uncertain = true; this.notice = "The action completed. Refresh to load the current project before acting again."; }
  }
  private async mutate(method: string, thread: Thread, params: object = {}): Promise<void> {
    if (this.uncertain) throw new Error("Refresh the project before another action.");
    let result: Thread;
    try { result = await this.call<Thread>(method, { id: thread.id, revision: thread.revision, ...params }); }
    catch (error) { this.failed(error); }
    await this.retain(result);
  }
  private failed(error: unknown): never {
    // The bridge's confirmation refusal is a definitive pre-execution result.
    if (!(error instanceof Error) || error.message !== "this call needs a confirmation in CADRE's own interface") this.uncertain = true;
    throw error;
  }
  private async action(operation: () => Promise<void>): Promise<void> {
    if (this.busy || this.disposed) return; this.busy = true; this.error = ""; this.notice = ""; this.render();
    try { await operation(); } catch (error) { this.error = error instanceof Error ? error.message : String(error); }
    finally { this.busy = false; if (!this.disposed) this.render(); }
  }
  private el<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string, className?: string): HTMLElementTagNameMap[K] {
    const node = document.createElement(tag); if (text !== undefined) node.textContent = text; if (className) node.className = className; return node;
  }
  private button(text: string, operation: () => Promise<void>, disabled = false, safe = false): HTMLButtonElement {
    const node = this.el("button", text); node.type = "button"; node.disabled = this.busy || disabled || (this.uncertain && !safe); node.onclick = () => { void this.action(operation); }; return node;
  }
  private assertedButton(statement: string, text: string, operation: () => Promise<void>): HTMLElement {
    const group = this.el("div"), label = this.el("label", undefined, "assertion"), checkbox = this.el("input");
    checkbox.type = "checkbox"; checkbox.disabled = this.busy || this.uncertain;
    const button = this.button(text, async () => { if (checkbox.checked) await operation(); }, true);
    checkbox.onchange = () => { button.disabled = this.busy || this.uncertain || !checkbox.checked; };
    label.append(checkbox, this.el("span", statement)); group.append(label, button); return group;
  }
  private field(text: string, value: string, update: (value: string) => void, multiline = false, limit = 16000): HTMLElement {
    const label = this.el("label", text), input = multiline ? this.el("textarea") : this.el("input"); input.value = value; input.maxLength = limit; input.disabled = this.busy || this.uncertain; input.oninput = () => update(input.value); label.append(input); return label;
  }
  private render(): void {
    const page = this.el("main", undefined, "coordinator"), header = this.el("header"), columns = this.el("div", undefined, "columns"), nav = this.el("nav"), detail = this.el("section");
    header.append(this.el("h1", "Project Coordinator"), this.button("Refresh", () => this.reconnect(), false, true));
    page.append(header, this.el("p", "Give each request its own working thread. Review the result, then land it on the project branch.", "muted"));
    if (this.error) { const error = this.el("p", this.error, "error"); error.setAttribute("role", "alert"); page.append(error); }
    if (this.notice) { const notice = this.el("p", this.notice, "notice"); notice.setAttribute("role", "status"); page.append(notice); }
    if (this.uncertain) page.append(this.el("p", "The latest state is uncertain. Refresh before another action.", "notice"));
    if (this.busy) page.append(this.el("p", "Working…"));
    this.renderNested(page);
    nav.append(this.button("New working thread", async () => { this.select(undefined); }, false, true));
    for (const thread of this.project.threads.filter(row => this.showDeleted || row.phase !== "deleted")) {
      const button = this.button(`${thread.title} · ${thread.phase}`, async () => { this.select(thread.id); }, false, true); button.setAttribute("aria-current", String(this.selected === thread.id)); nav.append(button);
    }
    nav.append(this.button(this.showDeleted ? "Hide deleted threads" : "Show deleted threads", async () => { this.showDeleted = !this.showDeleted; if (!this.showDeleted && this.project.threads.find(row => row.id === this.selected)?.phase === "deleted") this.select(undefined); }, false, true));
    const thread = this.project.threads.find(row => row.id === this.selected && (this.showDeleted || row.phase !== "deleted"));
    if (thread) this.renderThread(detail, thread); else this.renderCreate(detail);
    columns.append(nav, detail); page.append(columns); this.root.replaceChildren(page);
  }
  private renderNested(page: HTMLElement): void {
    const section = this.el("section", undefined, "nested");
    section.append(this.el("h2", "Nested repositories"), this.el("p", "Review a frozen copy of committed nested files before using them in working threads or Game Build. Your original files and Git metadata stay in place during work."),
      this.button("Inspect nested repositories", async () => { try { this.nested = await this.call<NestedInspection>("nested.inspect"); } catch (error) { this.uncertain = true; throw error; } }, false, true),
      this.button("Review nested repositories", async () => {
        let snapshot: NestedSnapshot;
        try { snapshot = await this.call<NestedSnapshot>("nested.review"); } catch (error) { this.failed(error); }
        this.nested = { snapshot, classification: "original-intact", detail: "Frozen review prepared. Consent has not been granted.", backups: [] };
      }));
    const inspection = this.nested, snapshot = inspection?.snapshot;
    if (inspection) section.append(this.el("p", inspection.detail));
    if (snapshot) {
      section.append(this.el("p", `Snapshot ${snapshot.id} · ${snapshot.phase}`), this.el("pre", `${snapshot.branch}\nOriginal: ${snapshot.before}\nFile-bearing fork: ${snapshot.commit ?? "Preparation interrupted"}\nRetained copy: ${snapshot.worktree}`));
      for (const repository of snapshot.repositories) section.append(this.el("pre", `${repository.path}\n${repository.head}\n${repository.branch ?? "Detached HEAD"}${repository.gitlink ? "\nParent gitlink: " + repository.gitlink : "\nStandalone repository"}`));
      if (snapshot.phase === "reviewed") section.append(this.el("p", "Consent lets Project Coordinator and Game Build use this exact file-bearing fork. First landing always needs your explicit approval. Landing renames each original .git to .git.cadre-backup and tracks the nested files in the parent. Original nested histories remain in those backups; future nested files share the parent history."),
        this.assertedButton("I accept this exact nested snapshot and understand its first-landing Git conversion.", "Accept this nested snapshot", async () => {
          try {
            const accepted = await this.call<NestedSnapshot>("nested.accept", { id: snapshot.id });
            this.nested = { ...inspection!, snapshot: accepted };
            this.nested = await this.call<NestedInspection>("nested.inspect");
          } catch (error) { this.failed(error); }
        }));
      if (snapshot.phase === "accepted") section.append(this.el("p", "This exact snapshot is accepted. Work uses copied files; the original is unchanged. Review the first landing explicitly, including its Git metadata conversion. Game Build automatic landing pauses for this decision."));
      if (snapshot.intent) section.append(this.el("pre", `Candidate: ${snapshot.intent.source}\nOriginal index backup: ${snapshot.intent.originalIndex}\nSHA-256: ${snapshot.intent.originalIndexSha256}`));
      for (const [path, backup, administration] of inspection?.backups ?? []) section.append(this.el("pre", `${path}\nMetadata backup: ${backup}\nRetained administration: ${administration}`));
      if (["landing-intent", "backups-moved", "index-converted", "files-installed", "refs-published"].includes(snapshot.phase)) {
        section.append(this.el("p", "Landing was interrupted. Stop every project worker, preserve edits and inspect these exact paths. Manually establish the complete original or recorded candidate state before reconciling. Reconciliation only verifies and records that state; it never restores, resets or replays Git operations."));
        for (const [label, outcome] of [["Verify manually restored original", "original-restored"], ["Verify manually completed landing", "landing-complete"]]) section.append(this.assertedButton(`I inspected this nested landing and stopped every project worker: ${label}.`, label!, async () => {
          try { this.nested = await this.call<NestedInspection>("nested.reconcile", { id: snapshot.id, outcome, confirmation: "I inspected this nested landing and stopped every project worker" }); } catch (error) { this.failed(error); }
        }));
      }
    }
    page.append(section);
  }
  private renderCreate(section: HTMLElement): void {
    section.append(this.el("h2", "New working thread"), this.el("p", "Create an isolated worktree first. Start its worker when the request is ready. Your project needs a clean named Git branch."),
      this.field("Title", this.title, value => { this.title = value; this.createOperation = undefined; }, false, 200), this.field("Work request", this.prompt, value => { this.prompt = value; this.createOperation = undefined; }, true),
      this.field("Model (optional)", this.model, value => { this.model = value; this.createOperation = undefined; }, false, 256));
    const label = this.el("label", "Provider"), select = this.el("select"); for (const vendor of ["codex", "claude"]) { const option = this.el("option", vendor === "codex" ? "Codex" : "Claude"); option.value = vendor; select.append(option); } select.value = this.vendor; select.disabled = this.busy || this.uncertain; select.onchange = () => { this.vendor = select.value; this.createOperation = undefined; }; label.append(select); section.append(label,
      this.button("Create working thread", async () => {
        if (!this.title.trim() || !this.prompt.trim()) throw new Error("Enter a title and work request.");
        let thread: Thread;
        try { thread = await this.call<Thread>("thread.create", { operationId: this.createOperation ??= operationId(), title: this.title, prompt: this.prompt, vendor: this.vendor, ...(this.model ? { model: this.model } : {}) }); }
        catch (error) { this.failed(error); }
        this.createOperation = undefined; this.title = ""; this.prompt = ""; await this.retain(thread);
      }));
  }
  private renderThread(section: HTMLElement, thread: Thread): void {
    const last = thread.turns.at(-1), idle = thread.phase === "ready", checkpointed = Boolean(last?.after), prepared = last?.outcome === "prepared" || last?.outcome === "repair-awaiting-commit";
    section.append(this.el("h2", thread.title), this.el("p", `${thread.phase} · ${thread.vendor}${thread.model ? ` / ${thread.model}` : ""}`, "tag"), this.el("pre", `${thread.branch}\n${thread.worktree}`));
    if (thread.error) section.append(this.el("p", thread.error, "error"));
    if (idle && prepared) section.append(this.button("Start worker", async () => { await this.mutate("thread.dispatch", thread); this.notice = "The worker is running in its own chat and worktree. Stop and checkpoint before reviewing a landing."; }));
    if (!["deleted", "resolved", "preparing"].includes(thread.phase)) section.append(this.button("Stop and checkpoint", () => this.mutate("thread.checkpoint", thread)));
    if (idle && checkpointed) {
      section.append(this.field("Next request", this.nextPrompt, value => { this.nextPrompt = value; }, true), this.button("Prepare next turn", async () => { await this.mutate("thread.turn", thread, { operationId: this.operation("turn", thread, this.nextPrompt), prompt: this.nextPrompt }); this.nextPrompt = ""; }),
        this.button("Preview landing", () => this.mutate("thread.preview", thread)), this.button("Prepare repair thread", () => this.mutate("thread.repair", thread, { operationId: this.operation("repair", thread) })), this.button("Resolve thread", () => this.mutate("thread.resolve", thread)), this.button("Delete thread", () => this.mutate("thread.delete", thread)));
    }
    if (thread.phase === "recovery-required") section.append(this.el("p", "Interrupted workers are never resent. If you have manually stopped every worker process for this project, you can record that assertion and take a new checkpoint."), this.button("Acknowledge manual worker shutdown", async () => {
      if (!window.confirm("Confirm that you personally stopped EVERY worker process for this project. This cannot stop or verify unknown processes. No input will be resent; a fresh checkpoint is required.")) return;
      await this.mutate("thread.reconcile", thread, { confirmation: "I stopped every worker process for this project" });
    }));
    if (thread.phase === "recovery-required" && !thread.worktreeIdentity) section.append(this.button("Recover created worktree", () => this.mutate("thread.adopt", thread)));
    if (thread.phase === "resolved") section.append(this.button("Delete thread", () => this.mutate("thread.delete", thread)));
    if (["resolved", "deleted"].includes(thread.phase)) section.append(this.button("Reopen thread", () => this.mutate("thread.reopen", thread)));
    const landing = thread.landing;
    if (idle && checkpointed && landing && !landing.applied && landing.source === last?.after) {
      if (this.nested?.snapshot?.phase === "accepted") section.append(this.el("p", "This first landing also converts the accepted nested snapshot: original .git metadata is retained as .git.cadre-backup and nested files become parent-tracked files."));
      section.append(this.el("h3", "Review landing"), this.el("pre", `${landing.destinationBranch}\nBefore: ${landing.destination}\nAfter:  ${landing.source}`), this.button("Land reviewed changes", () => this.mutate("thread.land", thread, { ticket: landing.id })));
    }
    if (thread.phase !== "deleted") {
      const label = this.el("label", "Note type"), select = this.el("select"); for (const kind of ["progress", "decision"]) { const option = this.el("option", kind); option.value = kind; select.append(option); } select.value = this.noteKind; select.onchange = () => { this.noteKind = select.value; }; select.disabled = this.busy || this.uncertain; label.append(select);
      section.append(label, this.field("Progress or decision", this.note, value => { this.note = value; }, true, 4000), this.button("Add note", async () => { await this.mutate("thread.note", thread, { kind: this.noteKind, text: this.note }); this.note = ""; }));
    }
    section.append(this.el("h3", "Progress and decisions")); for (const note of thread.notes) section.append(this.el("p", `${note.sequence}. ${note.kind}: ${note.text}`));
    section.append(this.el("h3", "Turn results"), this.el("p", "Revisions and files describe Git changes. Review the worker's checks separately before deciding whether the game is ready.", "muted"));
    for (const turn of thread.turns) { const item = this.el("article", undefined, "turn"); item.append(this.el("p", turn.prompt), this.el("p", turn.outcome, "tag"), this.el("pre", `Before: ${turn.before}\nAfter:  ${turn.after ?? "Not checkpointed"}${turn.sessionId ? `\nChat: ${turn.sessionId}` : ""}`)); if (turn.changed.length) item.append(this.el("pre", turn.changed.join("\n"))); section.append(item); }
  }
}
