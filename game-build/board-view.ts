import { AREAS, MAX_REPORT_BYTES, boardOf, roundTotal, type BoardObservation, type BoardReport, type BoardMedia, type BoardRound, type Score } from "./board.js";
import type { Library } from "./model.js";
import { type NativeObservation } from "./native-board.js";
import { renderNativeBuild } from "./native-board-view.js";
type Host = { action(operation: () => Promise<void>): void; call<T>(method: string, params?: unknown): Promise<T>; updated(library: Library): void };
type Screen = "Board" | "Steps" | "Workers" | "Versions" | "Evidence" | "Optimization" | "Morning";
/** Read-only projections and explicit imports/follow-up drafts; no worker/process/model controls. */
export class BoardPanel {
  private snapshotId = ""; private sessionId = ""; private observation?: BoardObservation; private observedSnapshot = "";
  private native?: NativeObservation; private nativeError = ""; private nativeRunId = ""; private refreshToken = 0;
  private screen: Screen = "Board"; private roundId = ""; private before = ""; private after = ""; private busy = false;
  constructor(private readonly host: Host) {}
  private el<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string, className?: string): HTMLElementTagNameMap[K] {
    const node = document.createElement(tag); if (text !== undefined) node.textContent = text; if (className) node.className = className; return node;
  }
  private button(label: string, run: () => Promise<void>, disabled = false): HTMLButtonElement {
    const button = this.el("button", label); button.type = "button"; button.disabled = this.busy || disabled; button.onclick = () => this.host.action(run); return button;
  }
  private select(label: string, selected: string, choices: [string, string][], change: (value: string) => Promise<void>): HTMLElement {
    const wrapper = this.el("label", label), select = this.el("select"); select.disabled = this.busy;
    for (const [value, title] of choices) { const option = this.el("option", title); option.value = value; select.append(option); }
    select.value = selected; select.onchange = () => this.host.action(() => change(select.value)); wrapper.append(select); return wrapper;
  }
  dispose(): void { this.refreshToken++; this.observation = undefined; this.native = undefined; }
  async reload(library: Library): Promise<void> {
    if (!library.runs.some(each => each.id === this.snapshotId)) { this.snapshotId = library.runs.at(-1)?.id ?? ""; this.sessionId = ""; this.nativeRunId = ""; }
    const token = ++this.refreshToken, snapshotId = this.snapshotId, sessionId = this.sessionId, nativeRunId = this.nativeRunId;
    this.observation = undefined; this.native = undefined; this.nativeError = "";
    if (!snapshotId) return;
    const [project, native] = await Promise.allSettled([
      this.host.call<BoardObservation>("observe", { id: snapshotId, ...(sessionId ? { sessionId } : {}) }),
      this.host.call<NativeObservation>("native.observe", { id: snapshotId, ...(nativeRunId ? { runId: nativeRunId } : {}) }),
    ]);
    if (token !== this.refreshToken || snapshotId !== this.snapshotId) return;
    this.observedSnapshot = snapshotId;
    if (native.status === "fulfilled" && native.value.complete === true && Array.isArray(native.value.runs)) { this.native = native.value; this.nativeError = native.value.error ?? ""; }
    else this.nativeError = native.status === "rejected" ? String(native.reason instanceof Error ? native.reason.message : native.reason).slice(0, 1000) : "This host has no native execution reader.";
    if (project.status === "rejected") throw project.reason;
    this.observation = project.value; this.sessionId = project.value.selectedSessionId ?? "";
  }
  render(main: HTMLElement, library: Library, busy: boolean): void {
    this.busy = busy;
    if (!library.runs.some(each => each.id === this.snapshotId)) { this.snapshotId = library.runs.at(-1)?.id ?? ""; this.sessionId = ""; this.nativeRunId = ""; this.dispose(); }
    const snapshot = library.runs.find(each => each.id === this.snapshotId), report = library.boards?.find(each => each.snapshotId === this.snapshotId);
    const observation = this.observedSnapshot === this.snapshotId ? this.observation : undefined;
    main.classList.add("build-board-main"); main.append(this.el("h2", "Builds"), this.el("p", "Project sessions and commits come from this connection. Prepared instructions do not start a coordinated build."));
    if (!snapshot) { main.append(this.el("p", "Prepare a snapshot first, then open Builds to inspect its project and keep a build report.", "empty-board")); return; }
    main.append(this.select("Prepared work", snapshot.id, [...library.runs].reverse().map(each => [each.id, each.task.slice(0, 100)]), async value => { this.snapshotId = value; this.sessionId = ""; this.nativeRunId = ""; this.roundId = ""; this.before = ""; this.after = ""; await this.reload(library); }), this.el("p", snapshot.project, "project"),
      this.button("Refresh project observations", () => this.reload(library)));
    const earlier = library.runs.filter(each => each.project === snapshot.project && each.created < snapshot.created).sort((a, b) => b.created.localeCompare(a.created))[0];
    if (earlier) main.append(this.button("Earlier prepared work", async () => { this.snapshotId = earlier.id; this.sessionId = ""; this.nativeRunId = ""; this.roundId = ""; await this.reload(library); }));
    main.append(this.el("p", "Native execution facts are read separately for an explicitly selected run. Trusted judge/capture provenance and native preview/version handoff remain unavailable. A session finishing is not proof of a delivered, healthy or landed game.", "board-limitation"));
    if (observation) {
      const sessions = [["", "No session selected"], ...observation.sessions.map(each => [each.sessionId, `${each.name} · ${each.status}`])] as [string, string][];
      main.append(this.select("Observed project chat", this.sessionId, sessions, async value => { this.sessionId = value; await this.reload(library); }), this.el("p", `Observed ${new Date(observation.observedAt).toLocaleString()} · ${observation.history} held history. ${observation.omittedSessions} older project chat(s) omitted.`, "observation-note"));
    } else main.append(this.el("p", "Project observations have not been refreshed. No worker activity or version is inferred."));
    if (this.nativeError) main.append(this.el("p", `Native execution unavailable: ${this.nativeError}`, "board-limitation"));
    if (this.native) {
      main.append(this.select("Observed native run", this.nativeRunId, [["", "No native run selected"], ...this.native.runs.map(each => [each.id, `${each.title} · ${each.phase}`] as [string, string]), ...(this.nativeRunId && !this.native.runs.some(each => each.id === this.nativeRunId) ? [[this.nativeRunId, "Selected run · absent from earlier list"] as [string, string]] : [])], async value => { this.nativeRunId = value; await this.reload(library); }),
        this.el("p", `Complete native run list · UUID order, not chronology · observed ${this.native.observedAt}. Selecting a run does not associate it with these prepared instructions.`));
    }
    const controls = this.el("nav", undefined, "board-tabs"); controls.setAttribute("aria-label", "Build detail views");
    for (const screen of ["Board", "Steps", "Workers", "Versions", "Morning", "Evidence", "Optimization"] as Screen[]) {
      const button = this.button(screen, async () => { this.screen = screen; }); button.setAttribute("aria-current", String(screen === this.screen)); controls.append(button);
    }
    main.append(controls);
    renderNativeBuild(main, this.native, this.screen);
    if (this.screen === "Morning" && !this.native?.report) main.append(this.el("p", "Select and refresh an available native run to read its observed morning report."));
    if (report) this.resultCard(main, report, library);
    if (this.screen === "Workers") this.workers(main, observation);
    else if (this.screen === "Versions") this.versions(main, report, observation);
    else if (this.screen === "Evidence") this.evidence(main, report);
    else if (this.screen === "Optimization") this.optimizations(main, report);
    else if (this.screen === "Steps") this.steps(main, report, observation);
    else if (this.screen !== "Morning") this.board(main, report, library);
    const details = this.el("details"), summary = this.el("summary", report ? "Replace imported report" : "Keep an external build report"); details.append(summary, this.el("p", "Import version-1 JSON tied to this prepared snapshot. Scores and result claims remain externally supplied and unverified. File bytes are checked against declared hashes; no URL or local path is fetched. This never changes the project, starts work or makes a version live."));
    const label = this.el("label", "Import external build report"), input = this.el("input"); input.type = "file"; input.accept = ".json,application/json"; input.disabled = busy;
    input.onchange = () => { const file = input.files?.[0]; if (file) this.host.action(async () => {
      if (file.size > MAX_REPORT_BYTES) throw new Error("A board report is limited to 3 MiB.");
      const saved = await this.host.call<Library>("board.import", { revision: library.revision, id: snapshot.id, report: JSON.parse(await file.text()) }); this.host.updated(saved); this.roundId = "";
    }); }; label.append(input); details.append(label);
    if (report) details.append(this.button("Delete imported report", async () => { if (!window.confirm("Delete this imported report? Export a backup first to keep its evidence.")) return; this.host.updated(await this.host.call("board.remove", { revision: library.revision, id: snapshot.id })); }));
    main.append(details);
  }
  private resultCard(main: HTMLElement, report: BoardReport, library: Library): void {
    const card = this.el("section", undefined, "build-result"); card.setAttribute("aria-label", "Imported build result");
    card.append(this.el("p", "EXTERNAL REPORT · ORIGIN UNVERIFIED", "eyebrow"), this.el("h3", `${report.title} · ${report.status}`), this.el("p", report.summary));
    const board = boardOf(report), failed = board.latest ? [...board.latest.frames, ...board.latest.actions].filter(each => each.score === null || each.score < board.floor!).length : null;
    card.append(this.el("p", `${report.steps.length} reported part(s) · ${failed === null ? "Checks unverified" : `${failed} check(s) below the reported floor`} · Reading ${report.reading}`), this.button("Open weakest-first follow-up draft", async () => { await this.host.call("board.open", { id: report.snapshotId, revision: library.revision }); }, !board.latest));
    main.append(card);
  }
  private board(main: HTMLElement, report: BoardReport | undefined, library: Library): void {
    if (!report) { main.append(this.el("h3", "No judged build report"), this.el("p", "There is no current key-frame, action or play score. Refreshing project activity cannot manufacture a judge verdict.")); return; }
    const board = boardOf(report); main.append(this.el("h3", "Reported scores"), this.el("p", board.total === null ? "No current valid judgement. Reading changed, parse failed, or the build did not load." : `${board.total.toFixed(1)}/10 · target ${board.latest!.bar} · each item at least ${board.floor} · ${board.reached ? "reported target reached" : "reported target not reached"}`));
    const rounds = this.el("div", undefined, "round-list"); rounds.setAttribute("aria-label", "Each judged round");
    for (const [index, each] of board.rounds.entries()) rounds.append(this.button(`Round ${index + 1} · ${each.total === null ? "Unjudged" : `${each.total.toFixed(1)}/10`}${each.restarted ? " · Earlier reading" : ""}`, async () => { this.roundId = each.round.id; }));
    main.append(rounds); const selected = report.rounds.find(each => each.id === this.roundId) ?? report.rounds.at(-1); if (!selected) return;
    this.judgement(main, selected, report.reading);
    if (selected !== board.latest) main.append(this.el("p", "Historical or unusable supplied scores below are excluded from the current judgement and follow-ups.", "board-limitation"));
    const grids = this.el("div", undefined, "score-groups");
    for (const [name, rows] of [["Key frames", selected.frames], ["Actions · weakest first", [...selected.actions].sort((a, b) => (a.score ?? -1) - (b.score ?? -1))], ["Play checks · unmeasured last", [...selected.play].sort((a, b) => (a.score ?? 11) - (b.score ?? 11))]] as [string, Score[]][]) {
      const group = this.el("section"); group.append(this.el("h3", name));
      if (!rows.length) group.append(this.el("p", "Not measured."));
      for (const item of rows) {
        const card = this.el("article", undefined, "score-card"); card.append(this.el("h4", `${item.label} · ${item.score === null ? "Unmeasured" : `${item.score}/10`}`), this.el("p", item.note));
        if (item.score !== null) { const meter = this.el("meter"); meter.min = 0; meter.max = 10; meter.value = item.score; meter.setAttribute("aria-label", `${item.label} reported score`); card.append(meter); }
        const action = selected.actions.find(each => each === item); if (action?.areas) { const dl = this.el("dl"); for (const key of AREAS) dl.append(this.el("dt", key), this.el("dd", `${action.areas[key]}/2`)); card.append(dl); }
        const play = selected.play.find(each => each === item); if (play) card.append(this.el("p", `${play.value ?? "Not measured"} · goal: ${play.goal} · reported device: ${play.side}`));
        for (const key of item.mediaIds) { const media = report.media.find(each => each.id === key); if (media) card.append(this.media(media)); }
        card.append(this.button(`Follow up: ${item.label}`, async () => { await this.host.call("board.open", { id: report.snapshotId, revision: library.revision, itemId: item.id }); }, selected !== board.latest)); group.append(card);
      } grids.append(group);
    } main.append(grids);
  }
  private judgement(main: HTMLElement, round: BoardRound, reading: number): void {
    const details = this.el("details"), summary = this.el("summary", `Judge provenance · ${round.judge.parse} parse · ${round.judge.fallback ? "fallback used" : "requested model served"} · origin unverified`), dl = this.el("dl");
    for (const [key, value] of Object.entries(round.judge)) dl.append(this.el("dt", key), this.el("dd", String(value)));
    details.append(summary, dl, this.el("p", `Head ${round.head} · reading ${round.reading}${round.reading !== reading ? " · scores restarted after this reading" : ""} · loaded: ${round.loaded}`)); main.append(details);
  }
  private workers(main: HTMLElement, observation?: BoardObservation): void {
    main.append(this.el("h3", "Observed workers"), this.el("p", "Children reported for the selected project chat, refreshed on request. They are not claimed as coordinated build workers. Process liveness and screens are unavailable."));
    if (!observation?.selectedSessionId) main.append(this.el("p", "Select a project chat to inspect its actual children."));
    else if (!observation.workers.length) main.append(this.el("p", "No child sessions are held for this chat. History may be incomplete."));
    for (const worker of observation?.workers ?? []) { const row = this.el("article", undefined, "worker-row"); row.append(this.el("h4", worker.name), this.el("p", `${worker.status} · ${worker.state}`)); if (worker.activity) row.append(this.el("p", worker.activity)); if (worker.error) row.append(this.el("p", worker.error, "error")); main.append(row); }
    if (observation?.omittedWorkers) main.append(this.el("p", `${observation.omittedWorkers} additional child session(s) omitted.`));
  }
  private versions(main: HTMLElement, report?: BoardReport, observation?: BoardObservation): void {
    main.append(this.el("h3", "Project history"), this.el("p", "Current live version: unavailable. Commits do not establish gameplay health, deployment or preview identity."));
    if (observation?.versionsError) main.append(this.el("p", observation.versionsError, "error"));
    if (!observation?.versions.length) main.append(this.el("p", "No repository history was read."));
    else { const list = this.el("ol"); for (const version of observation.versions) { const row = this.el("li"); row.append(this.el("strong", version.subject), this.el("p", `${version.sha} · ${version.author}${version.at ? ` · ${new Date(version.at).toLocaleDateString()}` : ""}`)); list.append(row); } main.append(list, this.el("p", observation.versionsComplete ? "All commits returned by this repository query are shown." : "History is bounded; earlier commits may exist.")); }
    if (report) { main.append(this.el("h3", "Versions named by the external report")); const list = this.el("ol"); for (const version of boardOf(report).versions) list.append(this.el("li", `${version.head} · ${version.total ?? "Unjudged"}/10 · ${new Date(version.at).toLocaleString()}`)); main.append(list, this.el("p", "Only explicitly loaded reported heads are listed. A reported head is not a playable version in Cadre.")); }
  }
  private media(each: BoardMedia): HTMLElement {
    const figure = this.el("figure");
    if (each.kind === "still") { const img = this.el("img"); img.src = `data:${each.mime};base64,${each.base64}`; img.alt = each.label; img.loading = "lazy"; figure.append(img); }
    else { const video = this.el("video"); video.src = `data:${each.mime};base64,${each.base64}`; video.controls = true; video.preload = "metadata"; video.setAttribute("aria-label", each.label); figure.append(video); }
    const failure = () => { figure.append(this.el("p", "This evidence could not be decoded by this browser.", "error")); };
    figure.querySelector("img,video")?.addEventListener("error", failure, { once: true });
    figure.append(this.el("figcaption", `${each.label} · ${each.head.slice(0, 12)} · reading ${each.reading} · bytes hash checked, capture origin unverified`)); return figure;
  }
  private evidence(main: HTMLElement, report?: BoardReport): void {
    main.append(this.el("h3", "Still and video evidence"));
    if (!report?.media.length) { main.append(this.el("p", "No sealed native evidence or imported media is available. No worker screen or replay is inferred.")); return; }
    const choices = [["", "Choose evidence"], ...report.media.map(each => [each.id, `${each.label} · ${each.head.slice(0, 8)} · ${each.kind}`])] as [string, string][];
    main.append(this.select("Before evidence", this.before, choices, async value => { this.before = value; }), this.select("After evidence", this.after, choices, async value => { this.after = value; }));
    const compare = this.el("div", undefined, "evidence-compare");
    for (const [label, key] of [["Before", this.before], ["After", this.after]]) { const media = report.media.find(each => each.id === key), panel = this.el("section"); panel.append(this.el("h4", label)); if (media) panel.append(this.media(media)); else panel.append(this.el("p", "Choose a saved evidence item.")); compare.append(panel); }
    main.append(compare, this.el("p", "Comparison order is your selection, not a claim of chronology, the same scene, continuous footage, or native G19 custody."));
    const all = this.el("details"); all.append(this.el("summary", "All imported evidence")); for (const each of report.media) all.append(this.media(each)); main.append(all);
  }
  private optimizations(main: HTMLElement, report?: BoardReport): void {
    main.append(this.el("h3", "Optimization details"), this.el("p", "External measurements keep their exact unit, environment and limitations. Desktop measurements never certify phone performance."));
    if (!report?.optimizations.length) main.append(this.el("p", "No optimization measurement is recorded."));
    for (const each of report?.optimizations ?? []) { const row = this.el("article", undefined, "score-card"); row.append(this.el("h4", each.label), this.el("p", `${each.before} → ${each.after} ${each.unit}`), this.el("p", each.environment), this.el("p", each.note)); main.append(row); }
  }
  private steps(main: HTMLElement, report?: BoardReport, observation?: BoardObservation): void {
    main.append(this.el("h3", "Build steps"), this.el("p", "Imported merge claims are separate from observed session turns. A working part remains working even when its report says some rounds were merged."));
    if (report) { const graph = this.el("ol", undefined, "build-graph"); graph.setAttribute("aria-label", "Reported build graph");
      const request = this.el("li"); request.append(this.el("strong", "You asked"), this.el("p", report.title)); graph.append(request);
      for (const step of report.steps) { const row = this.el("li"); row.append(this.el("strong", `${step.label}${step.roundIds.length > 1 ? ` ×${step.roundIds.length}` : ""}`), this.el("p", `${step.outcome} · ${step.note}`)); for (const key of step.roundIds) { const round = report.rounds.find(each => each.id === key)!; row.append(this.button(`${round.id} · ${roundTotal(round) ?? "Unjudged"}/10`, async () => { this.roundId = round.id; this.screen = "Board"; })); } graph.append(row); }
      const result = this.el("li"); result.append(this.el("strong", "Reported result"), this.el("p", report.summary)); graph.append(result); main.append(graph);
    } else main.append(this.el("p", "No imported build graph exists. Native steps, when available, are shown separately above."));
    main.append(this.el("h3", "Observed chat turns · held live stream"));
    for (const each of observation?.rounds ?? []) { const row = this.el("article", undefined, "worker-row"); row.append(this.el("h4", each.prompt || "Turn began before the held stream"), this.el("p", `${each.toolCalls} tool call(s) · ${each.closed ? "followed by another human turn" : "latest held turn"}`)); main.append(row); }
    if (observation?.omittedRounds) main.append(this.el("p", `${observation.omittedRounds} older held turn(s) omitted.`));
  }
}
