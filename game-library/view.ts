import { MAX_COVER_BYTES, visibleGames, type Game, type Library, type Review, type Starter } from "./model.js";
export interface LibraryBridge { connect(): Promise<void>; call(method: string, params?: unknown): Promise<unknown>; callBinary(method: string, bytes: Uint8Array, params?: unknown): Promise<unknown> }
export class LibraryView {
  private library: Library = { revision: 0, games: [] };
  private review?: Review;
  private busy = false;
  private disposed = false;
  private error = "";
  private query = "";
  private unlisted = false;
  private newTitle = "My first game";
  private starter: Starter = "godot-2d";
  private folder = "";
  private adoptedEngine = "godot";
  private trust = false;
  private urls: string[] = [];
  private generation = 0;
  private titleDrafts = new Map<string, string>();
  constructor(private readonly root: HTMLElement, private readonly bridge: LibraryBridge) {}
  private async call<T>(method: string, params: unknown = {}, bytes?: Uint8Array): Promise<T> {
    const raw = await (bytes ? this.bridge.callBinary(`gameLibrary.${method}`, bytes, params) : this.bridge.call(`gameLibrary.${method}`, params)) as { bytes?: ArrayBuffer; ok?: boolean; value?: T; error?: string };
    const result = raw.bytes ? JSON.parse(new TextDecoder().decode(raw.bytes)) as typeof raw : raw;
    if (!result.ok) throw new Error(result.error ?? "The library action failed."); return result.value as T;
  }
  async start(): Promise<void> { await this.bridge.connect(); await this.action(async () => { this.library = await this.call("list"); }); }
  dispose(): void { this.disposed = true; this.clearImages(); this.root.replaceChildren(); }
  private clearImages() { this.urls.forEach(url => URL.revokeObjectURL(url)); this.urls = []; }
  private async action(operation: () => Promise<void>): Promise<void> {
    if (this.busy || this.disposed) return; this.busy = true; this.error = ""; this.render();
    try { await operation(); } catch (error) {
      this.error = error instanceof Error ? error.message : "The library action failed.";
      try { this.library = await this.call("list"); } catch { /* Keep the last visible library on disconnection. */ }
    } finally { this.busy = false; if (!this.disposed) this.render(); }
  }
  private element<K extends keyof HTMLElementTagNameMap>(tag: K, content?: string, className?: string): HTMLElementTagNameMap[K] {
    const node = document.createElement(tag); if (content !== undefined) node.textContent = content; if (className) node.className = className; return node;
  }
  private button(label: string, action: () => Promise<void>, disabled = false): HTMLButtonElement {
    const button = this.element("button", label); button.type = "button"; button.disabled = this.busy || disabled; button.addEventListener("click", () => { void this.action(action); }); return button;
  }
  private field(label: string, value: string, update: (value: string) => void): HTMLElement {
    const wrapper = this.element("label", label), input = this.element("input"); input.value = value; input.disabled = this.busy; input.addEventListener("input", () => update(input.value)); wrapper.append(input); return wrapper;
  }
  private async preview(input: unknown): Promise<void> { this.review = await this.call("preview", input); this.trust = false; }
  private async choose(): Promise<string | undefined> { const chosen = await this.call<{ path?: string }>("choose", { initialPath: this.library.defaultDirectory }); return chosen.path; }
  private edit(game: Game, action: string, extra = {}): Promise<void> { return this.call<Library>("edit", { revision: this.library.revision, id: game.id, action, ...extra }).then(library => { this.library = library; }); }
  private render(): void {
    this.clearImages(); const generation = ++this.generation;
    const layout = this.element("main", undefined, "library");
    const header = this.element("header"); const heading = this.element("div"); heading.append(this.element("p", "YOUR NEXT PLAYABLE IDEA", "eyebrow"), this.element("h1", "Game Library"), this.element("p", "Make a small start. Keep every world within reach.", "subtle"));
    header.append(heading, this.button("Reload library", async () => { this.library = await this.call("list"); this.review = undefined; })); layout.append(header);
    if (this.error) { const error = this.element("p", this.error, "error"); error.setAttribute("role", "alert"); layout.append(error); }
    if (this.library.operation) { const notice = this.element("section", undefined, "notice"); notice.append(this.element("strong", "A creation or adoption may be incomplete"), this.element("p", this.library.operation.error ?? "A previous operation was interrupted or is still running in another window. Inspect its folder before retrying."), this.element("code", this.library.operation.path), this.button("Inspect retained folder", async () => { this.folder = this.library.operation!.path; await this.preview({ path: this.folder, kind: "adopt", engine: this.adoptedEngine }); }), this.button("Dismiss notice and keep files", async () => { const operation = this.library.operation!; this.library = await this.call("recovery.dismiss", { revision: this.library.revision, operationId: operation.id, path: operation.path }); this.review = undefined; this.trust = false; })); layout.append(notice); }
    const creation = this.element("section", undefined, "creation"); const newGame = this.element("div");
    newGame.append(this.element("h2", "Start a game"), this.field("Game title", this.newTitle, value => { this.newTitle = value; }));
    const starterLabel = this.element("label", "Starter"), select = this.element("select"); select.setAttribute("aria-label", "Starter");
    for (const [value, title] of [["godot-2d", "Godot 4 · 2D"], ["godot-3d", "Godot 4 · 3D"], ["web-2d", "Web · 2D canvas"], ["web-3d", "Web · 3D WebGL"]]) { const option = this.element("option", title); option.value = value!; option.selected = value === this.starter; select.append(option); }
    select.disabled = this.busy; select.addEventListener("change", () => { this.starter = select.value as Starter; }); starterLabel.append(select); newGame.append(starterLabel);
    newGame.append(this.element("p", `Games directory: ${this.library.defaultDirectory ?? "Choose a folder when you start"}`, "subtle"), this.button("Set games directory", async () => { const path = await this.choose(); if (path) this.library = await this.call("default", { path, revision: this.library.revision }); }), this.button("Review new game", async () => { const path = this.library.defaultDirectory ?? await this.choose(); if (path) await this.preview({ path, kind: "starter", starter: this.starter, title: this.newTitle, engine: this.starter.startsWith("godot") ? "godot" : "web" }); }));
    const adopt = this.element("div"); adopt.append(this.element("h2", "Bring an existing game"), this.element("p", "Review its roots, planned files and project settings before adding it. Your files and repositories stay in place.", "subtle"), this.field("Existing game folder", this.folder, value => { this.folder = value; }));
    const engineLabel = this.element("label", "Fallback engine for an unrecognized folder"), engines = this.element("select"); for (const [value, name] of [["godot", "Godot"], ["web", "Web"]]) { const option = this.element("option", name); option.value = value!; option.selected = value === this.adoptedEngine; engines.append(option); } engines.disabled = this.busy; engines.addEventListener("change", () => { this.adoptedEngine = engines.value; }); engineLabel.append(engines); adopt.append(engineLabel);
    adopt.append(this.button("Choose existing folder", async () => { const path = await this.choose(); if (path) { this.folder = path; await this.preview({ path, kind: "adopt", engine: this.adoptedEngine }); } }), this.button("Inspect folder", async () => this.preview({ path: this.folder, kind: "adopt", engine: this.adoptedEngine })));
    creation.append(newGame, adopt); layout.append(creation);
    if (this.review) layout.append(this.renderReview(this.review));
    const toolbar = this.element("section", undefined, "toolbar"); const search = this.element("input"); search.type = "search"; search.placeholder = "Search games or paths"; search.setAttribute("aria-label", "Search games"); search.value = this.query;
    search.addEventListener("input", () => { this.query = search.value; this.render(); const replacement = this.root.querySelector<HTMLInputElement>('input[type="search"]'); replacement?.focus(); replacement?.setSelectionRange(this.query.length, this.query.length); });
    toolbar.append(this.element("h2", this.unlisted ? "Unlisted games" : "Your games"), search, this.button(this.unlisted ? "Show library" : "Show unlisted", async () => { this.unlisted = !this.unlisted; })); layout.append(toolbar);
    const grid = this.element("section", undefined, "games"); const games = visibleGames(this.library, this.query, this.unlisted);
    if (!games.length) grid.append(this.element("p", this.query ? "No games match this search." : this.unlisted ? "No unlisted games. Unlisting always keeps files and history." : "Your library starts here. Create a starter or bring an existing game.", "empty"));
    for (const game of games) grid.append(this.renderGame(game, generation)); layout.append(grid);
    layout.append(this.element("p", "Game names and project covers follow saved design files. Local display overrides and order are saved in this browser for this machine and viewer. Open chat prepares a draft; press Send when you are ready.", "footer")); this.root.replaceChildren(layout);
  }
  private renderReview(review: Review): HTMLElement {
    const section = this.element("section", undefined, "review"); section.setAttribute("aria-label", "Folder review");
    section.append(this.element("p", "REVIEW BEFORE CONTINUING", "eyebrow"), this.element("h2", review.kind === "starter" ? `Create ${review.title}` : review.kind === "open" ? `Open ${review.title}` : `Add ${review.title}`));
    const roots = this.element("dl"); for (const [name, value] of [["Game / build root", review.path], ["Registered repository root", review.inspection.registrationRoot], ["Repository kind", review.inspection.vcs], ["Engine", `${review.engine}${review.dimension ? ` · ${review.dimension.toUpperCase()}` : ""}`]]) { roots.append(this.element("dt", name), this.element("dd", value)); } section.append(roots);
    if (review.inspection.candidates.length > 1 && review.kind !== "starter") { section.append(this.element("h3", "Game candidates in this folder")); for (const candidate of review.inspection.candidates) section.append(this.button(`${candidate.engine} · ${candidate.path}`, async () => this.preview({ path: candidate.path, kind: "adopt", engine: candidate.engine === "unknown" ? this.adoptedEngine : candidate.engine }))); }
    section.append(this.element("h3", "Exact planned file creations")); const writes = this.element("ul"); for (const path of review.writes) writes.append(this.element("li", path)); if (!review.writes.length) writes.append(this.element("li", "No files to create")); section.append(writes, this.element("p", review.kind === "starter" ? "A fresh, unique folder will be created. Interrupted work stays at the shown path." : "Existing files and nested repositories are retained. No dependency install, build or project hook runs during adoption.", "subtle"));
    section.append(this.element("h3", "Nested repositories")); if (review.inspection.nestedRepositories.length) { const list = this.element("ul"); for (const path of review.inspection.nestedRepositories) list.append(this.element("li", path)); section.append(list); } else section.append(this.element("p", "None found within the bounded scan."));
    if (review.inspection.incomplete) section.append(this.element("p", "The scan is incomplete (large, deep or unreadable folders). Other repositories and project settings may exist. Inspect the folder yourself before trusting it.", "notice"));
    for (const warning of review.inspection.warnings) section.append(this.element("p", warning, "notice"));
    section.append(this.element("h3", "Project instructions, settings and hooks")); for (const path of review.inspection.configurationPaths) section.append(this.element("code", path));
    const label = this.element("label", undefined, "trust"), trust = this.element("input"); trust.type = "checkbox"; trust.checked = this.trust; trust.disabled = this.busy;
    trust.addEventListener("change", () => { this.trust = trust.checked; this.render(); }); label.append(trust, this.element("span", "I trust instructions, settings and hooks in the game folder, its registered repository and parent configuration paths. Starting an agent with Send may execute project hooks.")); section.append(label);
    section.append(this.button(review.kind === "starter" ? "Create game" : review.kind === "open" ? "Prepare game chat" : "Add to library", async () => { this.library = await this.call("confirm", { token: review.token, trust: this.trust, revision: this.library.revision }); this.review = undefined; this.trust = false; }, !this.trust), this.button("Cancel review", async () => { this.review = undefined; this.trust = false; })); return section;
  }
  private renderGame(game: Game, generation: number): HTMLElement {
    const card = this.element("article", undefined, "game"); const cover = this.element("div", undefined, `cover ${game.engine} ${game.dimension ?? "2d"}`); cover.append(this.element("span", game.dimension === "3d" ? "◇" : "○")); card.append(cover);
    if (game.cover) void this.bridge.call("gameLibrary.cover.get", { id: game.id }).then(raw => { const result = raw as { bytes?: ArrayBuffer; mime?: string }; if (this.disposed || generation !== this.generation || !result.bytes || !result.mime?.startsWith("image/")) return; const url = URL.createObjectURL(new Blob([result.bytes], { type: result.mime })); this.urls.push(url); const image = this.element("img"); image.src = url; image.alt = `${game.title} cover`; cover.replaceChildren(image); }).catch(() => {});
    card.append(this.element("p", `${game.engine === "godot" ? "GODOT 4" : "WEB"}${game.dimension ? ` · ${game.dimension.toUpperCase()}` : ""}${game.pinned ? " · PINNED" : ""}`, "eyebrow"), this.element("h3", game.title), this.element("code", game.path));
    const actions = this.element("div", undefined, "game-actions"); if (game.unlisted) actions.append(this.button("Restore to library", async () => this.edit(game, "restore"))); else actions.append(this.button("Open chat", async () => this.preview({ kind: "open", path: game.path, engine: game.engine })));
    const group = visibleGames(this.library, this.query, this.unlisted).filter(candidate => candidate.pinned === game.pinned), position = group.findIndex(candidate => candidate.id === game.id);
    actions.append(this.button(game.pinned ? "Unpin" : "Pin", async () => this.edit(game, "pin")), this.button("Move earlier", async () => this.edit(game, "up", { query: this.query }), position <= 0), this.button("Move later", async () => this.edit(game, "down", { query: this.query }), position < 0 || position === group.length - 1)); card.append(actions);
    const details = this.element("details"), summary = this.element("summary", "Manage game"); details.append(summary);
    details.append(this.field("Display title", this.titleDrafts.get(game.id) ?? game.title, value => { this.titleDrafts.set(game.id, value); }), this.button("Rename title", async () => { await this.edit(game, "rename", { title: this.titleDrafts.get(game.id) ?? game.title }); this.titleDrafts.delete(game.id); }), this.button("Use game name", async () => { await this.edit(game, "use-game-name"); this.titleDrafts.delete(game.id); }), this.button("Discard display title draft", async () => { this.titleDrafts.delete(game.id); }));
    const uploadLabel = this.element("label", "Cover image · PNG/JPEG/WebP, up to 512 KiB"), upload = this.element("input"); upload.type = "file"; upload.accept = "image/png,image/jpeg,image/webp"; upload.disabled = this.busy;
    upload.addEventListener("change", () => { const file = upload.files?.[0]; if (!file) return; void this.action(async () => { if (file.size > MAX_COVER_BYTES) throw new Error("Cover images must be at most 512 KiB."); this.library = await this.call("cover", { revision: this.library.revision, id: game.id }, new Uint8Array(await file.arrayBuffer())); }); }); uploadLabel.append(upload); details.append(uploadLabel);
    if (game.cover) details.append(this.button("Reset cover", async () => { this.library = await this.call("cover", { revision: this.library.revision, id: game.id, remove: true }); }));
    if (!game.unlisted) details.append(this.element("p", "Unlist only hides this card. Files and chat history are retained."), this.button("Unlist game", async () => this.edit(game, "unlist"))); card.append(details); return card;
  }
}
