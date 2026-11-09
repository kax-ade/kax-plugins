/**
 * The Unreal Build section of the Summary panel: the newest build, cook or package run of this
 * session's project -- its state, UBT's action counter, how long it has run -- and its first errors
 * as `file:line` records, refreshed while it runs. Two controls: build the Editor target, and cancel
 * the run in progress. Everything else (cook, package, a different target) is the agent's, through
 * the tools; the panel is where everyone with the client open watches it.
 */
import { callService, el, elapsed, fill, localeOf, ServiceError, type FrameBridge, type Locale } from "../unreal-shared/frame.js";

interface Run { sleepPrevention?: {state: string; warning: string | null}; id: string; kind: string; label: string; state: string; elapsedSeconds?: number; projectId?: string }
interface Diagnostic { severity: string; kind: string; relativeFile?: string; file?: string; line?: number; column?: number; code?: string; message: string; count?: number }
export interface StatusValue {
  run: Run;
  errors: number;
  warnings: number;
  progress?: { done: number; total: number; action: string };
  result?: { outcome: string; reason?: string };
}
interface ErrorsValue { diagnostics: Diagnostic[]; truncated?: number }

const ACTIVE = new Set(["starting", "running", "cancelling"]);
export const POLL_ACTIVE_MS = 3_000;
export const POLL_IDLE_MS = 30_000;

const STRINGS: Record<Locale, Record<string, string>> = {
  en: {
    loading: "Reading builds…",
    noProject: "No Unreal project (.uproject) in this workspace.",
    noRuns: "No build has run here yet.",
    failed: "Builds could not be read: {{message}}",
    counts: "{{errors}} errors · {{warnings}} warnings",
    more: "{{count}} more — ask the agent, or read build_errors.",
    build: "Build editor",
    cancel: "Cancel",
    starting: "starting", running: "running", cancelling: "cancelling", succeeded: "succeeded", failed_state: "failed", cancelled: "cancelled", lost: "lost",
    actionFailed: "{{message}}",
    sleepUnavailable: "Sleep prevention is unavailable. Work continues; this machine may sleep.",
    sleepDisabled: "Sleep prevention is off. This machine may sleep while work continues.",
    sleepLimit: "The six-hour sleep-prevention limit was reached. Work continues; this machine may sleep.",
  },
  "zh-CN": {
    loading: "正在读取构建…",
    noProject: "此工作区中没有 Unreal 项目（.uproject）。",
    noRuns: "这里还没有运行过构建。",
    failed: "无法读取构建：{{message}}",
    counts: "{{errors}} 个错误 · {{warnings}} 个警告",
    more: "还有 {{count}} 条——请询问代理，或查看 build_errors。",
    build: "构建编辑器",
    cancel: "取消",
    starting: "启动中", running: "运行中", cancelling: "取消中", succeeded: "成功", failed_state: "失败", cancelled: "已取消", lost: "已中断",
    actionFailed: "{{message}}",
    sleepUnavailable: "无法阻止休眠。任务继续运行，但这台电脑可能进入休眠。",
    sleepDisabled: "已关闭防休眠。任务运行时，这台电脑可能进入休眠。",
    sleepLimit: "已达到六小时防休眠时限。任务继续运行，但这台电脑可能进入休眠。",
  },
};

export class UnrealBuildView {
  readonly root: HTMLElement;
  private readonly doc: Document;
  private readonly win: Window;
  private strings: Record<string, string>;
  // The window's own timer, so its handle is the DOM's `number` whichever runtime typed `setTimeout`.
  private timer?: number;
  private disposed = false;
  private busy = false;
  private notice?: string;
  private projectId?: string;

  constructor(host: HTMLElement, private readonly bridge: FrameBridge, locale?: string) {
    this.doc = host.ownerDocument;
    this.win = this.doc.defaultView as Window;
    this.strings = STRINGS[localeOf(locale)];
    this.root = el(this.doc, "main", "ue-build");
    this.root.dataset.testid = "unreal-build";
    host.append(this.root);
  }

  setLocale(locale: string): void {
    this.strings = STRINGS[localeOf(locale)];
    void this.refresh();
  }

  private t(key: string, values?: Record<string, string | number>): string {
    return fill(this.strings[key] ?? key, values);
  }

  private schedule(ms: number): void {
    if (this.disposed) return;
    if (this.timer !== undefined) this.win.clearTimeout(this.timer);
    this.timer = this.win.setTimeout(() => { void this.refresh(); }, ms);
  }

  async refresh(): Promise<void> {
    if (this.disposed) return;
    if (!this.root.hasChildNodes()) this.root.append(el(this.doc, "p", "ue-muted", this.t("loading")));
    let status: StatusValue | undefined;
    try {
      if (this.projectId === undefined) {
        const info = await callService<{ projectId: string }>(this.bridge, "status");
        this.projectId = info.projectId;
      }
      status = await callService<StatusValue>(this.bridge, "run.status", { projectId: this.projectId, tail: 0 });
    } catch (error) {
      if (this.disposed) return;
      const code = error instanceof ServiceError ? error.code : "";
      if (code === "NO_RUNS") this.render(undefined, []);
      else if (code === "NO_PROJECT") { this.root.replaceChildren(el(this.doc, "p", "ue-muted", this.t("noProject"))); }
      else this.root.replaceChildren(el(this.doc, "p", "ue-error", this.t("failed", { message: error instanceof Error ? error.message : String(error) })));
      this.schedule(POLL_IDLE_MS);
      return;
    }
    let errors: Diagnostic[] = [];
    let truncated = 0;
    if (status.errors > 0) {
      try {
        const value = await callService<ErrorsValue>(this.bridge, "run.errors", { runId: status.run.id, severity: "error", limit: 5 });
        errors = value.diagnostics;
        truncated = Math.max(0, status.errors - errors.length);
      } catch { /* the counts above still say there are errors */ }
    }
    if (this.disposed) return;
    this.render(status, errors, truncated);
    this.schedule(ACTIVE.has(status.run.state) ? POLL_ACTIVE_MS : POLL_IDLE_MS);
  }

