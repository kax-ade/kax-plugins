import type {BuildStatus, Run} from "./contract.js";

type Source = {directory: string; entry: string; exactSource?: boolean};
type Options = {
  call<T>(method: string, params: unknown): Promise<T>;
  source(): Source;
  eligible(): boolean;
  changed(): void;
  publish(value: {run: Run; native: string}): void;
};
const active = (state: string) => ["starting", "running", "capturing"].includes(state);
const uuid = (id: unknown): id is string => typeof id === "string" && /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i.test(id);

/** The host owns approval and execution; this panel owns only its current presentation. */
export class BuildPreviewPanel {
  readonly root: HTMLElement;
  private readonly options: Options;
  private disabled = true;
  private disposed = false;
  private generation = 0;
  private pending = false;
  private publishing = false;
  private timer?: ReturnType<typeof setTimeout>;
  private message = "Build the project, then play its frozen output. Approval is required each time.";
  private output = "";
  private truncated = false;
  get busy(): boolean { return this.pending; }
  constructor(host: HTMLElement, options: Options) {
    this.options = options;
    this.root = host.ownerDocument.createElement("section");
    this.root.className = "preview-build";
    this.root.setAttribute("aria-label", "Build and preview");
    this.root.innerHTML = '<div class="preview-build-heading"><h2>Build and preview</h2><div><button type="button" data-build="start">Build and preview</button><button type="button" data-build="cancel" hidden>Cancel build</button></div></div><p class="preview-build-boundary">Runs the project’s build script with your access after host approval. Scripts may modify files, run lifecycle hooks, install or download things. Dependencies must already be available; Cadre adds no install or development server command.</p><p class="preview-build-boundary">The selected output must use relative asset URLs. For Vite, set <code>base: &#39;./&#39;</code>.</p><label><input type="checkbox" name="exact-source"> Build exact committed source in a private checkout (no dependency install or reuse)</label><p class="preview-build-message" aria-live="polite"></p><div class="preview-build-diagnostics" hidden><p>Untrusted project output <span class="preview-build-truncated" hidden>· output truncated</span></p><div class="preview-build-output" role="log" aria-label="Build output"></div></div>';
    host.querySelector(".preview-controls")!.after(this.root);
    this.get<HTMLButtonElement>('[data-build="start"]').addEventListener("click", () => {void this.start();});
    this.get<HTMLButtonElement>('[data-build="cancel"]').addEventListener("click", () => {void this.cancel();});
    this.render();
  }
  private get<T extends HTMLElement = HTMLElement>(selector: string): T { return this.root.querySelector<T>(selector)!; }
  setDisabled(value: boolean): void { this.disabled = value; this.render(); }
  private update(): void { this.render(); this.options.changed(); }
  private valid(generation: number, source: Source): boolean {
    const current = this.options.source();
    return !this.disposed && this.pending && generation === this.generation && this.options.eligible()
      && source.directory === current.directory && source.entry === current.entry;
  }
  async start(): Promise<void> {
    if (this.disposed || this.disabled || this.pending || !this.options.eligible()) return;
    const generation = ++this.generation, source: Source = {...this.options.source()};
    if (this.get<HTMLInputElement>('[name="exact-source"]').checked) source.exactSource = true;
    this.pending = true; this.publishing = false; this.output = ""; this.truncated = false;
    this.message = "Preparing the build for host approval…"; this.update();
    try {
      const {build} = await this.options.call<{build: BuildStatus}>("host.build", source);
      if (!this.valid(generation, source)) {if (generation === this.generation) await this.cancel(); return;}
      await this.accept(build, generation, source);
    } catch (error) { this.fail(error, generation); }
  }
  private async accept(build: BuildStatus, generation: number, source: Source): Promise<void> {
    if (!this.valid(generation, source)) {if (generation === this.generation) await this.cancel(); return;}
    this.output = typeof build?.output?.text === "string" ? build.output.text.slice(-65_536) : "";
    this.truncated = build?.output?.truncated === true || (build?.output?.text.length ?? 0) > 65_536;
    if (active(build?.state)) {
      this.message = build.state === "capturing" ? "Freezing the completed build…" : "Building the project…";
      this.update();
      this.timer = setTimeout(() => {void this.poll(generation, source);}, 1000);
      return;
    }
    if (build?.state === "ready") {
      this.publishing = true;
      this.message = "Publishing the captured build…"; this.update();
      const result = await this.options.call<{run: Run; native: string}>("host.build.finish", {});
      if (!this.valid(generation, source)) {
        if (generation === this.generation) await this.cancel();
        if (uuid(result?.run?.id)) void this.options.call("run.stop", {runId: result.run.id}).catch(() => undefined);
        return;
      }
      this.pending = false;
      this.message = "Built output captured. The native player is starting.";
      this.options.publish(result); this.publishing = false; this.update();
      return;
    }
    this.pending = false;
    this.message = build?.state === "cancelled" ? "Build cancelled. The previous preview was kept."
      : build?.state === "uncertain" ? "Build completion is unknown. Cancellation was requested; execution will not be retried."
      : typeof build?.error === "string" ? build.error.slice(0, 2000) : "The build did not produce a preview.";
    this.update();
  }
  private async poll(generation: number, source: Source): Promise<void> {
    if (!this.valid(generation, source)) { if (this.pending) await this.cancel(); return; }
    try {
      const {build} = await this.options.call<{build: BuildStatus}>("host.build.poll", {});
      await this.accept(build, generation, source);
    } catch (error) { this.fail(error, generation); }
  }
  private fail(error: unknown, generation: number): void {
    if (this.disposed || generation !== this.generation) return;
    this.pending = false;
    const detail = (error instanceof Error ? error.message : String(error)).slice(0, 1000);
    this.message = this.publishing ? `Preview publication completion is unknown. Cancellation was requested. The previous preview may already have been replaced. Reopen this tab or choose Build and preview explicitly to start again. ${detail}` : detail;
    this.publishing = false;
    void this.options.call("host.build.cancel", {}).catch(() => undefined);
    this.update();
  }
  async cancel(): Promise<void> {
    if (!this.pending) return;
    this.generation += 1; this.pending = false;
    if (this.timer) clearTimeout(this.timer);
    this.message = this.publishing
      ? "Cancellation requested. Publication may already have replaced the previous preview. Reopen this tab or choose Build and preview explicitly to start again."
      : "Cancellation requested. The previous frozen preview remains available.";
    this.publishing = false;
    this.update();
    await this.options.call("host.build.cancel", {}).catch(() => undefined);
  }
  private render(): void {
    this.get<HTMLButtonElement>('[data-build="start"]').disabled = this.disabled || this.pending;
    this.get<HTMLInputElement>('[name="exact-source"]').disabled = this.disabled || this.pending;
    this.get<HTMLButtonElement>('[data-build="cancel"]').disabled = !this.pending;
    this.get('[data-build="cancel"]').hidden = !this.pending;
    this.get(".preview-build-message").textContent = this.message;
    this.get(".preview-build-output").textContent = this.output;
    this.get(".preview-build-diagnostics").hidden = !this.output;
    this.get(".preview-build-truncated").hidden = !this.truncated;
  }
  dispose(): void { void this.cancel(); this.disposed = true; if (this.timer) clearTimeout(this.timer); }
}
