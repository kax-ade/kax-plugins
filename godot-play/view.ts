import type { CadreBridge } from "@cadre/plugin-frame-runtime";
import type {
  GodotPlayCapabilities, GodotPlayEnvelope, GodotPlayLog, GodotPlayMethod, GodotPlayPoll,
  GodotPlayProject, GodotPlayRun, GodotPlayScene, GodotPlayStatus, GodotPlayValues, GodotPlayViewportRequest,
} from "./contract.js";

type Bridge = Pick<CadreBridge, "connect" | "call" | "dispose">;
const active = (run?: GodotPlayRun) => run?.state === "starting" || run?.state === "running";
const messageOf = (error: unknown) => error instanceof Error ? error.message : String(error);
const stateLabels: Record<GodotPlayRun["state"], string> = {
  starting: "正在启动", running: "运行中", stopped: "已停止", exited: "游戏已退出", failed: "运行失败",
};

/** The frame owns controls only. The trusted desktop host owns the native game surface. */
export class GodotPlayView {
  readonly root: HTMLElement;
  private readonly bridge: Bridge;
  private readonly win: Window & typeof globalThis;
  private readonly projectsSelect: HTMLSelectElement;
  private readonly scenesSelect: HTMLSelectElement;
  private readonly stage: HTMLElement;
  private readonly observer: ResizeObserver;
  private projects: GodotPlayProject[] = [];
  private scenes: GodotPlayScene[] = [];
  private capabilities?: GodotPlayCapabilities;
  private status?: GodotPlayStatus;
  private run?: GodotPlayRun;
  private values?: GodotPlayValues;
  private valuesError?: string;
  private valuesLoading = false;
  private logs: GodotPlayLog[] = [];
  private logCursor = 0;
  private logsTruncated = false;
  private connected = false;
  private disposed = false;
  private refreshing = false;
  private sceneLoading = false;
  private commandBusy = false;
  private polling = false;
  private drainLogs = false;
  private selectionEpoch = 0;
  private runEpoch = 0;
  private pollTimer?: ReturnType<typeof setTimeout>;
  private viewportFrame?: number;
  private lastViewport?: string;
  private sendingViewport = false;
  private viewportRetryAfter = 0;

