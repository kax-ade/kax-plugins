import type { Capture, Envelope, Run } from "./contract.js";
import {BuildPreviewPanel} from "./build.js";
import { SpotEvidenceView } from "./evidence.js";

type Bridge = { connect(): Promise<unknown>; call(method: string, params: unknown, options?: {timeoutMs?: number}): Promise<unknown>; dispose(): void };
type Capabilities = { receiptHandoff?: boolean; native: boolean; canWrite: boolean; evidence?: boolean; evidenceReason?: string; reason?: string };
type Status = { run: Run; native?: string; nativeError?: string };
const invalidResponse = (): never => { throw new Error("Game Preview returned an invalid response"); };
const text = (value: unknown): value is string => typeof value === "string" && value.length > 0 && value.length <= 4096 && !value.includes("\0");
function readCapture(value: unknown): Capture {
  if (!value || typeof value !== "object") return invalidResponse();
  const capture = value as Capture;
  if (!text(capture.revision) || !/^[a-f0-9]{64}$/.test(capture.revision) || !text(capture.directory) || !text(capture.entry)
    || !Number.isSafeInteger(capture.files) || capture.files < 0 || !Number.isSafeInteger(capture.bytes) || capture.bytes < 0) return invalidResponse();
  return capture;
}
function readStatus(value: unknown): Status {
  if (!value || typeof value !== "object") return invalidResponse();
  const status = value as Status, run = status.run;
  if (!run || !text(run.id) || !["running", "stopped"].includes(run.state) || typeof run.stale !== "boolean") return invalidResponse();
  readCapture(run.capture);
  if (status.native !== undefined && !["attached", "attaching", "detached"].includes(status.native)) return invalidResponse();
  if (status.nativeError !== undefined && (!text(status.nativeError) || status.nativeError.length > 2000)) return invalidResponse();
  return status;
}
function readCapabilities(value: unknown): Capabilities {
  if (!value || typeof value !== "object") return invalidResponse();
  const capabilities = value as Capabilities;
  if (typeof capabilities.native !== "boolean" || typeof capabilities.canWrite !== "boolean"
    || (capabilities.receiptHandoff !== undefined && typeof capabilities.receiptHandoff !== "boolean")
    || (capabilities.evidence !== undefined && typeof capabilities.evidence !== "boolean")
    || (capabilities.reason !== undefined && (!text(capabilities.reason) || capabilities.reason.length > 2000))
    || (capabilities.evidenceReason !== undefined && (!text(capabilities.evidenceReason) || capabilities.evidenceReason.length > 2000))) return invalidResponse();
  return capabilities;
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
  private readonly live: LiveControlsPanel;
  private readonly build: BuildPreviewPanel;
  private readonly evidence: SpotEvidenceView;
  private readonly pacing: PacingPanel;
  private disposed = false;
  private busy = false;
  private interruptible = false;
  private stopping = false;
  private operation = 0;
  private error?: string;
  private timer?: ReturnType<typeof setTimeout>;
  private epoch = 0;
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
      <p class="preview-stale" hidden>The source changed. You are still playing the captured revision. Rebuild the export, then reload when you are ready.</p>
      <section class="preview-stage" aria-label="Game surface"><div class="preview-empty"><span aria-hidden="true">▷</span><h2>Choose a public build</h2><p>Inspect a built HTML export, then play it here.</p></div></section>
      <footer><span class="preview-revision">No captured revision</span><span>Build scripts require approval each time.</span></footer>
      <details class="preview-observation"><summary>Game observations <span>untrusted game output</span></summary><pre aria-label="Game state">No game observation yet.</pre><img class="preview-snapshot" alt="Captured game surface" hidden></details>`;
    host.append(this.root);
    this.stage = this.get(".preview-stage");
    this.build = new BuildPreviewPanel(this.root, {
      call: (method, params) => this.call(method, params), source: () => this.source(),
      eligible: () => !this.disposed && !this.busy && !!this.capabilities?.native && this.capabilities.canWrite && this.root.ownerDocument.visibilityState !== "hidden",
      changed: () => { if (!this.disposed) this.render(); },
      publish: result => {
        this.epoch += 1; this.run = result.run; this.capture = result.run.capture; this.nativeState = result.native;
        this.observation = undefined; this.snapshot = undefined; this.render(); this.viewport();
      },
    });
    this.get(".preview-source").addEventListener("input", () => {void this.build.cancel();});
    this.live = new LiveControlsPanel(this.root, {
      guard: work => this.guarded(work),
      read: runId => this.call("game.controls", {runId}),
      apply: (runId,command) => this.call("game.control", {runId,command}),
      prepareSource: runId => this.call("game.source.prepare", {runId}),
      saveSource: (runId,token) => this.call("game.source.save", {runId,token}),
    });
    this.evidence = new SpotEvidenceView(this.root, bridge);
    this.pacing = new PacingPanel(this.root, this.bridge);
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
      this.capabilities = readCapabilities(await this.bridge.call("host.capabilities", {}));
      if (this.capabilities.receiptHandoff && this.capabilities.native && this.capabilities.canWrite) {
        const epoch=this.epoch;
        const pendingRaw = await this.call<unknown>("host.receipt.play",{});
        const pending = pendingRaw === null ? null : readStatus(pendingRaw);
        if (pending && (pending.run.state !== "running" || !pending.native)) invalidResponse();
        if (pending) {
          if(this.disposed || epoch!==this.epoch) {void this.bridge.call("run.stop",{runId:pending.run.id}).catch(()=>undefined);return;}
          this.epoch++;this.run=pending.run;this.capture=pending.run.capture;this.nativeState=pending.native ?? "detached";
          this.observation=undefined;this.snapshot=undefined;this.render();this.viewport();
        }
      }
    } catch (error) { this.fail(error); }
    if (!this.disposed) { this.render(); this.pollLater(); }
  }
  private async guarded(work: () => Promise<void>, interruptible = false): Promise<void> {
    if (this.disposed || this.busy || this.stopping || this.root.ownerDocument.visibilityState === "hidden" || this.build.busy || !this.capabilities?.native || !this.capabilities.canWrite) return;
    const operation = ++this.operation;
    this.busy = true; this.interruptible = interruptible; this.error = undefined; this.render();
    try { await work(); } catch (error) { if (!this.disposed && operation === this.operation) this.fail(error); }
    finally { if (operation === this.operation) { this.busy = false; this.interruptible = false; if (!this.disposed) { this.render(); this.viewport(); } } }
  }
  async inspect(): Promise<void> {
    await this.guarded(async () => {
      const epoch = this.epoch;
      const result = await this.call<{capture: unknown}>("inspect", this.source());
      const capture = readCapture(result?.capture);
      if (!this.disposed && epoch === this.epoch) this.capture = capture;
    });
  }
  async perform(action: "play" | "stop" | "reload" | "observe" | "capture"): Promise<void> {
    if (action === "stop") {
      if (this.disposed || this.stopping || (this.busy && !this.interruptible) || !this.capabilities?.native || !this.capabilities.canWrite) return;
      this.operation += 1; this.busy = false; this.interruptible = false; this.stopping = true; this.error = undefined; this.render();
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
        if (this.disposed || operation !== this.operation || this.root.ownerDocument.visibilityState === "hidden") return;
      }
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
    if (result.run.id !== run.id || result.run.state !== "stopped") throw new Error("The game is still running. Stop it before reloading.");
    if (!this.disposed && this.run?.id === run.id) { this.run = result.run; this.nativeState = result.native ?? "detached"; this.error = result.nativeError; }
  }
  private fail(error: unknown): void { this.error = (error instanceof Error ? error.message : String(error)).slice(0, 2000); }
  private pollLater(): void {
    if (!this.disposed) this.timer = setTimeout(() => { void this.poll(); }, 1000);
  }
  private async poll(): Promise<void> {
    const run = this.run, epoch = this.epoch;
    try {
      if (!this.disposed && !this.busy && !this.stopping && !this.build.busy && run?.state === "running") {
        const result = readStatus(await this.call<unknown>("run.poll", {runId: run.id}));
        if (result.run.id !== run.id) invalidResponse();
        if (!this.disposed && this.epoch === epoch && this.run?.id === run.id) {
          if (result.run.state !== "running") { this.epoch += 1; this.operation += 1; this.busy = false; this.interruptible = false; }
          this.run = result.run; this.nativeState = result.native ?? "detached"; this.error = result.nativeError; this.render(); this.viewport();
        }
      }
      if (!this.disposed && !this.evidenceRefreshInFlight) {
        this.evidenceRefreshInFlight = true;
        void this.evidence.refresh().catch(() => undefined).finally(() => { this.evidenceRefreshInFlight = false; });
      }
    } catch (error) { if (!this.disposed) { this.fail(error); this.render(); } }
    finally { this.pollLater(); }
  }
  private readonly visibility = (): void => {
    if (this.root.ownerDocument.visibilityState === "hidden") {
      void this.build.cancel();
      const run = this.run;
      this.epoch += 1;
      this.operation += 1; this.busy = false; this.interruptible = false;
      if (run?.state === "running") void this.perform("stop");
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
    const allowed = this.capabilities?.native && this.capabilities.canWrite && this.root.ownerDocument.visibilityState !== "hidden", running = this.run?.state === "running";
    this.evidence.setAvailable(this.capabilities?.evidence === true,
      running && this.nativeState === "attached" && this.root.ownerDocument.visibilityState !== "hidden",
      this.capabilities?.evidenceReason);
    for (const button of this.root.querySelectorAll<HTMLButtonElement>(".preview-source button,.preview-controls button")) button.disabled = this.busy || this.stopping || this.build.busy || !allowed;
    for (const input of this.root.querySelectorAll<HTMLInputElement>(".preview-source input")) input.disabled = this.busy || this.stopping || this.build.busy || !allowed;
    this.build.setDisabled(this.busy || this.stopping || this.build.busy || !allowed);
    this.get<HTMLButtonElement>("[data-action=play]").disabled ||= running;
    this.get<HTMLButtonElement>("[data-action=stop]").disabled = !running || !allowed || this.stopping || this.build.busy || (this.busy && !this.interruptible);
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
    this.live.setSession(running && this.nativeState === "attached" && allowed ? {runId:this.run!.id,revision:this.run!.capture.revision} : undefined, this.busy || this.stopping || this.build.busy || !allowed);
    this.pacing.setAllowed(!!allowed);
  }
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true; this.epoch += 1; this.operation += 1;
    this.build.dispose();
    this.live.setSession(undefined,true);
    this.pacing.dispose();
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
type Moment = {id:string;name:string;seconds:number|null;from:"start"|"round"};
type Inspection = {capture:Capture;targets:{file:string;moments:Moment[]}};
type Outcome = {profile:string;capped:boolean;moments:{id:string;observedSeconds:number|null;verdict:string}[]};
type Measurement = {id:string;state:string;error?:string;result?:{revision:string;engineVersion:string;seed:number;capSeconds?:number;profiles:Outcome[]}};
type PacingBridge = {call(method:string,params:unknown,options?:{timeoutMs?:number}):Promise<unknown>};
const pacingStates = ["measuring", "completed", "cancelled", "failed"];
const pacingProfiles = ["busy", "normal", "casual"];
const boundedSeconds = (value:unknown): value is number => value === null || (typeof value === "number" && Number.isFinite(value) && value >= 0 && value <= 86_400);
function readMoment(value:unknown):Moment {
  if (!value || typeof value !== "object") return invalidResponse();
  const moment = value as Moment;
  if (!text(moment.id) || moment.id.length > 128 || !text(moment.name) || moment.name.length > 256 || !boundedSeconds(moment.seconds) || !["start", "round"].includes(moment.from)) return invalidResponse();
  return moment;
}
function readInspection(value:unknown):Inspection {
  if (!value || typeof value !== "object") return invalidResponse();
  const inspection = value as Inspection, targets = inspection.targets;
  if (!targets || typeof targets !== "object" || !text(targets.file) || targets.file.length > 4096 || !Array.isArray(targets.moments) || targets.moments.length > 128) return invalidResponse();
  return {capture:readCapture(inspection.capture),targets:{file:targets.file,moments:targets.moments.map(readMoment)}};
}
function readOutcome(value:unknown):Outcome {
  if (!value || typeof value !== "object") return invalidResponse();
  const outcome = value as Outcome;
  if (!text(outcome.profile) || !pacingProfiles.includes(outcome.profile) || typeof outcome.capped !== "boolean" || !Array.isArray(outcome.moments) || outcome.moments.length > 128) return invalidResponse();
  const moments = outcome.moments.map(raw => {
    if (!raw || typeof raw !== "object") return invalidResponse();
    const moment = raw as Outcome["moments"][number];
    if (!text(moment.id) || moment.id.length > 128 || !boundedSeconds(moment.observedSeconds) || !text(moment.verdict) || moment.verdict.length > 128) return invalidResponse();
    return {id:moment.id,observedSeconds:moment.observedSeconds,verdict:moment.verdict};
  });
  return {profile:outcome.profile,capped:outcome.capped,moments};
}
function readMeasurement(value:unknown):Measurement {
  if (!value || typeof value !== "object") return invalidResponse();
  const measurement = value as Measurement, result = measurement.result;
  if (!text(measurement.id) || measurement.id.length > 128 || !pacingStates.includes(measurement.state) || (measurement.error !== undefined && (!text(measurement.error) || measurement.error.length > 2000))) return invalidResponse();
  if (result !== undefined) {
    if (!result || typeof result !== "object" || !text(result.revision) || !/^[a-f0-9]{64}$/.test(result.revision) || !text(result.engineVersion) || result.engineVersion.length > 256
      || !Number.isSafeInteger(result.seed) || result.seed < 0 || (result.capSeconds !== undefined && (!Number.isFinite(result.capSeconds) || result.capSeconds <= 0 || result.capSeconds > 86_400)) || !Array.isArray(result.profiles) || result.profiles.length > 3) return invalidResponse();
    const profiles = result.profiles.map(readOutcome), names = new Set(profiles.map(profile => profile.profile));
    if (names.size !== profiles.length) return invalidResponse();
    measurement.result = {...result,profiles};
  }
  return measurement;
}
function readMeasurementEnvelope(value:unknown):Measurement {
  if (!value || typeof value !== "object") return invalidResponse();
  return readMeasurement((value as {measurement?:unknown}).measurement);
}
function measurementId(value:unknown):string|undefined {
  if (!value || typeof value !== "object") return undefined;
  const measurement = (value as {measurement?:unknown}).measurement;
  if (!measurement || typeof measurement !== "object") return undefined;
  const id = (measurement as {id?:unknown}).id;
  return text(id) && id.length <= 128 ? id : undefined;
}
/** Headless pacing has its own lifetime and never attaches to the web player. */
export class PacingPanel {
  readonly root:HTMLElement;
  private inspection?:Inspection;
  private measurement?:Measurement;
  private busy=false;
  private allowed=false;
  private disposed=false;
  private epoch=0;
  private error?:string;
  private timer?:ReturnType<typeof setTimeout>;
  private readonly bridge:PacingBridge;
  constructor(parent:HTMLElement,bridge:PacingBridge) {
    this.bridge=bridge;
    this.root=parent.ownerDocument.createElement("section");this.root.className="preview-pacing";this.root.setAttribute("aria-label","Godot pacing");
    this.root.innerHTML=`<div class="pacing-heading"><div><h2>Godot pacing</h2><p>Compare authored moments with your game's own bot.</p></div><span>Game/bot reports</span></div><div class="pacing-actions"><label>Godot project folder<input name="pacing-directory" value="." spellcheck="false"></label><button type="button" data-pace="inspect">Read pace targets</button><button type="button" data-pace="measure" class="primary">Measure three profiles</button><button type="button" data-pace="cancel">Cancel measurement</button></div><p class="pacing-notice">Measuring runs project scripts with your local owner access after confirmation. Busy, normal and casual profiles use seed 123, up to 10 simulated minutes each, with a 90 second wall limit. These are cooperative bot reports.</p><p class="pacing-status" role="status" aria-live="polite">Read authored targets to begin.</p><p class="pacing-error" role="alert" hidden></p><div class="pacing-results"></div>`;
    parent.append(this.root);
    this.get<HTMLInputElement>("input").addEventListener("input",()=>{this.epoch++;this.inspection=undefined;this.error=undefined;this.render();});
    this.get('[data-pace="inspect"]').addEventListener("click",()=>{void this.inspect();});
    this.get('[data-pace="measure"]').addEventListener("click",()=>{void this.measure();});
    this.get('[data-pace="cancel"]').addEventListener("click",()=>{void this.cancel();});
    this.render();
  }
  private get<T extends HTMLElement=HTMLElement>(selector:string):T {return this.root.querySelector<T>(selector)!;}
  private async call(method:string,params:unknown):Promise<unknown> {const answer=await this.bridge.call(method,params,method==="pace.start"?{timeoutMs:120_000}:undefined) as Envelope<unknown>;if(answer?.ok!==true)throw new Error(answer&&!answer.ok?answer.error.message:"Invalid pacing response");return answer.value;}
  setAllowed(allowed:boolean):void {if(this.allowed&&!allowed){this.epoch++;void this.cancel();}this.allowed=allowed;this.render();}
  private async work(action:()=>Promise<void>):Promise<void> {
    if(this.disposed||this.busy||!this.allowed)return;
    this.busy=true;this.error=undefined;this.render();
    try{await action();}catch(error){if(!this.disposed)this.error=error instanceof Error?error.message:String(error);}
    finally{this.busy=false;if(!this.disposed)this.render();}
  }
  async inspect():Promise<void> {await this.work(async()=>{
    const epoch=++this.epoch;this.inspection=undefined;this.measurement=undefined;
    const inspection=readInspection(await this.call("pace.inspect",{directory:this.get<HTMLInputElement>("input").value.trim()}));
    if(!this.disposed&&epoch===this.epoch)this.inspection=inspection;
  });}
  async measure():Promise<void> {await this.work(async()=>{
    const inspection=this.inspection;if(!inspection)return;
    const epoch=++this.epoch;
    const raw=await this.call("pace.start",{directory:inspection.capture.directory,revision:inspection.capture.revision});
    let result:Measurement;
    try { result=readMeasurementEnvelope(raw); }
    catch (error) { const id=measurementId(raw); if (id) void this.bridge.call("pace.cancel",{measurementId:id}).catch(()=>undefined); throw error; }
    if(this.disposed||epoch!==this.epoch||!this.allowed){void this.bridge.call("pace.cancel",{measurementId:result.id}).catch(()=>undefined);return;}
    this.measurement=result;this.pollLater();
  });}
  async cancel():Promise<void> {
    const measurement=this.measurement;if(measurement?.state!=="measuring")return;
    if(this.timer)clearTimeout(this.timer);
    const epoch=++this.epoch;this.measurement={...measurement,state:"cancelled"};if(!this.disposed)this.render();
    try{await this.call("pace.cancel",{measurementId:measurement.id});}
    catch(error){if(!this.disposed&&epoch===this.epoch&&this.measurement?.id===measurement.id)this.error=error instanceof Error?error.message:String(error);}
    if(!this.disposed&&this.measurement?.id===measurement.id)this.render();
  }
  private pollLater():void {if(this.timer)clearTimeout(this.timer);if(!this.disposed&&this.measurement?.state==="measuring")this.timer=setTimeout(()=>{void this.poll();},500);}
  async poll():Promise<void> {
    const measurement=this.measurement;if(this.disposed||measurement?.state!=="measuring")return;
    const epoch=this.epoch;
    try{const result=readMeasurementEnvelope(await this.call("pace.poll",{measurementId:measurement.id}));if(!this.disposed&&epoch===this.epoch&&this.measurement?.id===measurement.id){this.measurement=result;if(result.state!=="measuring")this.epoch++;this.error=result.error;this.render();}}
    catch(error){if(!this.disposed&&epoch===this.epoch&&this.measurement?.id===measurement.id){this.epoch++;this.error=error instanceof Error?error.message:String(error);this.measurement={...measurement,state:"failed"};void this.bridge.call("pace.cancel",{measurementId:measurement.id}).catch(()=>undefined);this.render();}}
    this.pollLater();
  }
  private render():void {
    const running=this.measurement?.state==="measuring";
    this.get<HTMLButtonElement>('[data-pace="inspect"]').disabled=this.busy||!this.allowed||running;
    this.get<HTMLButtonElement>('[data-pace="measure"]').disabled=this.busy||!this.allowed||running||!this.inspection;
    this.get<HTMLButtonElement>('[data-pace="cancel"]').disabled=!this.allowed||!running;
    this.get<HTMLInputElement>("input").disabled=this.busy||running||!this.allowed;
    const revision=this.inspection?.capture.revision;
    const result=this.measurement?.result;
    this.get(".pacing-status").textContent=this.busy?"Working…":running?"Measuring busy, normal and casual profiles…":result?`Completed · ${result.revision.slice(0,12)} · ${result.engineVersion} · seed ${result.seed}`:this.measurement?.state==="cancelled"?"Measurement cancelled.":revision?`Authored targets · ${this.inspection!.targets.file} · ${revision.slice(0,12)}`:"Read authored targets to begin.";
    this.get(".pacing-error").hidden=!this.error;this.get(".pacing-error").textContent=this.error??"";
    const container=this.get(".pacing-results");container.replaceChildren();if(!this.inspection)return;
    const table=this.root.ownerDocument.createElement("table"),head=table.createTHead().insertRow();
    for(const label of ["Authored moment","Target","Busy bot","Normal bot","Casual bot"]){const cell=this.root.ownerDocument.createElement("th");cell.scope="col";cell.textContent=label;head.append(cell);}
    const body=table.createTBody();
    for(const moment of this.inspection.targets.moments){const row=body.insertRow();row.insertCell().textContent=`${moment.name} · from ${moment.from}`;row.insertCell().textContent=moment.seconds===null?"No target":`${moment.seconds} s`;
      for(const profile of ["busy","normal","casual"]){const outcome=result?.profiles.find(value=>value.profile===profile),observed=outcome?.moments.find(value=>value.id===moment.id);row.insertCell().textContent=observed?`${observed.observedSeconds===null?"—":`${Number(observed.observedSeconds.toFixed(2))} s`} · ${observed.verdict}${outcome?.capped?" (capped)":""}`:"Not measured";}}
    container.append(table);
  }
  dispose():void {if(this.disposed)return;void this.cancel();this.disposed=true;this.epoch++;if(this.timer)clearTimeout(this.timer);}
}
export interface LiveDescriptor {
  version: 1; schemaRevision: string; lastSequence: number;
  sourceValues?: {path: "data/values.json" | "public/data/values.json"; version: string};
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
  prepareSource?(runId: string): Promise<unknown>;
  saveSource?(runId: string,token: string): Promise<unknown>;
};
type SourcePreview = {status: "prepared";token: string;path: string;version: string;changes: {id: string;before: string|number|boolean;after: string|number|boolean}[]};

