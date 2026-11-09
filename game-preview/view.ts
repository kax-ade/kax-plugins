import { SpotEvidenceView } from "./evidence.js";
import type { Capture, Envelope, Run } from "./contract.js";

type Bridge = { connect(): Promise<unknown>; call(method: string, params: unknown): Promise<unknown>; dispose(): void };
type Capabilities = { native: boolean; canWrite: boolean; reason?: string; evidence?: boolean; evidenceReason?: string };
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
  private readonly evidence: SpotEvidenceView;
  private readonly resize: ResizeObserver;
  private capabilities?: Capabilities;
  private capture?: Capture;
  private run?: Run;
  private observation?: unknown;
  private nativeState = "detached";
  private snapshot?: {base64: string; width: number; height: number};
  private readonly bridge: Bridge;
  private readonly live: LiveControlsPanel;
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
  private evidenceRefreshInFlight = false;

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
    this.live = new LiveControlsPanel(this.root, {
      guard: work => this.guarded(work),
      read: runId => this.call("game.controls", {runId}),
      apply: (runId,command) => this.call("game.control", {runId,command}),
    });
    this.evidence = new SpotEvidenceView(this.root, bridge);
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
    if (this.disposed || this.busy || this.stopping || this.root.ownerDocument.visibilityState === "hidden" || !this.capabilities?.native || !this.capabilities.canWrite) return;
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
    if (result.run.state !== "stopped") throw new Error("The game is still running. Stop it before reloading.");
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
      if (!this.disposed && !this.evidenceRefreshInFlight) {
        this.evidenceRefreshInFlight = true;
        void this.evidence.refresh().catch(() => undefined).finally(() => { this.evidenceRefreshInFlight = false; });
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
    }
    this.render();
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
    this.evidence.setAvailable(this.capabilities?.evidence === true, this.run?.state === "running" && this.nativeState === "attached" && this.root.ownerDocument.visibilityState !== "hidden", this.capabilities?.evidenceReason);
    const allowed = this.capabilities?.native && this.capabilities.canWrite && this.root.ownerDocument.visibilityState !== "hidden", running = this.run?.state === "running";
    for (const button of this.root.querySelectorAll<HTMLButtonElement>(".preview-source button,.preview-controls button")) button.disabled = this.busy || this.stopping || !allowed;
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
    this.live.setSession(running && this.nativeState === "attached" && allowed ? {runId:this.run!.id,revision:this.run!.capture.revision} : undefined, this.busy || !allowed);
  }
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true; this.epoch += 1;
    this.live.setSession(undefined,true);
    if (this.timer) clearTimeout(this.timer);
    if (this.run?.state === "running") void this.bridge.call("run.stop", {runId: this.run.id}).catch(() => undefined);
    this.resize.disconnect();
    this.win.removeEventListener("resize", this.viewport);
    this.win.removeEventListener("scroll", this.viewport, true);
    this.root.ownerDocument.removeEventListener("visibilitychange", this.visibility);
    this.evidence.dispose();
    this.bridge.dispose();
  }
}

/** Values have already crossed the fixed native schema validator. */
export interface LiveDescriptor {
  version: 1; schemaRevision: string; lastSequence: number;
  capabilities: {pause: boolean; rates: number[]; starts: boolean; values: boolean; reset: boolean; clearRuntimeSaves: boolean};
  saveScope: {id: string; revision: string; label: string} | null;
  simulation: {paused: boolean; rate: number; tick: number; timeMs: number; seed: number; startId: string | null; faulted: boolean; droppedMs: number};
  starts: {id: string; label: string}[];
  values: ({id: string; label: string; kind: "boolean"; value: boolean} | {id: string; label: string; kind: "number"; value: number; min: number; max: number; step: number} | {id: string; label: string; kind: "enum"; value: string; options: string[]})[];
  moments: {id: string; label: string; targetMs: number; observedMs: number | null; source: "game-reported"}[];
}
type Answer = {status: "available" | "applied"; descriptor: LiveDescriptor} | {status: "unavailable"; reason: string};
type Options = {
  guard(work: () => Promise<void>): Promise<void>;
  read(runId: string): Promise<unknown>;
  apply(runId: string, command: Record<string, unknown>): Promise<unknown>;
};