  constructor(host: HTMLElement, bridge: Bridge) {
    this.bridge = bridge;
    this.win = host.ownerDocument.defaultView!;
    this.root = host.ownerDocument.createElement("main");
    this.root.className = "godot-play";
    this.root.dataset.testid = "godot-play";
    this.root.innerHTML = `
      <header class="play-header"><span class="play-mark" aria-hidden="true">▷</span><div class="play-brand"><strong>Godot Play</strong><span>选择本机项目，运行与试玩</span></div><span class="play-engine" data-testid="godot-engine">正在连接</span></header>
      <div class="play-toolbar">
        <div class="play-actions play-directory"><button type="button" data-action="directory" title="选择本机目录，在对应目录打开 Godot Play；运行中请先停止">选择目录…</button><span class="play-directory-path" aria-label="当前目录"></span></div>
        <label class="play-field">项目<select aria-label="Godot 项目"><option value="">正在查找项目…</option></select></label>
        <label class="play-field">运行场景<select aria-label="运行场景"><option value="">项目主场景</option></select></label>
        <div class="play-actions"><button class="play-start" type="button" data-action="start">▶ 运行</button><button class="play-stop" type="button" data-action="stop">■ 停止</button><button type="button" data-action="restart">↻ 重启</button><button type="button" data-action="refresh" aria-label="刷新项目与 Godot 状态" title="刷新项目与 Godot 状态">⟳</button></div>
      </div>
      <div class="play-error" role="alert" hidden><span></span><button type="button" aria-label="关闭错误提示">×</button></div>
      <section class="play-stage" aria-label="Godot 游戏画面" data-testid="godot-viewport"><div class="play-placeholder"><span class="play-placeholder-symbol" aria-hidden="true">▷</span><strong>准备试玩</strong><p>选择当前工作区中的 Godot 项目，点击运行。</p></div></section>
      <details class="play-values" data-values-panel><summary>游戏数值</summary><div class="play-values-body" data-values-body>选择项目后读取 data/values.json。</div></details>
      <footer class="play-footer"><span class="play-status-dot" aria-hidden="true"></span><span class="play-status" role="status" aria-live="polite">正在连接当前会话…</span><span class="play-local">本机原生运行</span></footer>
      <details class="play-logs"><summary>运行日志 <span class="play-log-count">0</span></summary><p class="play-log-note" hidden>较早的输出已省略，当前显示最近的日志。</p><pre class="play-log-output" tabindex="0" aria-label="Godot 运行日志">游戏输出会显示在这里。</pre></details>`;
    host.append(this.root);
    this.projectsSelect = this.get("[aria-label='Godot 项目']");
    this.scenesSelect = this.get("[aria-label='运行场景']");
    this.stage = this.get(".play-stage");
    this.projectsSelect.addEventListener("change", () => { void this.loadScenes(); });
    this.scenesSelect.addEventListener("change", () => this.render());
    this.get("[data-action=start]").addEventListener("click", () => { void this.startGame(); });
    this.get("[data-action=stop]").addEventListener("click", () => { void this.stopGame(); });
    this.get("[data-action=restart]").addEventListener("click", () => { void this.restartGame(); });
    this.get("[data-action=refresh]").addEventListener("click", () => { void this.refresh(); });
    this.get("[data-action=directory]").addEventListener("click", () => { void this.chooseDirectory(); });
    this.get(".play-error button").addEventListener("click", () => { this.clearError(); });
    this.get(".play-logs").addEventListener("toggle", this.queueViewport);
    this.observer = new this.win.ResizeObserver(this.queueViewport);
    this.observer.observe(this.stage);
    this.win.addEventListener("resize", this.queueViewport);
    this.win.addEventListener("scroll", this.queueViewport, true);
    this.root.ownerDocument.addEventListener("visibilitychange", this.queueViewport);
    this.render();
  }

  private get<T extends HTMLElement = HTMLElement>(selector: string): T {
    return this.root.querySelector<T>(selector)!;
  }

  async start(): Promise<void> {
    try {
      await this.bridge.connect();
      if (this.disposed) return;
      this.connected = true;
      await this.refresh();
      this.schedulePoll();
    } catch (error) { this.showError(error); }
  }

  dispose(): void {
    if (this.disposed) return;
    // The daemon's ten-second lease is the fallback when the frame cannot finish this message.
    if (active(this.run)) void this.bridge.call("run.stop", { runId: this.run!.id }).catch(() => undefined);
    if (this.connected) void this.bridge.call("host.viewport", { viewport: { x: 0, y: 0, width: 0, height: 0, visible: false } }).catch(() => undefined);
    this.disposed = true;
    this.runEpoch += 1;
    this.selectionEpoch += 1;
    clearTimeout(this.pollTimer);
    if (this.viewportFrame !== undefined) this.win.cancelAnimationFrame(this.viewportFrame);
    this.observer.disconnect();
    this.win.removeEventListener("resize", this.queueViewport);
    this.win.removeEventListener("scroll", this.queueViewport, true);
    this.root.ownerDocument.removeEventListener("visibilitychange", this.queueViewport);
    this.bridge.dispose();
  }

  private async rpc<T>(method: GodotPlayMethod, params: Record<string, unknown> = {}): Promise<T> {
    let result = await this.bridge.call(method, params);
    const bytes = (result as { bytes?: unknown } | null)?.bytes;
    if (bytes instanceof ArrayBuffer) result = JSON.parse(new TextDecoder().decode(bytes));
    const envelope = result as GodotPlayEnvelope<T>;
    if (envelope?.ok === false) throw new Error(envelope.error.message);
    if (envelope?.ok !== true) throw new Error("Godot Play 收到了无法识别的响应，请刷新后重试。");
    return envelope.value;
  }

