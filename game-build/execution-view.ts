import { ProofPanel } from "./proof-view.js";
import { randomId } from "@cadre/plugin-frame-runtime";
import { checkStatus, parseChecks, type ExecutionBridge, type Run, type RunSummary } from "./execution-model.js";
function operationId(): string { const id = randomId(); return id.length === 32 ? `${id.slice(0, 8)}-${id.slice(8, 12)}-4${id.slice(13, 16)}-8${id.slice(17, 20)}-${id.slice(20)}` : id; }
export class ExecutionView {
  private poll?: ReturnType<typeof setTimeout>;
  private operationGeneration = 0;
  private readonly proof = new ProofPanel({
    call: <T>(method: string, params: unknown) => this.call<T>(method, params),
    action: operation => { void this.action(operation); },
    mutate: (method, extra) => this.mutate(method, extra),
  });
  private runs: RunSummary[] = []; private run?: Run; private busy = false; private disposed = false; private uncertain = false; private connected = false; private error = "";
  private title = ""; private prompt = ""; private vendor = "codex"; private model = ""; private minutes = "10"; private wrap = "60"; private workers = "2"; private mode = "goal"; private autoLand = false; private accepted = false; private operation?: string;
  private checks = '[\n  { "id": "smoke", "title": "Project smoke check", "program": "", "args": [], "timeoutMs": 60000 }\n]';
  constructor(private readonly root: HTMLElement, private readonly bridge: ExecutionBridge) {}
  async start(): Promise<void> { await this.action(async () => { await this.bridge.connect(); this.connected = true; await this.load(); }); this.schedulePoll(); }
  private schedulePoll(): void {
    if (this.disposed) return;
    this.poll = setTimeout(() => { void this.pollRun().finally(() => this.schedulePoll()); }, 2000);
  }
  private async pollRun(): Promise<void> {
    if (this.busy || !this.run || this.uncertain || !this.connected) return;
    const id = this.run.id, generation = this.operationGeneration;
    try {
      const next = await this.call<Run>("run.read", { id });
      if (!this.disposed && !this.busy && this.run?.id === id && generation === this.operationGeneration && next.revision >= this.run.revision) {
        await this.proof.refresh(next);
        if (!this.disposed && !this.busy && this.run?.id === id && generation === this.operationGeneration && next.revision >= this.run.revision) { this.run = next; this.render(); }
      }
    } catch (error) {
      if (!this.disposed && !this.busy && this.run?.id === id && generation === this.operationGeneration) { this.proof.invalidate(); this.error = error instanceof Error ? error.message : String(error); this.render(); }
    }
  }
  private invalidate(): void {
    this.operation = undefined; this.accepted = false;
    const accept = this.root.querySelector<HTMLInputElement>("input[data-build-accept]"); if (accept) accept.checked = false;
    const start = this.root.querySelector<HTMLButtonElement>("button[data-build-start]"); if (start) start.disabled = true;
  }
  dispose(): void { this.disposed = true; clearTimeout(this.poll); this.root.replaceChildren(); }
  private async call<T>(method: string, params: unknown = {}): Promise<T> {
    const raw = await this.bridge.call(method, params, { timeoutMs: 180_000 });
    const binary = raw as { encoding?: string; bytes?: ArrayBuffer };
    const result = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer ? JSON.parse(new TextDecoder().decode(binary.bytes)) : raw) as { ok?: boolean; value?: T; error?: { message?: string } };
    if (!result?.ok) throw new Error(result?.error?.message ?? "Execution result is uncertain. Refresh to inspect retained work before another action.");
    return result.value as T;
  }
  private async load(): Promise<void> { this.runs = await this.call<RunSummary[]>("run.list"); if (this.run) this.run = await this.call<Run>("run.read", { id: this.run.id }); this.uncertain = false; if (this.run) await this.proof.refresh(this.run); }
  private async refresh(): Promise<void> { if (!this.connected) { await this.bridge.connect(); this.connected = true; } await this.load(); }
  private async mutate(method: string, extra: object = {}): Promise<void> {
    if (!this.run || this.uncertain) throw new Error("Refresh the selected run before acting.");
    try { this.run = await this.call<Run>(method, { id: this.run.id, revision: this.run.revision, ...extra }); await this.load(); }
    catch (error) { if (!(error instanceof Error) || error.message !== "this call needs a confirmation in CADRE's own interface") this.uncertain = true; throw error; }
  }
  private async action(operation: () => Promise<void>): Promise<void> {
    if (this.busy || this.disposed) return; this.operationGeneration++; this.proof.invalidate(); this.busy = true; this.error = ""; this.render();
    try { await operation(); } catch (error) { this.error = error instanceof Error ? error.message : String(error); }
    finally { this.busy = false; if (this.uncertain) this.proof.invalidate(); if (!this.disposed) this.render(); }
  }
  private el<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string): HTMLElementTagNameMap[K] { const node = document.createElement(tag); if (text !== undefined) node.textContent = text; return node; }
  private button(text: string, action: () => Promise<void>, safe = false): HTMLButtonElement { const node = this.el("button", text); node.type = "button"; node.disabled = this.busy || this.uncertain && !safe; node.onclick = () => { void this.action(action); }; return node; }
  private field(text: string, value: string, update: (value: string) => void, multiline = false): HTMLElement {
    const label = this.el("label", text), input = multiline ? this.el("textarea") : this.el("input"); input.value = value; input.maxLength = multiline ? 32000 : 256; input.disabled = this.busy || this.uncertain;
    input.oninput = () => { update(input.value); this.invalidate(); }; label.append(input); return label;
  }
  private select(labelText: string, value: string, values: [string, string][], update: (value: string) => void): HTMLElement {
    const label = this.el("label", labelText), select = this.el("select"); for (const [value, title] of values) { const option = this.el("option", title); option.value = value; select.append(option); } select.value = value; select.disabled = this.busy || this.uncertain; select.onchange = () => { update(select.value); this.invalidate(); }; label.append(select); return label;
  }
  private render(): void {
    const active = this.root.ownerDocument.activeElement as HTMLInputElement | HTMLTextAreaElement | null;
    const focused = active?.dataset.proofFocus;
    const selection = focused && active && "selectionStart" in active ? [active.selectionStart, active.selectionEnd] : undefined;
    const layout = this.el("div"), aside = this.el("aside"), main = this.el("main"); layout.className = "build-layout";
    aside.append(this.el("h1", "Run Game Build"), this.button("Refresh", () => this.refresh(), true), this.button("New build", async () => { this.run = undefined; this.invalidate(); }, true));
    for (const run of this.runs) aside.append(this.button(`${run.title} · ${run.phase}`, async () => { this.run = await this.call<Run>("run.read", { id: run.id }); await this.proof.refresh(this.run); }, true));
    if (this.error) { const alert = this.el("p", this.error); alert.className = "error"; alert.setAttribute("role", "alert"); main.append(alert); }
    if (this.uncertain) main.append(this.el("p", "Refresh before another action. Native inputs and Git mutations are never automatically retried."));
    if (this.busy) main.append(this.el("p", "Working…"));
    if (this.run) this.detail(main, this.run); else this.create(main);
    layout.append(aside, main); this.root.replaceChildren(layout);
    if (focused) {
      const next = [...this.root.querySelectorAll<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>("[data-proof-focus]")].find(node => node.dataset.proofFocus === focused);
      next?.focus({preventScroll:true});
      if (next && "setSelectionRange" in next && selection?.[0] !== null && selection?.[1] !== null && selection?.[0] !== undefined && selection?.[1] !== undefined) next.setSelectionRange(selection[0],selection[1]);
    }
  }
  private create(main: HTMLElement): void {
    main.append(this.el("h2", "Accept a coordinated build"), this.el("p", "A lead proposes required outcomes and disjoint file ownership for your review. Workers run in retained worktrees. You choose the checks and whether checked integration may land automatically."), this.el("p", "Accepted runs continue when this tab disconnects. Programs run with your local account. Choose a clean Git project; nested repositories need a separately reviewed and accepted snapshot in Project Coordinator."),
      this.field("Build title", this.title, value => { this.title = value; }), this.field("Owner request", this.prompt, value => { this.prompt = value; }, true), this.select("Provider", this.vendor, [["codex", "Codex"], ["claude", "Claude"]], value => { this.vendor = value; }), this.field("Model (optional)", this.model, value => { this.model = value; }),
      this.field("Original time ceiling (minutes)", this.minutes, value => { this.minutes = value; }), this.field("Wrap reserve (seconds)", this.wrap, value => { this.wrap = value; }), this.field("Maximum parallel workers", this.workers, value => { this.workers = value; }), this.select("Completion mode", this.mode, [["goal", "Stop when all required outcomes pass review and checks"], ["duration", "Remain available until the work budget reaches wrap"]], value => { this.mode = value; }),
      this.field("Checks: executable and explicit arguments (JSON)", this.checks, value => { this.checks = value; }, true), this.el("p", "Choose 1–8 programs. Each runs in a fresh copy of the exact integration commit. Command exit and tracked-file checks are measured; gameplay and visual judge scores remain unmeasured."));
    const automatic = this.el("label", "Allow guarded fast-forward landing of the exact checked integration"), auto = this.el("input"); auto.type = "checkbox"; auto.checked = this.autoLand; auto.disabled = this.busy || this.uncertain; auto.onchange = () => { this.autoLand = auto.checked; this.invalidate(); }; automatic.prepend(auto); main.append(automatic);
    const label = this.el("label", "I accept this frozen provider, time ceiling, worker limit, check commands and landing choice"), accept = this.el("input"); accept.type = "checkbox"; accept.dataset.buildAccept = "true"; accept.checked = this.accepted; accept.disabled = this.busy || this.uncertain; accept.onchange = () => { this.accepted = accept.checked; this.render(); }; label.prepend(accept); main.append(label);
    const start = this.button("Accept and start lead planning", async () => {
      if (!this.accepted || !this.title.trim() || !this.prompt.trim()) throw new Error("Enter a title/request and accept the frozen run settings.");
      const totalMs = Number(this.minutes) * 60000, wrapMs = Number(this.wrap) * 1000, parallelWorkers = Number(this.workers);
      if (!Number.isSafeInteger(totalMs) || totalMs < 60000 || totalMs > 86400000 || !Number.isSafeInteger(wrapMs) || wrapMs <= 0 || wrapMs >= totalMs || !Number.isInteger(parallelWorkers) || parallelWorkers < 1 || parallelWorkers > 8) throw new Error("Choose 1 minute–24 hours, a smaller wrap reserve, and 1–8 workers.");
      const checks = parseChecks(this.checks);
      try { this.run = await this.call<Run>("run.start", { operationId: this.operation ??= operationId(), title: this.title, prompt: this.prompt, vendor: this.vendor, model: this.model || null, totalMs, wrapMs, parallelWorkers, mode: this.mode, automaticLanding: this.autoLand, checks }); await this.load(); }
      catch (error) { if (!(error instanceof Error) || error.message !== "this call needs a confirmation in CADRE's own interface") this.uncertain = true; throw error; }
    }); start.dataset.buildStart = "true"; start.disabled ||= !this.accepted; main.append(start);
  }
  private detail(main: HTMLElement, run: Run): void {
    main.append(this.el("h2", run.request.title), this.el("p", `${run.phase} · ${Math.round(run.workedMs / 1000)} / ${run.request.totalMs / 1000} active seconds · up to ${run.request.parallelWorkers} workers`), this.el("p", run.message), this.el("pre", `${run.root.canonical}\nOriginal branch: ${run.originBranch}\nOriginal commit: ${run.originHead}\n${run.request.vendor}${run.request.model ? ` / ${run.request.model}` : ""}\nAutomatic checked landing: ${run.request.automaticLanding ? "accepted" : "requires owner action"}`));
    if (!["closed", "recovery-required", "paused", "conflict", "stopping"].includes(run.phase)) main.append(this.button("Stop and pause", () => this.mutate("run.stop")), this.button("Wrap checked work", () => this.mutate("run.wrap")));
    const repair = run.landingRepairs?.at(-1), pendingRepair = repair && repair.stage !== "accepted";
    if (run.phase === "paused") {
      if (!pendingRepair) main.append(this.button("Resume with a fresh lead", () => this.mutate("run.resume")));
      main.append(this.button("Recover clean pause from old runtime", () => this.reconcile("run.recover")));
    }
    if (run.phase === "conflict") main.append(this.el("p", "Writers are settling or cleanly paused. Resolve and commit the exact retained two-parent merge in the integration worktree. Acceptance checks the original source/destination parents and file ownership; Resume then starts fresh review and checks."), this.button("Accept manually repaired merge", () => this.mutate("run.resolve")), this.button("Recover conflict pause from old runtime", () => this.reconcile("run.recover")));
    if (run.phase === "awaiting-plan") main.append(this.button("Approve required outcomes and ownership", () => this.mutate("run.approve")));
    if (run.phase === "ready-to-land" && !pendingRepair) main.append(
      this.button("Land exact checked integration", () => this.mutate("run.land")),
      this.button("Prepare merge with newer project changes", () => this.mutate("run.repair", { operationId: operationId() })),
      this.button("Verify build already delivered", () => this.mutate("run.observeLanding")));
    if (repair) {
      main.append(this.el("h3", "Landing repair"), this.el("pre", `${repair.stage} · ${repair.operationId}\nChecked build: ${repair.source}\nNewer project: ${repair.destination}\nBranch: ${repair.destinationBranch}\n${repair.thread?.worktree ?? "Preparation interrupted; inspect retained authority before further actions."}\nResult: ${repair.result ?? "Not accepted"}`));
      if (repair.stage === "prepared" || repair.stage === "accepting") main.append(
        this.el("p", "The original project is unchanged. Inspect this retained worktree, resolve conflicts and commit the exact two-parent merge. Stop every external writer before accepting. A fully settled Stop permits explicit acceptance; only a separate Resume starts work again. The merged revision is unchecked: Resume uses the original remaining budget for fresh lead review and all configured checks. Landing then requires a separate owner decision."),
        this.button("Accept exact committed landing repair", () => this.mutate("run.acceptRepair")));
      if (repair.stage === "preparing") main.append(this.el("p", "Preparation is incomplete or uncertain. This identity will not replay Git creation or merge. Retained worktrees and records require manual inspection."));
      if (repair.stage === "accepted") main.append(this.el("p", "Repair accepted. Earlier checks apply to their recorded commits only. Fresh checks and review must pass on this integration before a separate explicit landing."));
    }
    if (run.observedDelivery) main.append(this.el("p", `Delivery observed in project commit ${run.observedDelivery}; checks describe the delivered build revision, not every change in this containing commit.`));
    if (run.phase === "recovery-required") main.append(this.el("p", "Inspect retained worktrees and every recorded process. Active interruption has uncertain time and cannot resume. Manual abandonment consumes the original ceiling; it never replays an input, merge, check or landing."), this.button("Record manual cleanup and abandon", () => this.reconcile("run.abandon")));
    main.append(this.el("h3", "Required outcomes and ownership"));
    if (run.plan) { main.append(this.el("p", run.plan.summary), this.el("pre", run.plan.outcomes.join("\n"))); for (const part of run.plan.parts) main.append(this.el("h4", part.title), this.el("pre", `${part.owns.join("\n")}\n\n${part.prompt}\n\nOutcomes:\n${part.outcomes.join("\n")}`)); } else main.append(this.el("p", "Waiting for the lead's proposed plan. No workers start before owner approval."));
    main.append(this.el("h3", "Native workers and retained work"));
    for (const task of run.tasks) main.append(this.el("pre", `${task.role} · ${task.part?.title ?? (task.role === "lead" || task.role === "review" ? "lead" : "Unattributed worker")} · ${task.phase}\n${task.sessionId ?? "No native target"}\n${task.thread?.worktree ?? "Worktree pending"}${task.error ? `\n${task.error}` : ""}`));
    if (run.integration) main.append(this.el("p", "Daemon integration worktree"), this.el("pre", run.integration.worktree));
    main.append(this.el("h3", "Configured check evidence"), this.el("p", "Worker completion, integration, command checks and landing are separate facts. Command checks do not measure gameplay or visual quality; native vision appraisals are listed separately below."));
    for (const check of run.request.checks) main.append(this.el("pre", `${check.title}: ${JSON.stringify([check.program, ...check.args])}\nTimeout ${check.timeoutMs / 1000}s`));
    for (const evidence of run.evidence) main.append(this.el("pre", `${evidence.checkId}: ${checkStatus(evidence)}\nExact commit: ${evidence.commit}\nCommand SHA-256: ${evidence.commandSha256}\nOutput SHA-256: ${evidence.outputSha256}\n${evidence.elapsedMs}ms · ${evidence.omittedBytes} output bytes omitted\n${evidence.output}`));
    if (run.review) main.append(this.el("h3", "Settled lead review"), this.el("pre", `${run.reviewedCommit}\n${run.review.summary}\n${run.review.repairs.map(repair => `${repair.partId}: ${repair.prompt}`).join("\n")}`));
    main.append(this.el("h3", "Preserved revisions"), this.el("pre", `First passing: ${run.firstPassing ?? "None"}\nLatest passing: ${run.latestPassing ?? "None"}\nLanded: ${run.landed ?? "None"}`));
    if (run.intent) main.append(this.el("p", "Retained operation intent; inspect facts without replay"), this.el("pre", JSON.stringify(run.intent, null, 2)));
    this.proof.render(main, run, this.busy || this.uncertain);
    main.append(this.el("h3", "Durable journal"), this.el("pre", `${run.omittedEvents} older execution messages omitted\n${run.events.join("\n")}`));
  }
  private async reconcile(method: string): Promise<void> { if (!window.confirm("Confirm that you personally stopped EVERY recorded worker/check process for this project, including processes from the interrupted daemon. This records your manual assertion; it cannot verify unknown processes.")) return; await this.mutate(method, { confirmation: "I stopped every worker process for this project" }); }
}
