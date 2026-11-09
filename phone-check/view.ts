import { fixBrief } from "./report.mjs";
type Bridge = {
  connect(): Promise<unknown>;
  call(method: string, params?: unknown): Promise<unknown>;
  dispose(): void;
  sessionId?: string;
};
type Report = {
  id: string;
  revision: string;
  startedAt: number;
  durationMs: number;
  inputSeed?: number;
  phaseMarks?: {kind: string; startId: string | null; seedResult: {supported?: boolean; accepted?: boolean} | null}[];
  chrome?: string;
  source: { directory: string; entry: string };
  cadence: { level: string; fps: number | null; hitchMs: number | null };
  workload: { level: string; busyShare: number | null };
  heap: { peakBytes: number | null };
  errors: string[];
  contextLost: number;
  crashed: boolean;
  complete?: boolean;
  problem?: string;
  limitations: string[];
};
type Status = {
  state: string;
  managedHere?: boolean;
  id?: string;
  startedAt?: number;
  durationMs?: number;
  error?: string;
  report?: Report | null;
  receipt?: {id: string; latestFrame: string | null; state: string; source: {gitCommit: string | null; revision: string}};
};
export class PhoneCheckView {
  readonly root: HTMLElement;
  private disposed = false;
  private busy = false;
  private status: Status = { state: "idle" };
  private timer?: ReturnType<typeof setTimeout>;
  private error = "";
  private frameId?: string;
  private frameReceipt?: string;
  private connected = false;
  private ask = "";
  private epoch = 0;
  private readonly bridge: Bridge;
  constructor(host: HTMLElement, bridge: Bridge) {
    this.bridge = bridge;
    this.root = host.ownerDocument.createElement("main");
    this.root.className = "phone-check";
    this.root.innerHTML = `<header><span class="mark" aria-hidden="true">◷</span><div><h1>Phone Check</h1><p>A repeatable desktop simulation.</p></div><span class="badge">4× CPU slowdown</span></header>
   <section class="limits"><strong>Desktop Chrome, not a real phone</strong><p>Check a frozen public web export in a separate hidden Chrome process. Frame cadence, errors, JS heap and main-thread work can expose problems. This does not measure phone temperature, battery, GPU rate or crash safety.</p></section>
   <section class="source" aria-label="Check configuration"><label>Public build folder<input name="directory" value="dist" spellcheck="false"></label><label>HTML entry<input name="entry" value="index.html" spellcheck="false"></label><label>Duration<select name="duration"><option value="full" selected>Full program · opening, play, up to four starts, 90s long play</option><option value="15000">Shortened phases · quick check</option><option value="60000">Shortened phases · medium check</option><option value="180000">Shortened phases · sustained check</option></select></label></section>
   <label class="postbuild-toggle"><input type="checkbox" name="postbuild"> Automatically check captured output after approved Game Preview builds</label><p>Exact commit evidence requires the build’s separate exact-source checkout option. This opt-in runs no model inference or paid fixes.</p>
   <div class="actions"><button type="button" data-action="start" class="primary">Run check</button><button type="button" data-action="cancel">Stop check</button><button type="button" data-action="refresh">Refresh</button></div>
   <p class="status" role="status" aria-live="polite">Connecting…</p><p class="error" role="alert" hidden></p>
   <section class="empty"><h2>No report yet</h2><p>Build your game first. This check never runs build commands, opens your Chrome profile, exposes a network address or edits your game.</p></section>
   <figure class="live-frame" hidden><img alt="Game-only image captured by the native browser"><figcaption>Native browser capture. Game state and seed readback remain self-reported.</figcaption></figure>
   <article class="report" hidden><div class="report-title"><div><h2>Saved report</h2><p class="stamp"></p></div><span class="badge">Desktop simulation</span></div><p class="revision"></p><div class="metrics" aria-label="Measured results"></div><section><h3>Errors and graphics loss</h3><pre class="errors"></pre></section><details><summary>Configuration and measurement limits</summary><p class="configuration"></p><ul class="report-limits"></ul></details><div class="actions"><button type="button" data-action="ask">Ask agent to fix</button><button type="button" data-action="copy">Copy fix request</button></div><p class="ask-status" role="status"></p><label class="fix-label" hidden>Fix request<textarea readonly rows="10" class="fix-text"></textarea></label></article>
   <footer>Installed Google Chrome required. Fixed 844 × 390 viewport, 4× CPU throttle, repeatable input seed 7. Named starts and game seeding require cooperative controls. The hidden check may continue after this panel closes; reopen it to read or stop the run.</footer>`;
    host.append(this.root);
    for (const action of ["start", "cancel", "refresh", "ask", "copy"] as const)
      this.get(`[data-action=${action}]`).addEventListener("click", () => {
        void this.action(action);
      });
    this.get<HTMLInputElement>('[name="postbuild"]').addEventListener("change", () => {
      const checkbox=this.get<HTMLInputElement>('[name="postbuild"]');
      void this.call("postbuild.set",{enabled:checkbox.checked}).catch(error=>{checkbox.checked=!checkbox.checked;this.error=String(error);this.render();});
    });
    this.render();
  }
  private get<T extends HTMLElement = HTMLElement>(selector: string): T {
    return this.root.querySelector<T>(selector)!;
  }
  private async call<T>(method: string, params: unknown = {}): Promise<T> {
    const answer = (await this.bridge.call(method, params)) as {
      ok?: boolean;
      value?: T;
      error?: { message?: string };
    };
    if (answer?.ok !== true)
      throw new Error(
        answer?.error?.message ?? "Phone Check could not complete the request.",
      );
    return answer.value!;
  }
  async start() {
    try {
      await this.bridge.connect();
      if (this.disposed) return;
      this.connected = true;
      await this.refresh();
      try { const config=await this.call<{enabled: boolean}>("postbuild.get");
        if(!this.disposed)this.get<HTMLInputElement>('[name="postbuild"]').checked=config.enabled;
      } catch {}
    } catch (e) {
      if (!this.disposed)
        this.error = String(e instanceof Error ? e.message : e);
    }
    if (!this.disposed) {
      this.render();
      this.poll();
    }
  }
  private poll() {
    if (!this.disposed)
      this.timer = setTimeout(() => {
        void this.refresh()
          .catch((e) => {
            if (!this.disposed) {
              this.error = String(e instanceof Error ? e.message : e);
              this.render();
            }
          })
          .finally(() => this.poll());
      }, 1000);
  }
  async refresh() {
    if (this.disposed || this.busy) return;
    const epoch = this.epoch,
      status = await this.call<Status>("status");
    if (!this.disposed && this.epoch === epoch) {
      this.status = status;
      this.render();
      await this.refreshFrame(status);
    }
  }
  private async refreshFrame(status: Status) {
    const receipt=status.receipt;
    this.clearObsoleteFrame();
    if(!receipt?.latestFrame || receipt.latestFrame===this.frameId)return;
    const answer=await this.call<{png:string}>("frame",{receiptId:receipt.id,frameId:receipt.latestFrame});
    if(this.disposed || this.status.receipt?.latestFrame!==receipt.latestFrame)return;
    if(typeof answer.png!=="string" || answer.png.length>2_800_000 || !/^[A-Za-z0-9+/]+={0,2}$/.test(answer.png))throw new Error("Invalid captured game image.");
    this.get<HTMLImageElement>(".live-frame img").src=`data:image/png;base64,${answer.png}`;
    this.get(".live-frame").hidden=false;this.frameId=receipt.latestFrame;
    this.get(".live-frame figcaption").textContent=`Native game capture · receipt ${receipt.id} · revision ${receipt.source.revision} · game state and seed readback are self-reported.`;
  }
  async action(action: "start" | "cancel" | "refresh" | "ask" | "copy") {
    if (this.disposed || this.busy || !this.connected) return;
    this.busy = true;
    this.epoch++;
    this.error = "";
    this.render();
    try {
      if (action === "start") {
        this.ask = "";
        this.status = await this.call<Status>("start", {
          directory:
            this.get<HTMLInputElement>("[name=directory]").value.trim(),
          entry: this.get<HTMLInputElement>("[name=entry]").value.trim(),
          ...(this.get<HTMLSelectElement>("[name=duration]").value==="full" ? {} : {durationMs:Number(this.get<HTMLSelectElement>("[name=duration]").value)}),
        });
      } else if (action === "cancel") {
        await this.call("cancel");
        this.ask = "Stop requested. Waiting for Chrome to close…";
      } else if (action === "refresh") {
        this.status = await this.call<Status>("status");
      } else {
        const report = this.status.report;
        if (!report) return;
        if (action === "ask") {
          const response = (await this.bridge.call("host.askFix", {
            reportId: report.id,
          })) as { sent?: boolean };
          if (!this.disposed)
            this.ask = response?.sent
              ? "Sent to this chat. Review the agent’s changes and rerun the same check."
              : "Nothing was sent.";
        } else {
          this.get<HTMLTextAreaElement>(".fix-text").value = fixBrief(report);
          this.get(".fix-label").hidden = false;
          this.get<HTMLTextAreaElement>(".fix-text").focus();
          this.get<HTMLTextAreaElement>(".fix-text").select();
          this.ask = "Select and copy this request into the chat you choose.";
        }
      }
    } catch (e) {
      if (!this.disposed)
        this.error = String(e instanceof Error ? e.message : e).slice(0, 2000);
    } finally {
      this.busy = false;
      if (!this.disposed) this.render();
    }
  }
  private clearObsoleteFrame() {
    const current=this.status.receipt?.id;
    if(current!==this.frameReceipt){this.frameId=undefined;this.frameReceipt=current;this.get<HTMLImageElement>(".live-frame img").removeAttribute("src");this.get(".live-frame").hidden=true;}
  }
  private render() {
    this.clearObsoleteFrame();
    const running = ["queued","running"].includes(this.status.state);
    for (const button of this.root.querySelectorAll<HTMLButtonElement>(
      "button",
    ))
      button.disabled = this.busy || !this.connected;
    this.get<HTMLButtonElement>("[data-action=start]").disabled ||= running;
    this.get<HTMLButtonElement>("[data-action=cancel]").disabled ||= !running || this.status.managedHere === false;
    this.get<HTMLButtonElement>("[data-action=ask]").disabled ||=
      !this.bridge.sessionId || !this.status.report || running;
    this.get<HTMLButtonElement>("[data-action=copy]").disabled ||=
      !this.status.report || running;
    this.get(".status").textContent = this.busy
      ? "Working…"
      : running
        ? `Running hidden desktop simulation · ${Math.max(0, Math.floor((Date.now() - (this.status.startedAt ?? Date.now())) / 1000))} seconds · phased play program`
        : this.status.state === "interrupted"
          ? "The previous check was interrupted. Its earlier saved report is preserved."
          : ["done","completed"].includes(this.status.state)
            ? "Check finished. Native receipts and bounded captured images are saved."
            : this.status.state === "cancelled"
              ? "Check stopped. Its earlier saved report is preserved."
              : (this.status.error ?? "Ready to check a public web build.");
    this.get(".error").hidden = !this.error;
    this.get(".error").textContent = this.error;
    this.get(".ask-status").textContent = this.ask;
    const report = this.status.report;
    this.get(".empty").hidden = !!report;
    this.get(".report").hidden = !report;
    if (!report) return;
    this.get(".stamp").textContent =
      new Date(report.startedAt).toLocaleString() +
      (report.complete === false
        ? " · incomplete: " + (report.problem ?? "check interrupted")
        : "");
    this.get(".revision").textContent =
      `${report.source.directory}/${report.source.entry} · revision ${report.revision}`;
    const metrics = this.get(".metrics");
    metrics.replaceChildren();
    for (const [title, value, note] of [
      [
        "Animation cadence",
        report.cadence.fps === null
          ? "Unmeasured"
          : `${report.cadence.fps.toFixed(1)} callbacks/s`,
        `${report.cadence.level} · longest gap ${report.cadence.hitchMs === null ? "unmeasured" : Math.round(report.cadence.hitchMs) + " ms"}`,
      ],
      [
        "Main-thread workload",
        report.workload.busyShare === null
          ? "Unmeasured"
          : `${Math.round(report.workload.busyShare * 100)}% busy`,
        `${report.workload.level} · workload proxy, not heat`,
      ],
      [
        "Peak JS heap",
        report.heap.peakBytes === null
          ? "Unmeasured"
          : `${(report.heap.peakBytes / 1048576).toFixed(1)} MiB`,
        "JS heap only · no crash-safety verdict",
      ],
    ]) {
      const card = metrics.ownerDocument.createElement("section");
      for (const [tag, text] of [
        ["h3", title],
        ["strong", value],
        ["p", note],
      ]) {
        const el = metrics.ownerDocument.createElement(tag);
        el.textContent = text;
        card.append(el);
      }
      metrics.append(card);
    }
    this.get(".errors").textContent =
      `${report.errors.length} recorded errors · ${report.contextLost} graphics context losses · browser process crash observed: ${report.crashed ? "yes" : "no"}\n${report.errors.join("\n") || "No errors recorded in this sampled path."}`;
    this.get(".configuration").textContent =
      `${report.durationMs / 1000} seconds · Chrome ${report.chrome ?? "unknown"} · 844 × 390 · 4× CPU throttle · deterministic input seed ${report.inputSeed ?? 7}. ${report.phaseMarks ? report.phaseMarks.map(p => `${p.kind}${p.startId ? ":"+p.startId : ""}${p.seedResult ? p.seedResult.accepted ? " (game-reported seed accepted)" : " (game seed unsupported)" : ""}`).join("; ") : "Legacy fixed-input report; game seed was not applied."}`;
    const limits = this.get("ul");
    limits.replaceChildren();
    for (const text of report.limitations) {
      const li = limits.ownerDocument.createElement("li");
      li.textContent = text;
      limits.append(li);
    }
    this.get<HTMLButtonElement>("[data-action=ask]").title = this.bridge
      .sessionId
      ? "Uses the chat’s configured delegation confirmation."
      : "Open Phone Check inside a chat, or copy the request.";
  }
  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    this.epoch++;
    if (this.timer) clearTimeout(this.timer);
    this.bridge.dispose();
  }
}
