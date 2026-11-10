type Snapshot = { server: string; accountId: string; gameId: string; title: string; uploadedVersion?: { id: string; number: number } | null; publishedVersion?: { id: string; number: number } | null; publicationAvailable: boolean; remixAvailable: boolean; remixSettingsAvailable: boolean; allowRemix?: boolean };
type Bridge = { connect(): Promise<void>; call(method: string, params?: unknown): Promise<unknown>; dispose(): void };
export class ArcadeView {
  private disposed = false;
  private busy = false;
  private snapshot?: Snapshot;
  constructor(private root: HTMLElement, private bridge: Bridge) {}
  async start() {
    this.root.innerHTML = `<main class="arcade"><header><h1>Gear Zero Arcade</h1><p>Publish an uploaded playable version or change remix permissions. Each change needs your confirmation.</p></header><section><label>Game folder within this workspace<input id="arcade-project" value="." spellcheck="false"></label><button id="arcade-refresh">Refresh Arcade</button><p id="arcade-notice" role="status"></p><dl id="arcade-details"></dl><div class="toolbar"><button id="arcade-publish" disabled>Review public publication</button><button id="arcade-remix" disabled>Review remix permission</button></div><p class="muted">Upload a private playable version and connect your account in Gear Zero Sync first. Arcade changes do not upload local files.</p></section></main>`;
    this.el<HTMLInputElement>("arcade-project").oninput = () => { this.snapshot = undefined; this.render(); };
    this.el("arcade-refresh").onclick = () => void this.run(() => this.refresh());
    this.el("arcade-publish").onclick = () => void this.run(() => this.change("publish"));
    this.el("arcade-remix").onclick = () => void this.run(() => this.change("remix"));
    if (!this.disposed) await this.run(() => this.refresh());
  }
  private el<T extends HTMLElement = HTMLElement>(id: string): T { return this.root.querySelector(`#${id}`)!; }
  private async call(method: string, params: Record<string, unknown> = {}) {
    const response = await this.bridge.call(method, { ...params, project: this.el<HTMLInputElement>("arcade-project").value.trim() || "." });
    const binary = response as { encoding?: string; bytes?: ArrayBuffer };
    const result = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer
      ? JSON.parse(new TextDecoder().decode(binary.bytes)) : response) as { ok?: boolean; value?: unknown; error?: { message?: string } };
    if (!result?.ok) throw new Error(result?.error?.message ?? "Arcade could not confirm this request. Refresh and review again.");
    return result.value;
  }
  private async run(action: () => Promise<void>) {
    if (this.busy || this.disposed) return;
    this.busy = true; this.render(); this.el("arcade-notice").textContent = "Checking current account and game…";
    try { await action(); }
    catch (error) { if (!this.disposed) { this.snapshot = undefined; this.el("arcade-notice").textContent = error instanceof Error ? error.message : "Refresh Arcade and review again."; } }
    finally { this.busy = false; if (!this.disposed) this.render(); }
  }
  private async refresh() {
    await this.bridge.connect();
    if (this.disposed) return;
    const snapshot = await this.call("arcade.inspect") as Snapshot;
    if (!this.disposed) { this.snapshot = snapshot; this.el("arcade-notice").textContent = "Current account and game checked. Choose a change to review."; }
  }
  private async change(action: "publish" | "remix") {
    if (!this.snapshot) return;
    const allowRemix = action === "remix" ? !this.snapshot.allowRemix : undefined;
    const prepared = await this.call("arcade.prepare", { action, ...(allowRemix === undefined ? {} : { allowRemix }) }) as { token: string };
    if (this.disposed) return;
    this.el("arcade-notice").textContent = "Review the confirmation in Gear Cadre to continue.";
    await this.call("arcade.commit", { token: prepared.token });
    if (this.disposed) return;
    await this.refresh();
    if (!this.disposed) this.el("arcade-notice").textContent = action === "publish" ? "Publication confirmed by Gear Zero. Current game state refreshed." : "Remix permission confirmed by Gear Zero. Current game state refreshed.";
  }
  private render() {
    if (this.disposed) return;
    const s = this.snapshot;
    this.el<HTMLInputElement>("arcade-project").disabled = this.busy;
    this.el<HTMLButtonElement>("arcade-refresh").disabled = this.busy;
    this.el<HTMLButtonElement>("arcade-publish").disabled = this.busy || !s?.publicationAvailable || !s.uploadedVersion || s.uploadedVersion.id === s.publishedVersion?.id;
    const remix = this.el<HTMLButtonElement>("arcade-remix");
    remix.disabled = this.busy || !s?.remixAvailable || !s.remixSettingsAvailable || typeof s.allowRemix !== "boolean";
    remix.textContent = s?.allowRemix ? "Review disabling remix" : "Review enabling remix";
    const details = this.el("arcade-details"); details.replaceChildren();
    if (!s) return;
    for (const [name, value] of [["Environment", s.server], ["Account", s.accountId], ["Game", `${s.title} (${s.gameId})`], ["Uploaded playable", s.uploadedVersion ? `${s.uploadedVersion.number} (${s.uploadedVersion.id})` : "None"], ["Public version", s.publishedVersion ? `${s.publishedVersion.number} (${s.publishedVersion.id})` : "None"], ["Remix", typeof s.allowRemix === "boolean" ? s.allowRemix ? "Allowed" : "Not allowed" : "Unavailable"]]) {
      const dt = this.root.ownerDocument.createElement("dt"), dd = this.root.ownerDocument.createElement("dd"); dt.textContent = name; dd.textContent = value; details.append(dt, dd);
    }
  }
  dispose() { this.disposed = true; this.bridge.dispose(); }
}
