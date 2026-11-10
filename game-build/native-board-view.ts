import {judgmentTotal} from "./proof-model.js";
import { morningReport, type NativeObservation, type NativeReport } from "./native-board.js";
const el = <K extends keyof HTMLElementTagNameMap>(tag: K, text?: string): HTMLElementTagNameMap[K] => { const node = document.createElement(tag); if (text !== undefined) node.textContent = text; return node; };
/** Present Rust-projected facts independently; no completion/check predicates live here. */
export function renderNativeBuild(main: HTMLElement, observation: NativeObservation | undefined, screen: string): void {
  const report = observation?.report; if (!report) return;
  const r = report.record, c = report.custody, card = el("section"); card.className = "build-result"; card.setAttribute("aria-label", "Observed native build");
  card.append(el("p", "NATIVE EXECUTION · OBSERVED FACTS"), el("h3", r.request.title), el("p", `Execution ${r.phase} · control ${r.control} · custody ${c.phase} · outcome ${c.outcome ?? "not closed"}`),
    el("p", `Observed ${observation.observedAt}. Refresh to read present durable facts. No snapshot/run association is inferred.`),
    el("p", `Plan ${r.planAccepted ? "accepted" : "not accepted"} · required parts ${report.requiredPartsIntegrated ? "integrated" : "not all integrated"}`),
    el("p", `Original ceiling ${r.request.totalMs} ms · persisted worked ${c.clock.worked_ms} ms · spendable sample ${c.spendableMs} ms${c.clock.uncertain ? " · accounting uncertain" : ""}`), el("p", r.message));
  if (c.waitReason) card.append(el("p", `Custody wait: ${JSON.stringify(c.waitReason)}`));
  if (r.intent) card.append(el("p", `Unsettled ${r.intent.kind} intent; inspect Run Game Build before any further owner decision.`));
  card.append(el("p", "Commands, integrated parts and landing are separate facts. Native captures and model appraisals are listed separately when available. Physical phone performance requires device evidence."));
  main.append(card);
  if (observation.proofError) card.append(el("p", `Native capture evidence unavailable: ${observation.proofError}`));
  const proofs = observation.proofs;
  if (proofs && proofs.runId === r.id && proofs.revision === r.revision) {
    const evidence = el("section"); evidence.setAttribute("aria-label", "Observed native game evidence"); evidence.append(el("h3", "Native captured games and vision appraisals"));
    for (const capture of proofs.captures) evidence.append(el("p", `${capture.state} · receipt ${capture.id} · ${capture.source.gitCommit ? `native exact Git ${capture.source.gitCommit}` : "Git derivation unproven"} · frozen source ${capture.source.revision} · ${capture.frames.length} frames`));
    for (const judgment of proofs.judgments) { const total=judgmentTotal(judgment); evidence.append(el("p", `Vision appraisal ${judgment.state} · requested ${judgment.requestedModel} · actual ${judgment.actualModel ?? "unknown"} · model score ${total === null ? "unavailable" : `${total}/20`}`)); if(judgment.appraisal) evidence.append(el("p",`Uncertainty: ${judgment.appraisal.uncertainty}`)); }
    if (screen === "Workers") for (const worker of proofs.workers) { const frame=observation.proofFrames?.find(frame=>frame.receiptId===worker.receiptId && frame.frameId===worker.frameId); if(!frame)continue; const figure=el("figure"),image=el("img"); image.src=`data:image/png;base64,${frame.png}`; image.alt=`Observed live native worker game ${worker.taskId}`; image.width=422;image.height=195;figure.append(el("figcaption",`Live native worker ${worker.taskId} at ${observation.observedAt} · source ${worker.sourceSha256}`),image);evidence.append(figure); }
    evidence.append(el("p", "Open Run Game Build to review an exact captured playable or authorize one vision turn. Refresh observations to read current worker frames."));main.append(evidence);
  }
  if (screen === "Workers" || screen === "Steps") nativeTasks(main, report, screen);
  if (screen === "Versions") nativeVersions(main, report);
  if (screen === "Morning") {
    const section = el("section"); section.setAttribute("aria-label", "Observed morning report");
    const body = morningReport(report, observation.observedAt), download = el("button", "Export observed report"); download.type = "button";
    download.onclick = () => { const url = URL.createObjectURL(new Blob([body], { type: "text/plain;charset=utf-8" })), link = el("a"); link.href = url; link.download = `cadre-build-${r.id}.txt`; link.click(); setTimeout(() => URL.revokeObjectURL(url), 0); };
    section.append(el("h3", "Morning report · observed facts"), el("p", "This observed-time report has no inferred run start date. Exporting it starts no work and grants no execution authority."), download, el("pre", body)); main.append(section);
  }
}
function nativeTasks(main: HTMLElement, report: NativeReport, screen: string): void {
  const r = report.record, section = el("section"); section.setAttribute("aria-label", screen === "Workers" ? "Native build workers" : "Native build steps");
  section.append(el("h3", screen === "Workers" ? "Native build workers" : "Native build steps"));
  if (screen === "Steps") { section.append(el("h4", "Owner request"), el("p", r.request.prompt)); for (const outcome of r.plan?.outcomes ?? []) section.append(el("p", `Required outcome: ${outcome}`)); }
  for (const task of r.tasks.filter(task => screen === "Steps" || ["worker", "repair"].includes(task.role))) {
    const row = el("article"); row.className = "worker-row";
    row.append(el("h4", task.part?.title ?? task.role), el("p", `${task.role} · ${task.phase} · native session ${task.sessionId ?? "not admitted"}`));
    if (task.part) row.append(el("p", `Owner-reviewed paths: ${task.part.owns.join(", ")}`));
    if (task.thread) row.append(el("p", `Retained worktree: ${task.thread.worktree}`));
    if (task.error) row.append(el("p", task.error)); section.append(row);
  }
  section.append(el("p", "Running/settling tasks retain their own state when another part integrates. Completed native writing, integration and configured checks are distinct receipts.")); main.append(section);
}
function nativeVersions(main: HTMLElement, report: NativeReport): void {
  const section = el("section"); section.setAttribute("aria-label", "Native checked versions");
  section.append(el("h3", "Native checked versions"));
  for (const [label, sha] of [["Accepted original", report.record.originHead], ["Last recorded integration checkpoint", report.integrationCheckpoint], ["Retained first passing", report.record.firstPassing], ["Retained latest passing", report.record.latestPassing], ["Recorded landing", report.record.landed]]) section.append(el("p", `${label}: ${sha ?? "none"}`));
  section.append(el("p", `Matching guarded landing receipt: ${report.landingReceiptMatches}. Current playable version: unavailable.`));
  for (const version of report.versions) {
    const row = el("article"); row.className = "worker-row"; row.append(el("h4", version.commit), el("p", `Frozen command bundle: ${version.configuredChecksPassed ? "passed" : "not established"}`));
    for (const check of version.checks) { const evidence = check.latestEvidenceIndex === null ? undefined : report.record.evidence[check.latestEvidenceIndex]; row.append(el("p", `${check.checkId} · definition ${check.commandSha256} · ${check.definitionMatches ? "matching frozen command" : "missing/mismatched frozen command"} · ${evidence ? `exit ${evidence.exitCode ?? "signal"}; timeout ${evidence.timedOut}; tracked tree unchanged ${evidence.unchanged}` : "evidence missing"}`)); }
    section.append(row);
  }
  section.append(el("p", "These are retained command observations for exact commits. Check environments may differ between commands; passing references remain historical if later checks fail.")); main.append(section);
}
