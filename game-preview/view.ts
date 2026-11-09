import type { Capture, Envelope, Run } from "./contract.js";

type Bridge = { connect(): Promise<unknown>; call(method: string, params: unknown): Promise<unknown>; dispose(): void };
type Capabilities = { native: boolean; canWrite: boolean; reason?: string };
type Status = { run: Run; native?: string; nativeError?: string };
const invalidResponse = (): never => { throw new Error("Game Preview returned an invalid response"); };
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0 && value.length <= 4096 && !value.includes("\0");
function readCapture(value: unknown): Capture {
  if (!value || typeof value !== "object") return invalidResponse();
  const capture = value as Capture;
  if (typeof capture.revision !== "string" || !/^[a-f0-9]{64}$/.test(capture.revision)
    || !text(capture.directory) || !text(capture.entry)
    || !Number.isSafeInteger(capture.files) || capture.files < 0
    || !Number.isSafeInteger(capture.bytes) || capture.bytes < 0) return invalidResponse();
  return capture;
}
function readStatus(value: unknown): Status {
  if (!value || typeof value !== "object") return invalidResponse();
  const status = value as Status, run = status.run;
  if (!run || !text(run.id) || !["running", "stopped"].includes(run.state) || typeof run.stale !== "boolean"
    || (status.native !== undefined && !["attached", "attaching", "detached"].includes(status.native))
    || (status.nativeError !== undefined && (typeof status.nativeError !== "string" || status.nativeError.length > 2000))) return invalidResponse();
  readCapture(run.capture);
  return status;
}

/** Controls for a host-owned game surface. The frame never receives an address. */
export class GamePreviewView {
  readonly root: HTMLElement;
  private readonly win: Window & typeof globalThis;
  private readonly stage: HTMLElement;
  private readonly resize: ResizeObserver;
  private capabilities?: Capabilities;
  private capture?: Capture;
  private run?: Run;
  private observation?: unknown;
  private nativeState = "detached";
  private snapshot?: {base64: string; width: number; height: number};
  private readonly bridge: Bridge;
  private disposed = false;
  private busy = false;
  private interruptible = false;
  private stopping = false;
  private error?: string;
  private timer?: ReturnType<typeof setTimeout>;
  private epoch = 0;
  private operation = 0;
  private viewportInFlight = false;
  private viewportAgain = false;