  private render(status: StatusValue | undefined, errors: Diagnostic[], truncated = 0): void {
    const children: Node[] = [];
    if (!status) {
      children.push(el(this.doc, "p", "ue-muted", this.t("noRuns")));
    } else {
      const run = status.run;
      const box = el(this.doc, "section", "ue-run");
      const head = el(this.doc, "div", "ue-run-head");
      const state = el(this.doc, "span", "ue-state", this.t(run.state === "failed" ? "failed_state" : run.state));
      state.dataset.state = run.state;
      head.append(state, el(this.doc, "span", undefined, run.label), el(this.doc, "span", "ue-muted", elapsed(run.elapsedSeconds)));
      box.append(head);
      if (ACTIVE.has(run.state) && run.sleepPrevention?.warning) {
        const key = run.sleepPrevention.state === "disabled" ? "sleepDisabled" : run.sleepPrevention.state === "limit" ? "sleepLimit" : "sleepUnavailable";
        const warning = el(this.doc, "div", "ue-muted", this.t(key));
        warning.dataset.sleepPrevention = run.sleepPrevention.state;
        warning.setAttribute("role", "status");
        box.append(warning);
      }
      if (status.progress && ACTIVE.has(run.state)) {
        const bar = el(this.doc, "div", "ue-progress");
        const fillBar = el(this.doc, "span");
        fillBar.style.width = `${Math.round((100 * status.progress.done) / Math.max(1, status.progress.total))}%`;
        bar.append(fillBar);
        bar.setAttribute("role", "progressbar");
        bar.setAttribute("aria-valuenow", String(status.progress.done));
        bar.setAttribute("aria-valuemax", String(status.progress.total));
        box.append(bar, el(this.doc, "div", "ue-muted", `[${status.progress.done}/${status.progress.total}] ${status.progress.action}`));
      }
      box.append(el(this.doc, "div", "ue-muted", this.t("counts", { errors: status.errors, warnings: status.warnings })));
      if (status.result?.reason && !ACTIVE.has(run.state) && run.state !== "succeeded") box.append(el(this.doc, "div", "ue-error", status.result.reason));
      if (errors.length) {
        const list = el(this.doc, "ul", "ue-diags");
        for (const d of errors) {
          const item = el(this.doc, "li", "ue-diag");
          item.dataset.severity = d.severity;
          const where = d.relativeFile ?? d.file;
          if (where) {
            // The last two segments fit a narrow card; the whole path is the tooltip.
            const short = where.split(/[\\/]/).slice(-2).join("/");
            const line = el(this.doc, "div", "ue-diag-where", `${short}${d.line ? `:${d.line}` : ""}${d.column ? `:${d.column}` : ""}${d.code ? ` ${d.code}` : ""}`);
            line.title = where;
            item.append(line);
          }
          item.append(el(this.doc, "div", "ue-diag-msg", `${d.message}${d.count && d.count > 1 ? ` (×${d.count})` : ""}`));
          list.append(item);
        }
        box.append(list);
        if (truncated > 0) box.append(el(this.doc, "div", "ue-muted", this.t("more", { count: truncated })));
      }
      children.push(box);
    }
    const actions = el(this.doc, "div", "ue-actions");
    const active = status !== undefined && ACTIVE.has(status.run.state);
    const build = el(this.doc, "button", undefined, this.t("build"));
    build.type = "button";
    build.dataset.action = "build";
    build.disabled = active || this.busy;
    build.addEventListener("click", () => { void this.act("build.start", { projectId: this.projectId }); });
    actions.append(build);
    if (active && status) {
      const cancel = el(this.doc, "button", undefined, this.t("cancel"));
      cancel.type = "button";
      cancel.dataset.action = "cancel";
      cancel.disabled = this.busy || status.run.state === "cancelling";
      cancel.addEventListener("click", () => { void this.act("run.cancel", { runId: status.run.id }); });
      actions.append(cancel);
    }
    children.push(actions);
    if (this.notice) children.push(el(this.doc, "p", "ue-error", this.notice));
    this.root.replaceChildren(...children);
  }

  private async act(method: string, params: Record<string, unknown>): Promise<void> {
    if (this.busy) return;
    this.busy = true;
    this.notice = undefined;
    try {
      await callService(this.bridge, method, params);
    } catch (error) {
      this.notice = this.t("actionFailed", { message: error instanceof Error ? error.message : String(error) });
    } finally {
      this.busy = false;
    }
    await this.refresh();
  }

  dispose(): void {
    this.disposed = true;
    if (this.timer !== undefined) this.win.clearTimeout(this.timer);
  }
}
