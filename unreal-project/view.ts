/**
 * The Unreal Project section of the Summary panel: which project this session's workspace holds,
 * the engine it builds with, its targets and modules, and the plugin references that would break a
 * build. Read-only: the only control is the project picker, for a workspace with several.
 */
import { callService, el, fill, localeOf, ServiceError, type FrameBridge, type Locale } from "../unreal-shared/frame.js";

interface ProjectEntry { id: string; name: string; error?: string }
export interface ProjectSummary {
  project: { id: string; name: string; engineAssociation: string };
  engine: { version?: string; via?: string; error?: string };
  targets: { name: string; type?: string }[];
  modules: { name: string; owner: string }[];
  plugins: { project: string[]; enabled: string[]; disabled: string[]; missing: string[] };
}

const STRINGS: Record<Locale, Record<string, string>> = {
  en: {
    loading: "Reading the project…",
    none: "No Unreal project (.uproject) in this workspace.",
    failed: "The project could not be read: {{message}}",
    engine: "Engine",
    noEngine: "Engine not found",
    targets: "Targets",
    modules: "Modules",
    plugins: "Plugins",
    pluginCounts: "{{own}} in project · {{enabled}} enabled",
    missing: "Enabled but not installed: {{names}}",
    project: "Project",
  },
  "zh-CN": {
    loading: "正在读取项目…",
    none: "此工作区中没有 Unreal 项目（.uproject）。",
    failed: "无法读取项目：{{message}}",
    engine: "引擎",
    noEngine: "未找到引擎",
    targets: "目标",
    modules: "模块",
    plugins: "插件",
    pluginCounts: "项目内 {{own}} 个 · 已启用 {{enabled}} 个",
    missing: "已启用但未安装：{{names}}",
    project: "项目",
  },
};

export class UnrealProjectView {
  readonly root: HTMLElement;
  private readonly doc: Document;
  private projects: ProjectEntry[] = [];
  private selected?: string;
  private disposed = false;
  private strings: Record<string, string>;

  constructor(host: HTMLElement, private readonly bridge: FrameBridge, locale?: string) {
    this.doc = host.ownerDocument;
    this.strings = STRINGS[localeOf(locale)];
    this.root = el(this.doc, "main", "ue-project");
    this.root.dataset.testid = "unreal-project";
    host.append(this.root);
  }

  setLocale(locale: string): void {
    this.strings = STRINGS[localeOf(locale)];
    void this.refresh();
  }

  private t(key: string, values?: Record<string, string | number>): string {
    return fill(this.strings[key] ?? key, values);
  }

  private message(text: string, className = "ue-muted"): void {
    this.root.replaceChildren(el(this.doc, "p", className, text));
  }

  async refresh(): Promise<void> {
    if (this.disposed) return;
    if (this.projects.length === 0) this.message(this.t("loading"));
    try {
      const listed = await callService<{ projects: ProjectEntry[] }>(this.bridge, "project.list");
      this.projects = listed.projects;
      if (this.projects.length === 0) { this.message(this.t("none")); return; }
      if (!this.selected || !this.projects.some((p) => p.id === this.selected)) this.selected = this.projects[0].id;
      const summary = await callService<ProjectSummary>(this.bridge, "project.summary", { projectId: this.selected });
      if (!this.disposed) this.render(summary);
    } catch (error) {
      if (!this.disposed) this.message(this.t("failed", { message: error instanceof ServiceError || error instanceof Error ? error.message : String(error) }), "ue-error");
    }
  }

  private row(label: string, value: string | Node, className = ""): HTMLElement {
    const row = el(this.doc, "div", `ue-row ${className}`.trim());
    row.append(el(this.doc, "span", "ue-label", label));
    const cell = el(this.doc, "span", "ue-value");
    cell.append(value);
    row.append(cell);
    return row;
  }

  private render(summary: ProjectSummary): void {
    const children: Node[] = [];
    if (this.projects.length > 1) {
      const select = el(this.doc, "select", "ue-select");
      select.setAttribute("aria-label", this.t("project"));
      for (const project of this.projects) {
        const option = el(this.doc, "option", undefined, project.id);
        option.value = project.id;
        option.selected = project.id === this.selected;
        select.append(option);
      }
      select.addEventListener("change", () => { this.selected = select.value; void this.refresh(); });
      children.push(this.row(this.t("project"), select));
    } else {
      children.push(el(this.doc, "div", "ue-title", summary.project.name));
    }
    const engine = summary.engine.version ? `${summary.engine.version}${summary.engine.via ? ` · ${summary.engine.via}` : ""}` : `${this.t("noEngine")}${summary.engine.error ? `: ${summary.engine.error}` : ""}`;
    children.push(this.row(this.t("engine"), engine, summary.engine.version ? "" : "ue-error"));
    children.push(this.row(this.t("targets"), summary.targets.map((t) => `${t.name}${t.type ? ` (${t.type})` : ""}`).join(", ") || "—"));
    children.push(this.row(this.t("modules"), summary.modules.map((m) => m.name).join(", ") || "—"));
    children.push(this.row(this.t("plugins"), this.t("pluginCounts", { own: summary.plugins.project.length, enabled: summary.plugins.enabled.length })));
    if (summary.plugins.missing.length) children.push(el(this.doc, "p", "ue-error", this.t("missing", { names: summary.plugins.missing.join(", ") })));
    this.root.replaceChildren(...children);
  }

  dispose(): void {
    this.disposed = true;
  }
}