  constructor(host: HTMLElement, bridge: Bridge) {
    this.bridge = bridge;
    this.win = host.ownerDocument.defaultView!;
    this.root = host.ownerDocument.createElement("main");
    this.root.className = "game-preview";
    this.root.innerHTML = `
      <header><div class="preview-mark" aria-hidden="true">▷</div><div><h1>Game Preview</h1><p>Play the build you chose.</p></div><span class="preview-local">Local desktop</span></header>
      <div class="preview-source" role="group" aria-label="Build source"><label>Built output folder<input name="directory" value="dist" spellcheck="false" placeholder="dist"></label><label>HTML entry<input name="entry" value="index.html" spellcheck="false" placeholder="index.html"></label><button type="button" data-action="inspect">Inspect build</button></div>
      <div class="preview-controls"><button type="button" data-action="play" class="primary">Play</button><button type="button" data-action="stop">Stop</button><button type="button" data-action="reload">Reload build</button><button type="button" data-action="observe">Read game state</button><button type="button" data-action="capture">Capture game</button></div>
      <p class="preview-status" role="status" aria-live="polite">Connecting to this workspace…</p>
      <p class="preview-error" role="alert" hidden></p>
      <p class="preview-stale" hidden>The source changed. You are still playing the captured revision. Reload when you are ready.</p>
      <section class="preview-stage" aria-label="Game surface"><div class="preview-empty"><span aria-hidden="true">▷</span><h2>Choose a public build</h2><p>Inspect a built HTML export, then play it here.</p></div></section>
      <footer><span class="preview-revision">No captured revision</span><span>Build commands are never run here.</span></footer>
      <details class="preview-observation"><summary>Game observations <span>untrusted game output</span></summary><pre aria-label="Game state">No game observation yet.</pre><img class="preview-snapshot" alt="Captured game surface" hidden></details>`;
    host.append(this.root);
    this.stage = this.get(".preview-stage");
    this.get("[data-action=inspect]").addEventListener("click", () => { void this.inspect(); });
    this.get(".preview-source").addEventListener("keydown", event => {
      if (event.key === "Enter") { event.preventDefault(); void this.inspect(); }
    });
    for (const action of ["play", "stop", "reload", "observe", "capture"] as const)
      this.get(`[data-action=${action}]`).addEventListener("click", () => { void this.perform(action); });
    this.resize = new this.win.ResizeObserver(this.viewport);
    this.resize.observe(this.stage);
    this.win.addEventListener("resize", this.viewport);
    this.win.addEventListener("scroll", this.viewport, true);
    this.root.ownerDocument.addEventListener("visibilitychange", this.visibility);
    this.render();
  }
  private get<T extends HTMLElement = HTMLElement>(selector: string): T {
    const element = this.root.querySelector<T>(selector);
    if (!element) throw new Error("The preview control is missing");
    return element;
  }
  private source(): {directory: string; entry: string} {
    return {directory: this.get<HTMLInputElement>("[name=directory]").value.trim(), entry: this.get<HTMLInputElement>("[name=entry]").value.trim()};
  }
  private async call<T>(method: string, params: unknown): Promise<T> {
    const answer = await this.bridge.call(method, params) as Envelope<T>;
    if (!answer || answer.ok !== true) throw new Error(answer && !answer.ok ? answer.error.message : "Game Preview returned an invalid response");
    return answer.value;
  }
  async start(): Promise<void> {
    try {
      await this.bridge.connect();
      if (this.disposed) return;
      const capabilities = await this.bridge.call("host.capabilities", {}) as Capabilities;
      if (!capabilities || typeof capabilities.native !== "boolean" || typeof capabilities.canWrite !== "boolean"
        || (capabilities.reason !== undefined && (typeof capabilities.reason !== "string" || capabilities.reason.length > 2000))) invalidResponse();
      if (!this.disposed) this.capabilities = capabilities;
    } catch (error) { this.fail(error); }
    if (!this.disposed) { this.render(); this.pollLater(); }
  }
  private async guarded(work: () => Promise<void>, interruptible = false): Promise<void> {
    if (this.disposed || this.busy || this.stopping || !this.capabilities?.native || !this.capabilities.canWrite) return;
    const operation = ++this.operation;
    this.busy = true; this.interruptible = interruptible; this.error = undefined; this.render();
    try { await work(); } catch (error) { if (!this.disposed && operation === this.operation) this.fail(error); }
    finally { if (operation === this.operation) { this.busy = false; this.interruptible = false; if (!this.disposed) { this.render(); this.viewport(); } } }
  }
  async inspect(): Promise<void> {
    await this.guarded(async () => {
      const epoch = this.epoch;
      const result = await this.call<{capture?: unknown}>("inspect", this.source());
      const capture = readCapture(result?.capture);
      if (!this.disposed && epoch === this.epoch) this.capture = capture;
    });
  }
  async perform(action: "play" | "stop" | "reload" | "observe" | "capture"): Promise<void> {
    if (action === "stop") {
      if (this.disposed || this.stopping || (this.busy && !this.interruptible) || !this.capabilities?.native || !this.capabilities.canWrite) return;
      this.operation += 1; this.busy = false; this.interruptible = false;
      this.stopping = true; this.error = undefined; this.render();
      const operation = this.operation;
      try { await this.stop(); } catch (error) { if (!this.disposed && operation === this.operation) this.fail(error); }
      finally { this.stopping = false; if (!this.disposed) { this.render(); this.viewport(); } }
      return;
    }
    await this.guarded(async () => {
      const operation = this.operation;
      if (action === "observe" || action === "capture") {
        if (!this.run || this.run.state !== "running") return;
        const epoch = this.epoch, id = this.run.id;
        const answer = action === "observe" ? await this.call<unknown>("game.observe", {runId: id}) : await this.bridge.call("game.capture", {runId: id});
        if (!this.disposed && epoch === this.epoch && this.run?.id === id) {
          this.get<HTMLDetailsElement>(".preview-observation").open = true;
          if (action === "observe") this.observation = answer;
          else {
            const image = answer as {mime?: string; bytes?: ArrayBuffer; width?: number; height?: number};
            if (image.mime !== "image/png" || !(image.bytes instanceof ArrayBuffer) || image.bytes.byteLength > 4 * 1024 * 1024
              || !Number.isInteger(image.width) || !Number.isInteger(image.height) || image.width! < 1 || image.height! < 1 || image.width! > 2048 || image.height! > 2048) throw new Error("Invalid game snapshot");
            const bytes = new Uint8Array(image.bytes);
            if (![137, 80, 78, 71, 13, 10, 26, 10].every((byte, index) => bytes[index] === byte)) throw new Error("Invalid game snapshot");
            let binary = "";
            for (let offset = 0; offset < bytes.length; offset += 8192) binary += String.fromCharCode(...bytes.subarray(offset, offset + 8192));
            this.snapshot = {base64: this.win.btoa(binary), width: image.width!, height: image.height!};
          }
        }
        return;
      }
      if (this.run?.state === "running") {
        if (action !== "reload") return;
        await this.stop();
      }
      if (this.disposed || operation !== this.operation || this.root.ownerDocument.visibilityState === "hidden") return;
      const epoch = ++this.epoch;
      const result = readStatus(await this.call<unknown>("run.start", this.source()));
      if (this.disposed || epoch !== this.epoch) {
        void this.bridge.call("run.stop", {runId: result.run.id}).catch(() => undefined);
        return;
      }
      this.run = result.run; this.nativeState = result.native ?? "detached"; this.error = result.nativeError; this.capture = result.run.capture; this.observation = undefined; this.snapshot = undefined;
    }, action === "observe" || action === "capture");
  }
  private async stop(): Promise<void> {
    const run = this.run;
    this.epoch += 1;
    if (!run || run.state !== "running") return;
    const result = readStatus(await this.call<unknown>("run.stop", {runId: run.id}));
    if (result.run.id !== run.id) invalidResponse();
    if (!this.disposed && this.run?.id === run.id) { this.run = result.run; this.error = result.nativeError; }
  }
  private fail(error: unknown): void { this.error = (error instanceof Error ? error.message : String(error)).slice(0, 2000); }
  private pollLater(): void {
    if (!this.disposed) this.timer = setTimeout(() => { void this.poll(); }, 1000);
  }
  private async poll(): Promise<void> {
    const run = this.run, epoch = this.epoch;
    try {
      if (!this.disposed && !this.busy && !this.stopping && run?.state === "running") {
        const result = readStatus(await this.call<unknown>("run.poll", {runId: run.id}));
        if (result.run.id !== run.id) invalidResponse();
        if (!this.disposed && this.epoch === epoch && this.run?.id === run.id) {
          if (result.run.state !== "running") {
            this.epoch += 1; this.operation += 1; this.busy = false; this.interruptible = false;
          }
          this.run = result.run; this.nativeState = result.native ?? "detached"; this.error = result.nativeError; this.render(); this.viewport();
        }
      }
    } catch (error) { if (!this.disposed && epoch === this.epoch && this.run?.id === run?.id) { this.fail(error); this.render(); } }
    finally { this.pollLater(); }
  }
  private readonly visibility = (): void => {
    if (this.root.ownerDocument.visibilityState === "hidden") {
      const run = this.run;
      this.epoch += 1;
      this.operation += 1; this.busy = false; this.interruptible = false;
      if (run?.state === "running") {
        void this.perform("stop");
      }
      this.render();
    }
    this.viewport();
  };
  private readonly viewport = (): void => {
    if (this.disposed) return;
    if (this.viewportInFlight) { this.viewportAgain = true; return; }
    const rect = this.stage.getBoundingClientRect();
    this.viewportInFlight = true;
    void this.bridge.call("host.viewport", {runId: this.run?.id, viewport: {x: rect.x, y: rect.y, width: rect.width, height: rect.height,
      visible: this.run?.state === "running" && this.root.ownerDocument.visibilityState !== "hidden"}})
      .catch(() => undefined).finally(() => {
        this.viewportInFlight = false;
        if (this.viewportAgain) { this.viewportAgain = false; this.viewport(); }
      });
  };
  private render(): void {
    const allowed = this.capabilities?.native && this.capabilities.canWrite, running = this.run?.state === "running";
    for (const button of this.root.querySelectorAll<HTMLButtonElement>("button")) button.disabled = this.busy || this.stopping || !allowed;
    this.get<HTMLButtonElement>("[data-action=play]").disabled ||= running;
    this.get<HTMLButtonElement>("[data-action=stop]").disabled = !running || !allowed || this.stopping || (this.busy && !this.interruptible);
    this.get<HTMLButtonElement>("[data-action=observe]").disabled ||= !running || this.nativeState !== "attached";
    this.get<HTMLButtonElement>("[data-action=capture]").disabled ||= !running || this.nativeState !== "attached";
    this.get(".preview-status").textContent = this.busy ? "Working…" : this.capabilities?.reason ?? (running ? this.nativeState === "attached" ? "Playing the captured build" : "Attaching the native game…" : this.run ? "Stopped. Play captures the current build again." : this.capabilities ? "Ready to inspect a public build" : "Connecting to this workspace…");
    this.get(".preview-error").hidden = !this.error;
    this.get(".preview-error").textContent = this.error ?? "";
    this.get(".preview-stale").hidden = !this.run?.stale;
    this.get(".preview-empty").hidden = running;
    const capture = running ? this.run!.capture : this.capture;
    this.get(".preview-revision").textContent = capture ? `${capture.revision.slice(0, 12)} · ${capture.files} files · ${Math.round(capture.bytes / 1024)} KiB` : "No captured revision";
    const image = this.get<HTMLImageElement>(".preview-snapshot");
    image.hidden = !this.snapshot;
    if (this.snapshot) { image.src = `data:image/png;base64,${this.snapshot.base64}`; image.width = this.snapshot.width; image.height = this.snapshot.height; }
    else image.removeAttribute("src");
    this.get(".preview-observation pre").textContent = this.observation === undefined ? "No game observation yet." : JSON.stringify(this.observation, null, 2);
  }
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true; this.epoch += 1;
    if (this.timer) clearTimeout(this.timer);
    if (this.run?.state === "running") void this.bridge.call("run.stop", {runId: this.run.id}).catch(() => undefined);
    this.resize.disconnect();
    this.win.removeEventListener("resize", this.viewport);
    this.win.removeEventListener("scroll", this.viewport, true);
    this.root.ownerDocument.removeEventListener("visibilitychange", this.visibility);
    this.bridge.dispose();
  }
}
