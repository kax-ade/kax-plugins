import { judgmentTotal, parseProofReport, verifyProofReport, type ProofReport, type Judgment, type ProofFrame } from "./proof-model.js";
import type { Run } from "./execution-model.js";

type Host = { call<T>(method: string, params: unknown): Promise<T>; action(operation: () => Promise<void>): void; mutate(method: string, extra: object): Promise<void> };
const el = <K extends keyof HTMLElementTagNameMap>(tag: K, text?: string): HTMLElementTagNameMap[K] => { const node = document.createElement(tag); if (text !== undefined) node.textContent = text; return node; };

/** Scores are displayed as model appraisals; native captures/actions retain separate identities. */
export class ProofPanel {
  private report?: ProofReport; private error = ""; private runId = ""; private generation = 0; private selection: {gitCommit: string; sourceSha256: string; receiptId: string} | null = null;
  private target = ""; private build = ""; private model = ""; private rubric = "Compare the target and build. Explain visible differences and what the captured actions actually establish.";
  private accepted = new Set<string>(); private images = new Map<string, ProofFrame>();
  constructor(private readonly host: Host) {}
  invalidate(): void { this.generation++; this.report = undefined; this.images.clear(); this.selection = null; this.error = "Current native evidence unavailable; refresh to recheck custody."; }
  async refresh(run: Run): Promise<void> {
    const generation = ++this.generation;
    if (this.runId !== run.id) { this.runId = run.id; this.target = ""; this.build = ""; this.accepted.clear(); this.images.clear(); this.selection = null; }
    try {
      const report = parseProofReport(await this.host.call("proof.read", { id: run.id }), run.id);
      await verifyProofReport(report);
      if (report.revision !== run.revision) throw new Error("Build changed while reading capture evidence; refresh.");
      if (this.runId !== run.id || generation !== this.generation) return;
      const selection = await this.host.call<{gitCommit:string;sourceSha256:string;receiptId:string}|null>("proof.selection", {id: run.id});
      if (this.runId !== run.id || generation !== this.generation) return;
      const fresh = new Map<string, ProofFrame>();
      for (const worker of report.workers.slice(0, 8)) {
        const key = `${worker.receiptId}/${worker.frameId}`;
        try { const frame = await this.host.call<ProofFrame>("proof.frame", { id: run.id, taskId: worker.taskId, receiptId: worker.receiptId, frameId: worker.frameId }); fresh.set(key, frame); }
        catch { /* An ended worker or expired PNG is unavailable; never keep its earlier live image. */ }
      }
      if (this.runId === run.id && generation === this.generation) { this.report = report; this.error = ""; this.selection = selection; this.images = fresh; }
    } catch (error) { if (this.runId === run.id && generation === this.generation) { this.report = undefined; this.images.clear(); this.selection = null; this.error = error instanceof Error ? error.message : "Native evidence unavailable."; } }
  }
  render(main: HTMLElement, run: Run, busy: boolean): void {
    const section = el("section"); section.className = "native-proof"; section.setAttribute("aria-label", "Native capture and judge evidence");
    section.append(el("h3", "Captured game evidence")); main.append(section);
    if (!this.report || this.report.runId !== run.id) { section.append(el("p", this.error || "Native capture evidence has not been refreshed.")); return; }
    const report = this.report;
    section.append(el("p", this.selection ? `Currently playing native captured build ${this.selection.gitCommit} · source ${this.selection.sourceSha256} · receipt ${this.selection.receiptId}` : "No exact captured build is currently attached in the native player."));
    section.append(el("p", "Native PNG captures and recorded actions are evidence. Visual/gameplay scores are model appraisals of that evidence. They do not establish phone performance or authorize landing."));
    if (!report.captures.length) section.append(el("p", "No native captured game is associated with this build. Run an approved hidden game check or exact-revision build capture first."));
    for (const capture of report.captures) {
      const row = el("details"), summary = el("summary", `${capture.state} · ${capture.source.gitCommit ?? "Git derivation unproven"} · ${capture.frames.length} retained frames`);
      row.append(summary, el("p", `Native capture ${capture.id} · frozen source ${capture.source.revision}`), el("p", `${capture.source.directory}/${capture.source.entry}`));
      if (capture.source.observedHead && !capture.source.gitCommit) row.append(el("p", `Observed repository HEAD ${capture.source.observedHead}; it does not prove which source produced this built game.`));
      if (capture.source.gitCommit) row.append(this.button("Play this exact captured build", async () => { await this.host.call("proof.play", {id: run.id, receiptId: capture.id}); }, busy));
      section.append(row);
    }
    const workers = el("section"); workers.setAttribute("aria-label", "Live native worker game screens"); workers.append(el("h4", "Worker game screens"));
    for (const worker of report.workers) {
      const row = el("figure"), image = this.images.get(`${worker.receiptId}/${worker.frameId}`), task = run.tasks.find(t => t.id === worker.taskId);
      row.append(el("figcaption", `${task?.part?.title ?? worker.taskId} · native session ${task?.sessionId ?? "unavailable"} · frozen source ${worker.sourceSha256}`));
      if (image) { const img = el("img"); img.src = `data:image/png;base64,${image.png}`; img.alt = `Latest native game frame for ${task?.part?.title ?? worker.taskId}`; img.width = 422; img.height = 195; row.append(img); }
      else row.append(el("p", "Current frame unavailable. Refresh to read the latest matching task receipt.")); workers.append(row);
    }
    if (!report.workers.length) workers.append(el("p", "No currently running native task has a matching running game capture. Historical screenshots are not labeled live."));
    section.append(workers);
    this.judgeForm(section, busy);
    for (const judgment of report.judgments) this.judgment(section, judgment, busy);
  }
  private button(text: string, operation: () => Promise<void>, disabled: boolean): HTMLButtonElement {
    const node = el("button", text); node.type = "button"; node.disabled = disabled; node.onclick = () => this.host.action(operation); return node;
  }
  private judgeForm(section: HTMLElement, busy: boolean): void {
    const choices = this.report!.captures.flatMap(receipt => receipt.source.gitCommit ? receipt.frames.map(frame => ({ receipt, frame, id: `${receipt.id}/${frame.id}` })) : []);
    if (!choices.length) { section.append(el("p", "A vision judge requires native exact-revision build captures. Generic folder checks cannot establish that provenance.")); return; }
    section.append(el("h4", "Request one vision appraisal"));
    const select = (label: string, value: string, update: (value: string) => void) => {
      const wrap = el("label", label), input = el("select"); input.append(new Option("Choose an exact native capture", ""));
      for (const choice of choices) input.append(new Option(`${choice.receipt.source.gitCommit?.slice(0, 12)} · ${new Date(choice.frame.capturedAt).toLocaleString()} · ${choice.frame.id.slice(0, 8)}`, choice.id));
      input.dataset.proofFocus = label; input.value = value; input.disabled = busy; input.onchange = () => { update(input.value); this.accepted.clear(); }; wrap.append(input); section.append(wrap);
    };
    select("Target image", this.target, value => { this.target = value; }); select("Build image", this.build, value => { this.build = value; });
    const model = el("label", "Claude model"), input = el("input"); input.dataset.proofFocus = "model"; input.value = this.model; input.maxLength = 200; input.disabled = busy; input.oninput = () => { this.model = input.value; this.accepted.clear(); }; model.append(input); section.append(model);
    const rubric = el("label", "Judging instructions"), area = el("textarea"); area.dataset.proofFocus = "rubric"; area.value = this.rubric; area.maxLength = 4000; area.disabled = busy; area.oninput = () => { this.rubric = area.value; this.accepted.clear(); }; rubric.append(area); section.append(rubric);
    section.append(this.button("Review frozen appraisal request", async () => {
      const target = choices.find(choice => choice.id === this.target), build = choices.find(choice => choice.id === this.build);
      if (!target || !build || !this.model.trim() || !this.rubric.trim()) throw new Error("Choose target/build frames, an explicit Claude model and judging instructions.");
      await this.host.mutate("judge.quote", { targetReceiptId: target.receipt.id, targetFrameId: target.frame.id, buildReceiptId: build.receipt.id, buildFrameId: build.frame.id, model: this.model, rubric: this.rubric });
    }, busy));
  }
  private judgment(section: HTMLElement, judgment: Judgment, busy: boolean): void {
    const row = el("article"), total = judgmentTotal(judgment); row.setAttribute("aria-label", "Native vision appraisal");
    row.append(el("h4", `Vision appraisal · ${judgment.state}`), el("p", `Requested ${judgment.provider}/${judgment.requestedModel}; provider-reported model ${judgment.actualModel ?? "unknown"}.`),
      el("p", `Build ${judgment.build.gitCommit} · PNG ${judgment.build.pngSha256}; target PNG ${judgment.target.pngSha256}.`), el("p", `Provider configuration ${judgment.providerVersion} · prompt SHA-256 ${judgment.promptSha256}`));
    if (judgment.appraisal) {
      row.append(el("p", total === null ? "Complete rubric total unavailable because some criteria are unknown." : `Model appraisal ${total}/20 · host-computed rubric total`));
      for (const score of judgment.appraisal.scores) row.append(el("p", `${score.key}: ${score.score ?? "unknown"}/5 · ${score.reason}`));
      row.append(el("p", judgment.appraisal.summary), el("p", `Uncertainty: ${judgment.appraisal.uncertainty}`));
    }
    if (judgment.error) row.append(el("p", judgment.error));
    const details = el("details"); details.append(el("summary", "Frozen prompt and retained raw reply"), el("pre", judgment.prompt), el("pre", judgment.rawReply || "No provider reply retained."), el("p", `Reply SHA-256 ${judgment.rawReplySha256}`)); row.append(details);
    if (judgment.state === "quoted") {
      const consent = el("label", "I authorize one paid Claude vision turn with these exact images, provider configuration, model and prompt"), checkbox = el("input"); checkbox.dataset.proofFocus = `consent-${judgment.id}`; checkbox.type = "checkbox"; checkbox.checked = this.accepted.has(judgment.id); checkbox.disabled = busy;
      const start = this.button("Run this exact vision appraisal", async () => { if (!this.accepted.delete(judgment.id)) throw new Error("Accept the frozen vision request first."); await this.host.mutate("judge.start", { judgeId: judgment.id, promptSha256: judgment.promptSha256, confirmation: "I accept this exact paid vision appraisal" }); }, busy || !checkbox.checked);
      checkbox.onchange = () => { if (checkbox.checked) this.accepted.add(judgment.id); else this.accepted.delete(judgment.id); start.disabled = busy || !checkbox.checked; }; consent.prepend(checkbox); row.append(consent, start);
    }
    if (judgment.state === "running") row.append(this.button("Cancel vision appraisal", () => this.host.mutate("judge.cancel", { judgeId: judgment.id }), busy));
    section.append(row);
  }
}