  async refresh(): Promise<void> {
    if (!this.connected || this.disposed || this.refreshing || this.commandBusy || active(this.run)) return;
    this.refreshing = true;
    this.clearError();
    this.render();
    try {
      const [status, projects, capabilities] = await Promise.allSettled([
        this.rpc<GodotPlayStatus>("status"), this.rpc<{ projects: GodotPlayProject[] }>("project.list"),
        this.bridge.call("host.capabilities") as Promise<GodotPlayCapabilities>,
      ]);
      if (this.disposed) return;
      this.status = status.status === "fulfilled" ? status.value : { available: false, error: messageOf(status.reason) };
      this.capabilities = capabilities.status === "fulfilled" ? capabilities.value : { native: false, canWrite: false, reason: messageOf(capabilities.reason) };
      if (projects.status === "rejected") {
        this.projects = [];
        this.projectsSelect.replaceChildren(new this.win.Option(this.capabilities.native ? "项目列表不可用" : "本机桌面端可选择项目", ""));
        throw projects.reason;
      }
      const selected = this.projectsSelect.value;
      this.projects = projects.value.projects;
      this.projectsSelect.replaceChildren(...this.projects.map(project => {
        const option = this.root.ownerDocument.createElement("option");
        option.value = project.id;
        option.textContent = `${project.name}${project.relativePath === "." ? "" : ` · ${project.relativePath}`}`;
        return option;
      }));
      if (!this.projects.length) this.projectsSelect.append(new this.win.Option("未找到 Godot 项目", ""));
      if (this.projects.some(project => project.id === selected)) this.projectsSelect.value = selected;
      await this.loadScenes();
    } catch (error) { this.showError(error); }
    finally { this.refreshing = false; this.render(); }
  }

  private async loadScenes(): Promise<void> {
    const projectId = this.projectsSelect.value;
    const previous = this.scenesSelect.value;
    const epoch = ++this.selectionEpoch;
    this.scenes = [];
    this.sceneLoading = Boolean(projectId);
    this.scenesSelect.replaceChildren(new this.win.Option("项目主场景", ""));
    // Values are a separate read-only file. Start it immediately so a scene
    // discovery error cannot suppress the tuning drawer, and clear the prior
    // project's values before either request can answer.
    void this.loadValues(epoch);
    this.render();
    if (!projectId) return;
    try {
      const result = await this.rpc<{ scenes: GodotPlayScene[] }>("scene.list", { projectId });
      if (this.disposed || epoch !== this.selectionEpoch) return;
      this.scenes = result.scenes;
      for (const scene of this.scenes) this.scenesSelect.append(new this.win.Option(`${scene.path}${scene.isMain ? " · 主场景" : ""}`, scene.path));
      if (this.scenes.some(scene => scene.path === previous)) this.scenesSelect.value = previous;
      else if (!this.project()?.mainScene && this.scenes.length) this.scenesSelect.value = this.scenes[0].path;
    } catch (error) { if (epoch === this.selectionEpoch) this.showError(error); }
    finally { if (epoch === this.selectionEpoch) { this.sceneLoading = false; this.render(); } }
  }

  private async loadValues(epoch = this.selectionEpoch): Promise<void> {
    const projectId = this.projectsSelect.value;
    this.values = undefined;
    this.valuesError = undefined;
    if (!projectId) { this.valuesLoading = false; this.renderValues(); return; }
    this.valuesLoading = true;
    this.renderValues();
    try {
      const values = await this.rpc<GodotPlayValues>("values.read", { projectId });
      if (this.disposed || epoch !== this.selectionEpoch || this.projectsSelect.value !== projectId) return;
      this.values = values;
    } catch (error) {
      if (!this.disposed && epoch === this.selectionEpoch && this.projectsSelect.value === projectId) this.valuesError = messageOf(error);
    } finally {
      if (!this.disposed && epoch === this.selectionEpoch && this.projectsSelect.value === projectId) { this.valuesLoading = false; this.renderValues(); }
    }
  }