/** No engine claim is inferred from an acknowledgment. All mutations are explicit. */
export class LiveControlsPanel {
  readonly root: HTMLElement;
  private readonly body: HTMLElement;
  private readonly refresh: HTMLButtonElement;
  private readonly options: Options;
  private scope?: {runId: string; revision: string};
  private generation = 0;
  private descriptor?: LiveDescriptor;
  private sourcePreview?: SourcePreview;
  private sourceMessage = "";
  private sourceSaved = false;
  private disabled = true;
  private message = "Play a build, then read its optional controls.";
  constructor(host: HTMLElement, options: Options) {
    this.options = options;
    this.root = host.ownerDocument.createElement("section");
    this.root.className = "live-controls";
    this.root.setAttribute("aria-label", "Live controls");
    this.root.innerHTML = '<div class="live-heading"><h2>Live controls</h2><button type="button" data-live="refresh">Read controls</button></div><p class="live-boundary">Pause and speed affect only the cooperative simulation. Timers, audio, network and other game code may continue.</p><p class="live-temporary">Apply makes temporary changes to this running game. Save to source is a separate explicit action.</p><div class="live-body"></div>';
    host.append(this.root);
    this.body = this.root.querySelector(".live-body")!;
    this.refresh = this.root.querySelector("[data-live=refresh]")!;
    this.refresh.onclick = () => { void this.read(); };
    this.render();
  }
  setSession(scope: {runId: string; revision: string} | undefined, disabled: boolean): void {
    if (scope?.runId !== this.scope?.runId || scope?.revision !== this.scope?.revision) {
      this.scope = scope; this.generation++; this.descriptor = undefined;
      this.sourcePreview = undefined; this.sourceMessage = ""; this.sourceSaved = false;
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
      this.sourcePreview = undefined;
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
      this.sourcePreview = undefined;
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
  async prepareSource(): Promise<void> {
    await this.options.guard(async () => {
      const scope = this.scope, generation = this.generation;
      if (!scope || !this.descriptor?.sourceValues || !this.options.prepareSource || this.sourceSaved) return;
      this.sourcePreview = undefined; this.sourceMessage = "Reading source changes…"; this.render();
      try {
        const answer = await this.options.prepareSource(scope.runId) as SourcePreview | {status: "unchanged";path: string};
        if (generation !== this.generation || this.scope !== scope) return;
        if (!answer || !["data/values.json","public/data/values.json"].includes(answer.path) || answer.path !== this.descriptor?.sourceValues?.path) throw new Error("Invalid source changes");
        if (answer.status === "unchanged") this.sourceMessage = "Current values already match source. No file was changed.";
        else {
          const primitive = (v: unknown) => typeof v === "boolean" || typeof v === "number" && Number.isFinite(v) || typeof v === "string" && v.length <= 640;
          if (answer.status !== "prepared" || !/^[a-f0-9-]{36}$/.test(answer.token) || !/^[a-f0-9]{64}$/.test(answer.version)
            || !Array.isArray(answer.changes) || !answer.changes.length || answer.changes.length > 64
            || answer.changes.some(change => !change || typeof change.id !== "string" || change.id.length > 64 || !primitive(change.before) || !primitive(change.after))) throw new Error("Invalid source changes");
          this.sourcePreview = answer;
          this.sourceMessage = `Review ${answer.changes.length} changes to ${answer.path}. Saving keeps the current captured build and marks it stale.`;
        }
      } catch (error) {
        if (generation === this.generation && this.scope === scope) this.sourceMessage = "Source changes are unavailable. Temporary controls remain available. No automatic retry was made.";
        throw error;
      } finally { if (generation === this.generation && this.scope === scope) this.render(); }
    });
  }
  async saveSource(): Promise<void> {
    await this.options.guard(async () => {
      const scope = this.scope, preview = this.sourcePreview, generation = this.generation;
      if (!scope || !preview || !this.options.saveSource || this.sourceSaved) return;
      this.sourcePreview = undefined; this.sourceMessage = "Saving the previewed values. No automatic retry will be made."; this.render();
      try {
        const result = await this.options.saveSource(scope.runId,preview.token) as {status: string;path: string;durable: boolean;stale: boolean};
        if (generation !== this.generation || this.scope !== scope) return;
        if (result?.status !== "saved" || result.path !== preview.path || result.stale !== true || typeof result.durable !== "boolean") throw new Error("Invalid source save result");
        this.sourceSaved = true;
        this.sourceMessage = result.durable ? `Saved to ${result.path}. Rebuild and reload to play a fresh source version.` : `Values were written to ${result.path}, but disk durability could not be confirmed. Read the file before continuing.`;
      } catch (error) {
        if (generation === this.generation && this.scope === scope) this.sourceMessage = "Source save completion may be unknown. Read the file before retrying; no automatic retry was made.";
        throw error;
      } finally { if (generation === this.generation && this.scope === scope) this.render(); }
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
    const source = element("section"); source.className = "live-source"; source.append(element("h3","Save values to source")); this.body.append(source);
    source.append(element("p",this.sourceMessage || (d.sourceValues ? `This game declares ${d.sourceValues.path}. Preview current values before saving; a future build must declare its new file version.` : "This game has no source binding. Value edits remain temporary.")));
    if (d.sourceValues && this.options.prepareSource && this.options.saveSource) {
      button(source,"source-prepare","Read source changes",!this.sourceSaved && !sim.faulted,()=>{void this.prepareSource();});
      if (this.sourcePreview) {
        const changes = element("ul");
        for (const change of this.sourcePreview.changes) changes.append(element("li",`${change.id}: ${JSON.stringify(change.before)} → ${JSON.stringify(change.after)}`));
        source.append(changes);
        button(source,"source-save","Save current values to source",true,()=>{void this.saveSource();});
      }
    }
    const moments = element("div"); moments.className = "live-moments"; moments.append(element("h3","Moment targets and reported observations")); this.body.append(moments);
    if (!d.moments.length) moments.append(element("p","No authored moments."));
    for (const moment of d.moments) moments.append(element("p",`${moment.label} · target ${(moment.targetMs/1000).toFixed(2)} s · ${moment.observedMs === null ? "not observed" : `game-reported ${(moment.observedMs/1000).toFixed(2)} s`} · seed ${sim.seed} · start ${sim.startId ?? "default"}`));
    this.updateDisabled();
  }
}