/** No engine claim is inferred from an acknowledgment. All mutations are explicit. */
export class LiveControlsPanel {
  readonly root: HTMLElement;
  private readonly body: HTMLElement;
  private readonly refresh: HTMLButtonElement;
  private readonly options: Options;
  private scope?: {runId: string; revision: string};
  private generation = 0;
  private descriptor?: LiveDescriptor;
  private disabled = true;
  private message = "Play a build, then read its optional controls.";
  constructor(host: HTMLElement, options: Options) {
    this.options = options;
    this.root = host.ownerDocument.createElement("section");
    this.root.className = "live-controls";
    this.root.setAttribute("aria-label", "Live controls");
    this.root.innerHTML = '<div class="live-heading"><h2>Live controls</h2><button type="button" data-live="refresh">Read controls</button></div><p class="live-boundary">Pause and speed affect only the cooperative simulation. Timers, audio, network and other game code may continue.</p><p class="live-temporary">Value edits are temporary until this build is reloaded.</p><div class="live-body"></div>';
    host.append(this.root);
    this.body = this.root.querySelector(".live-body")!;
    this.refresh = this.root.querySelector("[data-live=refresh]")!;
    this.refresh.onclick = () => { void this.read(); };
    this.render();
  }
  setSession(scope: {runId: string; revision: string} | undefined, disabled: boolean): void {
    if (scope?.runId !== this.scope?.runId || scope?.revision !== this.scope?.revision) {
      this.scope = scope; this.generation++; this.descriptor = undefined;
      this.message = scope ? "Read the game's optional Live controls." : "Live controls unavailable. Play an attached build first.";
      this.render();
    }
    this.disabled = disabled || !scope;
    this.updateDisabled();
  }
  private updateDisabled(): void {
    this.refresh.disabled = this.disabled;
    for (const input of this.body.querySelectorAll<HTMLInputElement | HTMLSelectElement | HTMLButtonElement>("input,select,button")) {
      input.disabled = this.disabled || input.dataset.unavailable === "true";
      if (input.dataset.live === "clear") input.disabled ||= !this.body.querySelector<HTMLInputElement>("[data-live=confirm]")?.checked;
    }
  }
  private publish(value: unknown, expected: "available" | "applied"): void {
    const answer = value as Answer;
    if (!answer || answer.status !== expected) {
      this.descriptor = undefined;
      this.message = answer?.status === "unavailable" && typeof answer.reason === "string" ? answer.reason.slice(0,2000) : "Live controls returned an invalid response. No automatic retry was made.";
      this.render(); return;
    }
    // The trusted host validates the full closed descriptor before forwarding.
    // Still refuse malformed shapes rather than rendering an arbitrary frame result.
    const d = answer.descriptor;
    if (!d || d.version !== 1 || typeof d.schemaRevision !== "string" || !d.simulation || !d.capabilities || !Array.isArray(d.values) || d.values.length > 64 || !Array.isArray(d.starts) || d.starts.length > 32 || !Array.isArray(d.moments) || d.moments.length > 64) throw new Error("Invalid Live descriptor");
    this.descriptor = d;
    this.message = expected === "applied" ? "Command acknowledged by the game. State below is game-reported." : "Controls and state below are game-reported.";
    this.render();
  }
  async read(): Promise<void> {
    await this.options.guard(async () => {
      const scope = this.scope, generation = this.generation;
      if (!scope) return;
      this.descriptor = undefined; this.message = "Reading controls…"; this.render();
      try {
        const answer = await this.options.read(scope.runId);
        if (generation === this.generation && this.scope === scope) this.publish(answer,"available");
      } catch (error) {
        if (generation === this.generation && this.scope === scope) {this.message = "Live controls are unavailable. Read again only when you choose."; this.render();}
        throw error;
      }
    });
  }
  async command(descriptor: LiveDescriptor, fields: Record<string, unknown> | (() => Record<string, unknown>)): Promise<void> {
    await this.options.guard(async () => {
      const scope = this.scope, generation = this.generation;
      if (!scope || this.descriptor !== descriptor) return;
      const command = typeof fields === "function" ? fields() : fields;
      this.descriptor = undefined; this.message = "Waiting for the game. No automatic retry will be made."; this.render();
      try {
        const answer = await this.options.apply(scope.runId,{...command,schemaRevision:descriptor.schemaRevision});
        if (generation === this.generation && this.scope === scope) this.publish(answer,"applied");
      } catch (error) {
        if (generation === this.generation && this.scope === scope) {this.message = "Command completion is unknown. The game may have changed. Read controls before another action."; this.render();}
        throw error;
      }
    });
  }
  private render(): void {
    this.body.replaceChildren();
    const doc = this.root.ownerDocument;
    const element = <K extends keyof HTMLElementTagNameMap>(tag: K, text?: string) => {
      const item = doc.createElement(tag); if (text !== undefined) item.textContent = text; return item;
    };
    const status = element("p",this.message); status.className = "live-status"; status.setAttribute("aria-live","polite"); this.body.append(status);
    const d = this.descriptor;
    if (!d) { this.updateDisabled(); return; }
    const sim = d.simulation, caps = d.capabilities;
    const state = element("p",`${sim.faulted ? "Faulted · " : ""}${sim.paused ? "Paused" : "Running"} · ${sim.rate}× · ${sim.tick} ticks · ${(sim.timeMs/1000).toFixed(2)} s · seed ${sim.seed} · dropped ${(sim.droppedMs/1000).toFixed(2)} s`);
    state.className = "live-state"; this.body.append(state);
    const row = element("div"); row.className = "live-actions"; this.body.append(row);
    const button = (host: HTMLElement, name: string, title: string, supported: boolean, run: () => void) => {
      const item = element("button",title); item.type = "button"; item.dataset.live = name; item.dataset.unavailable = String(!supported); item.onclick = run; host.append(item); return item;
    };
    button(row,"pause",caps.pause ? sim.paused ? "Resume simulation" : "Pause simulation" : "Pause unavailable",caps.pause && !sim.faulted,()=>{void this.command(d,{kind:"pause",paused:!sim.paused});});
    for (const rate of [1,2,4]) {
      const item = button(row,`rate-${rate}`,`${rate}×`,caps.rates.includes(rate) && !sim.faulted,()=>{void this.command(d,{kind:"rate",rate});});
      item.setAttribute("aria-label",`Simulation speed ${rate}×`); item.setAttribute("aria-pressed",String(sim.rate === rate));
    }
    const seedLabel = element("label","Seed"); const seedInput = element("input"); seedInput.type = "number"; seedInput.min = "0"; seedInput.max = "4294967295"; seedInput.step = "1"; seedInput.value = String(sim.seed); seedInput.dataset.live = "seed"; seedLabel.append(seedInput); this.body.append(seedLabel);
    const chosenSeed = () => { const value = seedInput.valueAsNumber; if (!Number.isInteger(value) || value < 0 || value > 0xffffffff) throw new Error("Choose an unsigned 32-bit seed"); return value; };
    const withSeed = (fields: Record<string,unknown>) => { void this.command(d,()=>({...fields,seed:chosenSeed()})); };
    const starts = element("div"); starts.className = "live-actions"; this.body.append(starts);
    if (!caps.starts || !d.starts.length) starts.append(element("span","Named starts unavailable"));
    for (const start of d.starts) button(starts,`start-${start.id}`,start.label,caps.starts,()=>withSeed({kind:"start",startId:start.id}));
    button(starts,"reset",caps.reset ? "Reset, keep runtime saves" : "Reset unavailable",caps.reset,()=>withSeed({kind:"reset",clearRuntimeSaves:false}));
    if (caps.clearRuntimeSaves && d.saveScope) {
      const scope = d.saveScope, confirmation = element("label"); confirmation.className = "live-clear";
      const check = element("input"); check.type = "checkbox"; check.dataset.live = "confirm";
      confirmation.append(check,doc.createTextNode(` Clear only “${scope.label}” (${scope.id}, ${scope.revision}) for run ${this.scope!.runId}. This cannot be undone.`)); this.body.append(confirmation);
      check.onchange = () => this.updateDisabled();
      button(this.body,"clear","Reset and clear runtime saves",true,()=>{if(check.checked)withSeed({kind:"reset",clearRuntimeSaves:true,saveScope:{id:scope.id,revision:scope.revision}});});
    } else this.body.append(element("p","Scoped save clearing unavailable."));
    const values = element("div"); values.className = "live-values"; this.body.append(values);
    if (!caps.values || !d.values.length) values.append(element("p","Live value editing unavailable."));
    for (const value of d.values) {
      const label = element("label",value.label);
      const input = value.kind === "enum" ? element("select") : element("input"); input.dataset.valueId = value.id;
      if (input instanceof doc.defaultView!.HTMLSelectElement && value.kind === "enum") for (const option of value.options) {const item = element("option",option); item.value = option; input.append(item);}
      if (input instanceof doc.defaultView!.HTMLInputElement) {
        input.type = value.kind === "boolean" ? "checkbox" : "number";
        if (value.kind === "boolean") input.checked = value.value;
        if (value.kind === "number") {input.min=String(value.min);input.max=String(value.max);input.step=String(value.step);}
      }
      input.value = String(value.value); input.dataset.unavailable = String(!caps.values || sim.faulted); label.append(input); values.append(label);
      button(values,`value-${value.id}`,`Apply ${value.label}`,caps.values && !sim.faulted,()=>{
        void this.command(d,{kind:"setValues",changes:[{id:value.id,value:value.kind === "boolean" ? (input as HTMLInputElement).checked : value.kind === "number" ? (input as HTMLInputElement).valueAsNumber : input.value}]});
      });
    }
    const moments = element("div"); moments.className = "live-moments"; moments.append(element("h3","Moment targets and reported observations")); this.body.append(moments);
    if (!d.moments.length) moments.append(element("p","No authored moments."));
    for (const moment of d.moments) moments.append(element("p",`${moment.label} · target ${(moment.targetMs/1000).toFixed(2)} s · ${moment.observedMs === null ? "not observed" : `game-reported ${(moment.observedMs/1000).toFixed(2)} s`} · seed ${sim.seed} · start ${sim.startId ?? "default"}`));
    this.updateDisabled();
  }
}