  private project(): GodotPlayProject | undefined { return this.projects.find(project => project.id === this.projectsSelect.value); }
  private async chooseDirectory(): Promise<void> {
    if (this.disposed || !this.connected || !this.capabilities?.native || !this.capabilities.canWrite || this.commandBusy || this.refreshing || active(this.run)) return;
    this.commandBusy = true;
    this.clearError();
    this.render();
    try {
      const result = await this.bridge.call("host.chooseDirectory", {}, { timeoutMs: 620_000 }) as GodotPlayEnvelope;
      if (!result?.ok) throw new Error(result?.error?.message ?? "无法选择目录，请重试。");
    } catch (error) { this.showError(error); }
    finally { this.commandBusy = false; this.render(); }
  }

  private canStart(): boolean {
    return Boolean(this.connected && this.capabilities?.native && this.capabilities.canWrite && this.status?.available
      && this.project() && (this.project()!.mainScene || this.scenesSelect.value) && !this.sceneLoading && !this.refreshing && !this.commandBusy);
  }

  async startGame(): Promise<void> {
    if (!this.canStart() || active(this.run) || this.disposed) return;
    this.commandBusy = true;
    const epoch = ++this.runEpoch;
    this.clearError();
    this.render();
    try { await this.launch(epoch); }
    catch (error) { this.showError(error); }
    finally { this.commandBusy = false; this.render(); }
  }

  private async launch(epoch: number): Promise<void> {
    const scenePath = this.scenesSelect.value;
    const response = await this.rpc<{ run: GodotPlayRun }>("run.start", { projectId: this.projectsSelect.value, ...(scenePath ? { scenePath } : {}) });
    if (this.disposed || epoch !== this.runEpoch) return;
    this.run = response.run;
    this.logs = [];
    this.logCursor = 0;
    this.logsTruncated = false;
    this.drainLogs = true;
    this.lastViewport = undefined;
    this.renderLogs();
    this.render();
    void this.poll();
  }

  async stopGame(): Promise<void> {
    if (!active(this.run) || this.commandBusy || this.disposed) return;
    this.commandBusy = true;
    const epoch = ++this.runEpoch;
    const runId = this.run!.id;
    this.clearError();
    this.render();
    try {
      const response = await this.rpc<{ run: GodotPlayRun }>("run.stop", { runId });
      if (this.disposed || epoch !== this.runEpoch) return;
      this.run = response.run;
      this.drainLogs = true;
      void this.poll();
    } catch (error) { this.showError(error); }
    finally { this.commandBusy = false; this.render(); }
  }

  async restartGame(): Promise<void> {
    if (!this.run || !this.canStart() || this.disposed) return;
    this.commandBusy = true;
    const epoch = ++this.runEpoch;
    this.clearError();
    this.render();
    try {
      if (active(this.run)) {
        const response = await this.rpc<{ run: GodotPlayRun }>("run.stop", { runId: this.run.id });
        if (this.disposed || epoch !== this.runEpoch) return;
        this.run = response.run;
        if (active(this.run)) throw new Error("游戏仍在停止中，停止完成后可重新运行。");
        this.render();
      }
      await this.launch(epoch);
    } catch (error) { this.showError(error); }
    finally { this.commandBusy = false; this.render(); }
  }

  /** Polling also renews the run lease. A late poll cannot overwrite a newer stop or restart. */
  async poll(): Promise<void> {
    if (this.disposed || this.polling || !this.run) return;
    this.polling = true;
    const runId = this.run.id;
    const epoch = this.runEpoch;
    try {
      const result = await this.rpc<GodotPlayPoll>("run.poll", { runId, cursor: this.logCursor });
      if (this.disposed || epoch !== this.runEpoch || this.run?.id !== runId) return;
      if (result.run.id !== runId) throw new Error("运行状态与当前游戏不匹配，请重新打开 Godot Play。");
      this.run = result.run;
      this.logs.push(...result.logs.filter(log => log.cursor > this.logCursor));
      this.logCursor = result.cursor;
      this.logsTruncated ||= result.truncated === true;
      this.drainLogs = result.logs.length > 0;
      if (this.logs.length > 5_000) { this.logs = this.logs.slice(-5_000); this.logsTruncated = true; }
      // Bound the browser text even if a project writes a few unusually long log lines.
      let bytes = 0;
      for (let index = this.logs.length - 1; index >= 0; index -= 1) {
        bytes += this.logs[index].text.length;
        if (bytes > 512 * 1024) { this.logs = this.logs.slice(index + 1); this.logsTruncated = true; break; }
      }
      this.renderLogs();
      if (this.run.error) this.showError(this.run.error);
      this.render();
    } catch (error) { if (epoch === this.runEpoch) this.showError(error); }
    finally { this.polling = false; }
  }

  private schedulePoll(): void {
    if (this.disposed) return;
    this.pollTimer = setTimeout(() => {
      void (async () => {
        if (active(this.run) || this.drainLogs) await this.poll();
        this.queueViewport();
        this.schedulePoll();
      })();
    }, 2_000);
  }

  private renderLogs(): void {
    const output = this.get(".play-log-output");
    const atBottom = output.scrollHeight - output.scrollTop - output.clientHeight < 30;
    output.textContent = this.logs.length ? this.logs.map(log => `${log.stream === "stderr" ? "[stderr] " : ""}${log.text}`).join("\n") : "游戏输出会显示在这里。";
    this.get(".play-log-count").textContent = String(this.logs.length);
    this.get(".play-log-note").hidden = !this.logsTruncated;
    if (atBottom) output.scrollTop = output.scrollHeight;
  }

  private renderValues(): void {
    const body = this.get<HTMLElement>("[data-values-body]");
    body.replaceChildren();
    if (this.valuesLoading) { body.textContent = "正在读取游戏数值…"; return; }
    if (this.valuesError) { body.textContent = `数值读取不可用：${this.valuesError}`; return; }
    if (!this.values?.file) { body.textContent = "项目没有 data/values.json 或 public/data/values.json。"; return; }
    if (this.values.problem) { body.textContent = `无法读取 ${this.values.file}：${this.values.problem}`; return; }
    if (!this.values.groups.length) { body.textContent = `${this.values.file} 中没有可显示的数值。`; return; }
    for (const group of this.values.groups) {
      const section = this.root.ownerDocument.createElement("section"); section.dataset.valuesGroup = group.id;
      const heading = this.root.ownerDocument.createElement("h3"); heading.textContent = group.name || group.id; section.append(heading);
      for (const value of group.values) {
        const row = this.root.ownerDocument.createElement("div"); row.className = "play-value-row"; row.dataset.valuePath = value.path;
        const name = this.root.ownerDocument.createElement("span"); name.textContent = value.name || value.key;
        const val = this.root.ownerDocument.createElement("code"); val.textContent = typeof value.value === "string" ? value.value : JSON.stringify(value.value);
        row.append(name, val);
        if (value.unit) { const unit = this.root.ownerDocument.createElement("small"); unit.textContent = value.unit; row.append(unit); }
        if (value.when === "restart") {
          const when = this.root.ownerDocument.createElement("small");
          when.dataset.valueWhen = "restart";
          when.textContent = "重启生效";
          row.append(when);
        }
        section.append(row);
      }
      body.append(section);
    }
  }

  private render(): void {
    if (this.disposed) return;
    const running = active(this.run);
    const busy = this.commandBusy || this.refreshing;
    this.projectsSelect.disabled = Boolean(running || busy || !this.projects.length);
    this.scenesSelect.disabled = Boolean(running || busy || this.sceneLoading || !this.project());
    this.get<HTMLButtonElement>("[data-action=start]").disabled = !this.canStart() || running;
    this.get<HTMLButtonElement>("[data-action=stop]").disabled = !running || this.commandBusy;
    this.get<HTMLButtonElement>("[data-action=restart]").disabled = !this.run || !this.canStart();
    this.get<HTMLButtonElement>("[data-action=refresh]").disabled = busy || running;
    this.get<HTMLButtonElement>("[data-action=directory]").disabled = busy || running || !this.capabilities?.native || !this.capabilities.canWrite;
    const directory = this.get(".play-directory-path");
    directory.textContent = this.capabilities?.workspacePath ?? "";
    directory.title = this.capabilities?.workspacePath ?? "";
    this.root.dataset.state = this.run?.state ?? "idle";
    this.get(".play-engine").textContent = this.status?.available ? `Godot ${this.status.version ?? "4"}` : this.connected ? "Godot 未就绪" : "正在连接";
    let title = this.project()?.name ?? "准备试玩";
    let detail = "选择运行场景后点击运行。游戏画面会直接显示在这里。";
    let label = "就绪 · 点击游戏画面即可使用键盘和鼠标";
    if (!this.connected) { title = "正在连接"; detail = "正在连接当前工作区…"; label = detail; }
    else if (!this.capabilities?.native) { title = "需要本机桌面端"; detail = this.capabilities?.reason ?? "请在同一台 Mac 的 Cadre 桌面端打开 Godot Play。"; label = detail; }
    else if (!this.capabilities.canWrite) { title = "当前会话为只读"; detail = this.capabilities.reason ?? "运行游戏需要当前工作区的写入权限。"; label = detail; }
    else if (!this.status?.available) { title = "Godot 尚未就绪"; detail = this.status?.error ?? "安装 Godot 4.7 官方编辑器，或在插件设置中填写可执行文件路径后刷新。"; label = detail; }
    else if (!this.projects.length) { title = "未找到 Godot 项目"; detail = "点击“选择目录”，打开含 project.godot 的项目目录。"; label = detail; }
    else if (this.sceneLoading) { title = "正在读取场景"; detail = "请稍候…"; label = title; }
    else if (!this.project()?.mainScene && !this.scenesSelect.value) { title = "请选择运行场景"; detail = "此项目未设置主场景，请从列表选择一个场景。"; label = title; }
    if (this.run) {
      label = `${stateLabels[this.run.state]}${this.run.exitCode !== undefined ? ` · 退出码 ${this.run.exitCode}` : ""}`;
      if (this.run.state === "starting") { title = "正在启动游戏"; detail = "首次启动需要导入项目资源，进度与错误会显示在日志中。"; }
      if (this.run.state === "running") { title = "游戏运行中"; detail = "点击游戏画面开始操作；使用上方工具栏停止或重启。"; }
      if (!running) { title = stateLabels[this.run.state]; detail = this.run.error ?? "点击运行可再次试玩，运行日志保留在下方。"; }
    }
    this.get(".play-placeholder strong").textContent = title;
    this.get(".play-placeholder p").textContent = detail;
    this.get(".play-status").textContent = label;
    this.get(".play-status").title = label;
    this.queueViewport();
  }

  private clearError(): void { this.get(".play-error").hidden = true; this.queueViewport(); }
  private showError(error: unknown): void {
    if (this.disposed) return;
    this.get(".play-error span").textContent = messageOf(error);
    this.get(".play-error").hidden = false;
    this.queueViewport();
  }

  private queueViewport = (): void => {
    if (!this.connected || this.disposed || this.viewportFrame !== undefined) return;
    this.viewportFrame = this.win.requestAnimationFrame(() => {
      this.viewportFrame = undefined;
      void this.sendViewport();
    });
  };

  private async sendViewport(): Promise<void> {
    if (this.disposed || this.sendingViewport || Date.now() < this.viewportRetryAfter) return;
    const box = this.stage.getBoundingClientRect();
    const request: GodotPlayViewportRequest = {
      ...(active(this.run) ? { runId: this.run!.id } : {}),
      viewport: { x: box.x, y: box.y, width: box.width, height: box.height,
        visible: Boolean(active(this.run) && box.width > 0 && box.height > 0 && this.root.ownerDocument.visibilityState !== "hidden") },
    };
    const key = JSON.stringify(request);
    if (key === this.lastViewport) return;
    this.sendingViewport = true;
    try { await this.bridge.call("host.viewport", request); this.lastViewport = key; }
    catch (error) {
      this.lastViewport = undefined;
      this.viewportRetryAfter = Date.now() + 2_000;
      if (active(this.run)) this.showError(error);
    } finally { this.sendingViewport = false; this.queueViewport(); }
  }
}
