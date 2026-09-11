import type { CloudGame, Reply, State } from "./types.js";

type Bridge = { connect(): Promise<void>; call(method: string, params?: unknown): Promise<unknown>; dispose(): void };
const phases: Record<string, string> = { idle: "准备同步", snapshot: "准备源码", downloading: "下载云端修改", merging: "合并源码", conflicts: "等待解决冲突", building: "构建试玩", capturing: "截取实机画面", binding: "创建私有游戏", uploading: "上传文件", finalizing: "登记版本", applying: "写回本地", ready: "同步完成", interrupted: "需要处理", cancelled: "已取消" };
const environments = [["https://zero-staging.alayalab.ai", "Staging"], ["https://zero.alayalab.ai", "Prod"], ["http://127.0.0.1:8082", "本地测试"]];
export class SyncView {
  private environment?: string;
  private environmentRequest = 0;
  private environmentReady = true;
  private pendingActions = 0;
  private timer?: ReturnType<typeof setTimeout>;
  private authTimer?: ReturnType<typeof setTimeout>;
  private clockTimer?: ReturnType<typeof setInterval>;
  private state?: State;
  private disposed = false;
  private sidebarCleanup?: () => void;
  private active = false;
  private connected = false;
  private sourcePush = false;
  private delivery: boolean;
  private accountKey?: string;
  private statusRequest = 0;
  private appliedStatusRequest = 0;
  private changesPending = false;
  private pollError = "";
  private uploadBlocker: Reply["uploadBlocker"];
  private project = ".";
  private localPath?: string;
  private selecting = false;
  private directory = ".";
  private directoryRequest = 0;
  private directoryPurpose: "project" | "parent" = "project";
  private cloudRequest = 0;
  private games: CloudGame[] = [];
  private cloudIdentity?: { server: string; accountId: string };
  private root: HTMLElement;
  private bridge: Bridge;
  constructor(root: HTMLElement, bridge: Bridge, delivery = false) { this.root = root; this.bridge = bridge; this.delivery = delivery; }
  private el<T extends HTMLElement>(id: string): T { return this.root.querySelector(`#${id}`)!; }
  private notice(message: string) { this.el("notice").textContent = message; }
  private confirmOverwrite(direction: "upload" | "pull") {
    const message = direction === "upload"
      ? "本地完整源码将覆盖云端源码，云端新增或修改的受管理文件会被删除。确定继续吗？"
      : "云端完整源码将覆盖本地受管理文件，本地新增或修改的受管理文件会被删除。确定继续吗？";
    const confirm = (globalThis as { confirm?: (message: string) => boolean }).confirm;
    return typeof confirm === "function" ? confirm(message) : true;
  }
  private async call(method: string, params: Record<string, unknown> = {}): Promise<Reply> {
    if (!this.environmentReady && !["status", "task.poll", "help.lobby", "open.help"].includes(method)) throw new Error("请先切回可用环境，或更新 Gear Cadre 后重试。");
    const project = params.project ?? this.project;
    const environmentRequest = this.environmentRequest;
    const statusRequest = method === "status" ? ++this.statusRequest : 0;
    const response = await this.bridge.call(method, { project, ...params, ...(this.environment ? { environment: this.environment } : {}) });
    if (this.disposed || environmentRequest !== this.environmentRequest) throw new Error("环境已切换，已忽略旧响应。");
    const binary = response as { encoding?: string; bytes?: ArrayBuffer };
    const envelope = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer
      ? JSON.parse(new TextDecoder().decode(binary.bytes)) : response) as { ok: boolean; value?: Reply; error?: { message: string } };
    if (!envelope.ok) {
      const message = envelope.error?.message ?? "插件请求失败";
      if (method === "project.inspect" && !this.disposed && project === this.project) {
        this.el("file-summary").textContent = message; this.el("files").replaceChildren();
      }
      throw new Error(message);
    }
    const result = envelope.value ?? {};
    if (!this.environment && (result.server || result.state?.server)) {
      this.environment = result.server ?? result.state!.server;
      this.account({ ...result, server: this.environment });
    }
    if (this.environment && (result.server && result.server !== this.environment || result.state && result.state.server !== this.environment)) throw new Error("账号或环境已变化：服务返回了其他环境的数据，请更新 Gear Cadre 后重试。");
    if (!this.environmentReady && method === "task.poll") {
      if (result.environmentSelection !== true || !result.state) throw new Error("当前 Gear Cadre 尚不支持面板环境切换，请更新后重试。");
      this.environmentReady = true;
    }
    if (statusRequest > this.appliedStatusRequest && !this.disposed) {
      this.appliedStatusRequest = statusRequest;
      const accountKey = JSON.stringify([result.server, result.connected ? result.accountId : null]);
      this.connected = result.connected === true; this.sourcePush = result.sourcePush === true; this.account(result);
      this.accountKey = accountKey;
    }
    if (project === this.project && result.state && result.path) this.localPath = result.path;
    if (!this.disposed && !this.selecting && project === this.project && result.state) this.render(result.state, result.active ?? this.active);
    return result;
  }
  private async action(run: () => Promise<unknown>) {
    const request = this.environmentRequest;
    ++this.pendingActions; this.environmentControls();
    try { this.notice(""); await run(); } catch (error) { if (!this.disposed && request === this.environmentRequest) this.notice(error instanceof Error ? error.message : String(error)); }
    finally { --this.pendingActions; if (!this.disposed) this.environmentControls(); }
  }
  async start() {
    this.root.innerHTML = `<div class="app-shell">
      <aside class="sidebar"><div class="brand"><span class="brand-mark">G</span><div><strong>Gear Zero</strong><small>${this.delivery ? "Help · 接单助手" : "Sync · 代码同步"}</small></div><button class="icon-button sidebar-close" id="menu-close" aria-label="关闭菜单">×</button></div>
        <nav class="side-nav" aria-label="插件导航"><p class="nav-label">工作空间</p><button class="nav-item active" id="nav-sync">↔ <span>${this.delivery ? "交付与回传" : "源码同步"}</span></button><button class="nav-item" id="nav-settings" hidden>⚙ <span>项目设置</span></button>${this.delivery ? '<button class="nav-item" id="back-lobby">↖ <span>返回接单大厅</span></button>' : ''}</nav>
        <div class="side-project"><span class="project-icon">⌘</span><div><small>当前项目</small><strong id="side-project-name">选择项目目录</strong></div></div><div class="side-footer"><span class="status-dot"></span><span id="environment">正在连接…</span></div></aside>
      <button class="sidebar-scrim" id="menu-scrim" aria-label="关闭菜单" hidden></button>
      <main class="main-panel"><header class="topbar"><div class="topbar-title"><button class="icon-button menu-button" id="menu-open" aria-label="打开菜单">☰</button><span id="current-path">.</span><strong id="breadcrumb">${this.delivery ? "交付与回传" : "源码同步"}</strong></div><div class="account-actions"><select id="environment-select" aria-label="同步环境" disabled>${environments.map(([url,label]) => `<option value="${url}">${label}</option>`).join("")}</select><span id="account">尚未连接账号</span><button id="connect">连接账号</button><button id="logout" class="quiet">退出</button></div></header>
      <div class="content-wrap"><div class="page-heading"><div><p class="eyebrow">${this.delivery ? "PROJECT DELIVERY" : "SOURCE SYNC"}</p><h1 id="page-title">${this.delivery ? "交付与回传" : "源码同步"}</h1><p id="page-description">${this.delivery ? "完成本地修改，回传源码与私有试玩。" : "让本地代码与 Gear Zero 保持同步。"}</p></div>${this.delivery ? '<button id="cloud-open" hidden></button>' : '<button id="cloud-open" aria-expanded="false" aria-controls="cloud-picker">↓ 从 Gear Zero 下载</button>'}</div>
      <p id="device-code" role="status"></p><button id="environment-retry" hidden>重试连接</button><p id="notice" role="alert" aria-live="polite"></p><p id="upload-blocker" role="status" hidden></p>
      <div>      <div id="cloud-picker" class="directory-picker" hidden>
        <h2><span>选择云端游戏</span></h2><p class="muted">下载有编辑权限的游戏源码，在本地继续开发。</p>
        <div class="row"><label>搜索游戏<input id="cloud-search" type="search" placeholder="输入游戏名称" /></label><button id="cloud-refresh">刷新列表</button></div>
        <p id="cloud-status" class="muted" role="status"></p><label>云端游戏<select id="cloud-games" size="5" aria-label="云端游戏"></select></label>
        <p id="cloud-detail" class="muted"></p>
        <div class="row"><label>下载到工作区内的父目录<input id="cloud-parent" value="." /></label><button id="cloud-browse">选择父目录…</button></div>
        <label>新目录名称<input id="cloud-name" maxlength="100" /></label>
        <div class="toolbar"><button id="cloud-download" class="primary" disabled>下载并关联</button><button id="cloud-close" class="quiet">收起</button></div>
      </div>
</div>
      <section id="help-migration" hidden><h2>此项目属于接单协助</h2><p>在接单助手中继续回传源码与试玩。</p><button id="open-help" class="primary">打开接单交付面板</button></section>
      <div data-page="sync"><section class="binding" aria-label="当前项目的云端关联"><div class="section-heading"><span class="section-icon">☁</span><div><h2>当前项目</h2><p>本地目录与云端项目的关联</p></div><span id="binding-status" class="pill" role="status">正在读取…</span></div><div class="binding-heading"><div><h3 id="binding-name" hidden></h3><p id="binding-detail" class="muted"></p></div><button id="room">打开云端游戏 ↗</button></div></section>
      <section id="configuration"><div class="section-heading"><span class="section-icon">⌘</span><div><h2>项目与上传清单</h2><p>在此页面选择目录、检查文件并确认同步方式。</p></div></div><div class="row"><label>项目目录<input id="project" value="." /></label><button id="browse" aria-expanded="false" aria-controls="directory-picker">浏览目录</button><button id="inspect">检查项目</button></div><div class="row"><label>同步方式<select id="project-mode"><option value="create">创建新的 Gear Zero 项目</option><option value="existing">关联已有 Gear Zero 项目</option></select></label><label id="existing-game-wrap" hidden>已有项目<select id="existing-game" aria-label="已有 Gear Zero 项目"></select></label></div><label>项目名称<input id="title" maxlength="40" /></label>${this.delivery ? '<div class="grid"><label>构建方式<select id="kind"><option value="godot">Godot Web</option><option value="npm">npm / Vite</option><option value="pnpm">pnpm / Vite</option><option value="static">静态 HTML</option></select></label><label>试玩产物目录<input id="output" value="dist" /></label></div>' : '<div class="build-summary"><span>项目类型</span><strong id="kind-label">等待识别</strong><span class="pill">自动识别</span></div>'}<p id="upload-hint" class="muted" role="status">请先检查项目并确认上传清单。</p><section class="compact-section"><details><summary id="file-summary">检查项目后查看源码清单</summary><ul id="files"></ul></details><p id="excluded" class="muted"></p><details><summary>项目排除规则</summary><pre id="ignore-rules">项目尚未配置 .gitignore。</pre></details><button id="excluded-stats" class="quiet" hidden>统计排除文件体积</button><p id="excluded-size" class="muted" role="status"></p><p class="muted">源码不含 Git 历史、依赖缓存和凭据文件。</p></section><div class="save-bar"><span>确认项目与源码清单后保存设置。</span><button id="configure" class="primary">确认清单并保存</button></div><button id="unbind" class="quiet" ${this.delivery ? 'hidden' : ''}>解除本地绑定</button></section>
      <section id="sync-operations"><div class="section-heading"><span class="section-icon">↔</span><div><h2>${this.delivery ? "交付进度" : "源码同步"}</h2><p>${this.delivery ? "回传成功后，回到大厅填写说明并归还。" : "上传完整源码覆盖云端，或用云端版本覆盖本地。"}</p></div></div><div class="toolbar"><button id="upload" class="primary">${this.delivery ? "回传源码与试玩" : "上传（本地覆盖云端）"}</button><button id="pull">拉取（云端覆盖本地）</button><button id="resume">继续 / 重试</button><button id="cancel" class="quiet">取消任务</button></div>
      <div class="status"><span id="phase" role="status">准备同步</span><span id="version" class="muted"></span></div><div id="progress-card" hidden><ol class="sync-steps" aria-label="同步阶段">${["上传文件","云端校验","保存源码","登记结果","完成同步"].map(label => `<li>${label}</li>`).join("")}</ol><p id="upload-summary"></p><p id="progress-detail"></p><progress id="sync-progress" aria-label="当前阶段进度"></progress><p id="progress-timing" class="muted"></p><p id="progress-hint" class="muted"></p></div>
      <button id="open-result" hidden>打开云端游戏</button><p id="changes" class="muted"></p><p id="connection-error" role="status"></p><p id="task-error" role="alert"></p><div id="conflicts"></div>
      <div id="scope-review" class="directory-picker" hidden role="region" aria-label="确认源码同步范围">
        <h3>确认源码同步范围</h3><p>排除文件保留在本地，不参与上传、拉取和冲突检测。云端历史版本保留。</p>
        <pre id="scope-rules"></pre><p id="scope-summary"></p>
        <details><summary>查看退出与重新纳入同步的文件</summary><pre id="scope-paths"></pre></details>
        <div id="scope-conflict" hidden><p id="scope-edit-hint"></p><label>规则文件<select id="scope-file"></select></label><pre id="scope-diff"></pre><textarea id="scope-editor" aria-label="编辑源码排除规则" maxlength="16384"></textarea><div class="toolbar"><button id="scope-local">使用本地规则</button><button id="scope-cloud">使用云端规则</button><button id="scope-manual">检查编辑后的规则</button></div></div>
        <button id="scope-confirm" class="primary">确认范围并继续</button>
      </div>
      <details id="task-log"><summary>任务日志</summary><pre id="log"></pre></details><div class="toolbar"><button id="recover" hidden>恢复中断的本地写回</button><button id="diagnostics" class="quiet" hidden>查看诊断信息</button></div><pre id="diagnostic-info" tabindex="0" hidden></pre></section></div>
      <div data-page="settings" hidden>
      <div id="directory-picker" class="directory-picker" hidden role="group" aria-label="选择项目目录">
        <div class="toolbar"><button id="directory-root" class="quiet">工作区根目录</button><button id="directory-up" class="quiet">上一级</button></div>
        <p id="directory-path"></p><p id="directory-status" class="muted" role="status"></p><div id="directory-list"></div>
        <div class="toolbar"><button id="directory-select" class="primary" disabled>选择此目录</button><button id="directory-cancel" class="quiet">取消</button></div>
      </div>
      </div>
      <footer>Gear Zero ${this.delivery ? "Help" : "Sync"} · macOS 本机</footer></div></main></div>`;
    const on = (id: string, run: () => Promise<unknown>) => { const el = this.root.querySelector<HTMLElement>(`#${id}`); if (el) el.onclick = () => { void this.action(run); }; };
    on("nav-sync", async () => this.showPage("sync")); on("nav-settings", async () => this.showPage("sync"));
    this.sidebarCleanup = bindSidebar(this.root);
    on("open-help", () => this.call("open.help")); on("back-lobby", () => this.call("help.lobby"));
    this.el("cloud-picker").after(this.el("directory-picker"));
    this.el<HTMLSelectElement>("environment-select").onchange = () => { void this.switchEnvironment(); };
    this.el("environment-retry").onclick = () => { void this.switchEnvironment(); };
    on("connect", async () => { this.clearGames("连接后刷新游戏列表。"); const result = await this.call("auth.start"); this.el("device-code").textContent = `在浏览器输入设备码：${result.userCode}`; this.pollAuth(); });
    on("logout", async () => { this.clearGames("请先连接 Gear Zero。"); await this.call("auth.logout"); this.connected = false; this.sourcePush = false; if (this.state) this.render(this.state, this.active); this.el("account").textContent = "尚未连接账号"; });
    on("cloud-open", async () => { this.el("cloud-picker").hidden = false; this.el("cloud-open").setAttribute("aria-expanded", "true"); await this.loadGames(); });
    on("cloud-close", async () => { this.clearGames(""); this.el("cloud-picker").hidden = true; this.el("cloud-open").setAttribute("aria-expanded", "false"); });
    on("cloud-refresh", () => this.loadGames());
    on("cloud-browse", async () => { this.directoryPurpose = "parent"; await this.browse(this.el<HTMLInputElement>("cloud-parent").value.trim() || "."); });
    on("cloud-download", () => this.download());
    this.el<HTMLInputElement>("cloud-search").oninput = () => this.renderGames();
    this.el<HTMLSelectElement>("cloud-games").onchange = () => this.selectGame();
    this.el<HTMLSelectElement>("project-mode").onchange = () => {
      const existing = this.el<HTMLSelectElement>("project-mode").value === "existing";
      this.el("existing-game-wrap").hidden = !existing;
      if (existing && !this.games.length) void this.loadGames();
    };
    on("inspect", () => this.inspect(this.el<HTMLInputElement>("project").value.trim() || "."));
    on("browse", async () => { this.directoryPurpose = "project"; await this.browse(this.project); });
    on("directory-root", () => this.browse("."));
    on("directory-up", () => this.browse(this.directory.split("/").slice(0, -1).join("/") || "."));
    on("directory-select", async () => { if (this.directoryPurpose === "parent") { this.el<HTMLInputElement>("cloud-parent").value = this.directory; this.closeBrowser(); } else await this.inspect(this.directory); });
    on("directory-cancel", async () => this.closeBrowser());
    on("configure", async () => {
      const result = await this.call("project.configure", { title: this.el<HTMLInputElement>("title").value,
        ...(this.delivery ? { build: { kind: this.el<HTMLSelectElement>("kind").value, outputDir: this.el<HTMLInputElement>("output").value } } : {}) });
      this.files(result); this.notice("清单已确认，可以开始同步。");
      if (this.el<HTMLSelectElement>("project-mode").value === "existing" && !this.state?.binding) {
        const gameId = this.el<HTMLSelectElement>("existing-game").value;
        if (!gameId) throw new Error("请选择要关联的 Gear Zero 项目。");
        await this.call("project.bind", { gameId });
      }
    });
    for (const [id, action] of [["upload", this.delivery ? "upload" : "push"], ["pull", "pull"], ["resume", "resume"]]) on(id, async () => {
      this.showPage("sync");
      if (action === "push" || action === "upload") {
        if (!this.confirmOverwrite("upload")) return;
      } else if (action === "pull" && !this.confirmOverwrite("pull")) return;
      const mode = this.el<HTMLSelectElement>("project-mode").value;
      const existingGameId = this.el<HTMLSelectElement>("existing-game").value;
      await this.call("task.start", {
        action,
        mode,
        ...(mode === "existing" ? { gameId: existingGameId || this.state?.binding?.gameId } : {}),
        overwriteDirection: action === "pull" ? "cloud_to_local" : "local_to_cloud",
        replaceSource: true,
      }); this.active = true; if (this.state) this.render(this.state, true); this.poll();
    });
    on("cancel", async () => { await this.call("task.cancel"); this.active = false; });
    on("excluded-stats", async () => {
      this.el("excluded-size").textContent = "正在统计…";
      const result = await this.call("project.excludedStats");
      this.el("excluded-size").textContent = `${result.truncated ? "至少 " : ""}${result.excludedFiles} 个文件 · ${(Number(result.bytes) / 1048576).toFixed(2)} MiB（保留在本地）`;
    });
    for (const choice of ["local", "cloud", "manual"]) on(`scope-${choice}`, () => this.call("scope.confirm", { revision: this.state?.scope?.revision, path: this.el<HTMLSelectElement>("scope-file").value, choice, ...(choice === "manual" ? { content: this.el<HTMLTextAreaElement>("scope-editor").value } : {}) }));
    this.el<HTMLSelectElement>("scope-file").onchange = () => this.renderRuleConflict();
    on("scope-confirm", async () => {
      await this.call("scope.confirm", { revision: this.state?.scope?.revision });
      await this.call("task.start", { action: "resume" }); this.poll();
    });
    on("room", () => this.call("open.room"));
    on("open-result", () => this.call("open.room"));
    on("diagnostics", async () => {
      const s = this.state;
      this.el("diagnostic-info").hidden = false;
      this.el("diagnostic-info").textContent = JSON.stringify({ project: this.project, server: s?.server,
        operation: s?.operation, serverJob: s?.serverJob, phase: s?.phase, serverStatus: s?.serverStatus,
        progress: s?.progress, lastCheckedAt: s?.lastCheckedAt, connectionError: s?.connectionError,
        localApplyStatus: s?.localApplyStatus, sourceRequest: s?.sourceRequest }, null, 2);
      this.el("diagnostic-info").focus();
    });
    on("recover", () => this.call("recover"));
    on("unbind", async () => { await this.call("project.unbind"); this.notice("本地绑定已解除，云端游戏保留。"); });
    await this.bridge.connect();
    await this.action(async () => {
      const status = await this.call("status");
      if (typeof status.selectedProject === "string") {
        this.project = status.selectedProject;
        this.el<HTMLInputElement>("project").value = this.project;
      }
      this.environment = status.server;
      this.account(status);
      const task = await this.call("task.poll");
      if (!task.active && !(task.state?.binding?.helpRequestId && !this.delivery)) this.files(await this.call("project.inspect"));
    });
    if (this.disposed) return;
    this.clockTimer = setInterval(() => this.renderProgress(), 1000);
    this.poll();
  }
  private environmentControls() {
    const busy = this.active || this.selecting || this.pendingActions > 0;
    this.el<HTMLSelectElement>("environment-select").disabled = busy;
    this.el<HTMLButtonElement>("environment-retry").hidden = this.environmentReady;
    this.el<HTMLButtonElement>("environment-retry").disabled = busy;
  }
  private account(status: Reply) {
    if (typeof status.connected === "boolean") { this.connected = status.connected; this.sourcePush = status.sourcePush === true; }
    const select = this.el<HTMLSelectElement>("environment-select");
    if (status.server && ![...select.options].some(o => o.value === status.server)) { const option = this.root.ownerDocument.createElement("option"); option.value = status.server; option.textContent = "PR Preview"; select.append(option); }
    this.el("environment").textContent = String(status.server);
    this.el<HTMLSelectElement>("environment-select").value = status.server ?? "";
    this.el("account").textContent = status.connected ? `已连接：${status.name ?? "Gear Zero"}` : "尚未连接账号";
  }
  private async switchEnvironment(environment = this.el<HTMLSelectElement>("environment-select").value, project = this.project, restoreFocus = true) {
    const select = this.el<HTMLSelectElement>("environment-select");
    if (select.disabled || this.environmentReady && environment === this.environment && project === this.project) { select.value = this.environment ?? ""; return; }
    this.environment = environment; this.environmentReady = false; ++this.environmentRequest;
    this.uploadBlocker = undefined;
    this.project = project; this.localPath = undefined; this.el<HTMLInputElement>("project").value = project;
    clearTimeout(this.timer); clearTimeout(this.authTimer);
    this.clearGames("环境已切换，请刷新游戏列表。");
    if (!this.el("directory-picker").hidden) this.closeBrowser();
    this.selecting = true; this.changesPending = false; this.pollError = "";
    this.account({ server: this.environment });
    this.el("device-code").textContent = "";
    this.el("diagnostic-info").hidden = true;
    this.el("diagnostic-info").textContent = "";
    this.el("files").replaceChildren(); this.el("changes").textContent = "";
    this.el("file-summary").textContent = "检查项目后查看源码清单";
    this.render({ projectId: "", title: "", server: this.environment, configured: false,
      build: { kind: "static", outputDir: "." }, phase: "idle", log: [], conflicts: [] }, false, true);
    await this.action(async () => {
      this.account(await this.call("status"));
      const task = await this.call("task.poll");
      if (!task.state) throw new Error("无法读取环境状态，请重试。");
      this.render(task.state, task.active ?? false, true);
      if (!task.active && !(task.state?.binding?.helpRequestId && !this.delivery)) {
        this.changesPending = true;
        const inspected = await this.call("project.inspect");
        if (inspected.state) this.render(inspected.state, inspected.active ?? false, true);
        this.files(inspected);
        this.changesPending = false;
      }
    });
    this.selecting = false;
    if (!this.disposed) { if (this.state) this.render(this.state, this.active); if (restoreFocus) select.focus(); if (this.environmentReady) this.poll(); }
  }
  private showPage(page: "sync" | "settings") {
    if (!this.delivery) this.el("cloud-open").hidden = page === "settings";
    this.root.querySelectorAll<HTMLElement>("[data-page]").forEach(el => { el.hidden = el.dataset.page !== page; });
    for (const name of ["sync", "settings"]) this.el(`nav-${name}`).classList.toggle("active", name === page);
    const title = page === "settings" ? "项目设置" : this.delivery ? "交付与回传" : "源码同步";
    this.el("page-title").textContent = title; this.el("breadcrumb").textContent = title;
    this.el("page-description").textContent = page === "settings" ? "管理项目来源与同步设置。" : this.delivery ? "完成本地修改，回传源码与私有试玩。" : "让本地代码与 Gear Zero 保持同步。";
    const main = this.root.querySelector<HTMLElement>("main")!;
    if (main.inert) { main.inert = false; this.el("menu-open").focus(); }
    this.root.querySelector(".sidebar")!.classList.remove("sidebar-open"); this.el("menu-scrim").hidden = true; this.el("menu-open").setAttribute("aria-expanded", "false");
  }
  private clearGames(message: string) {
    ++this.cloudRequest;
    this.games = []; this.cloudIdentity = undefined;
    this.el("cloud-games").replaceChildren(); this.el("cloud-detail").textContent = "";
    this.el<HTMLButtonElement>("cloud-download").disabled = true;
    this.el("cloud-status").textContent = message;
  }
  private async checkCloudIdentity() {
    const identity = this.cloudIdentity, request = this.cloudRequest;
    try {
      const status = await this.call("status");
      if (request !== this.cloudRequest || this.disposed) return;
      if (identity && (!status.connected || status.server !== identity.server || status.accountId !== identity.accountId)) {
        this.clearGames("账号或环境已变化，请刷新游戏列表。");
        this.el("environment").textContent = String(status.server);
        this.el("account").textContent = status.connected ? `已连接：${status.name ?? "Gear Zero"}` : "尚未连接账号";
      }
    } catch (error) { if (request === this.cloudRequest && !this.disposed) this.clearGames(String(error)); }
  }
  private async loadGames() {
    if (this.active || this.selecting) return;
    this.clearGames("正在加载当前账号的游戏…");
    const request = this.cloudRequest;
    try {
      const result = await this.call("games.list");
      if (this.disposed || request !== this.cloudRequest) return;
      const status = await this.call("status");
      if (this.disposed || request !== this.cloudRequest) return;
      this.el("environment").textContent = String(status.server);
      this.el("account").textContent = status.connected ? `已连接：${status.name ?? "Gear Zero"}` : "尚未连接账号";
      if (!status.connected || !result.accountId || status.accountId !== result.accountId || status.server !== result.server) throw new Error("账号或环境已变化，请刷新游戏列表。");
      if (!result.items || !result.server) throw new Error("当前服务器尚不支持游戏列表，请更新后重试。");
      this.cloudIdentity = { server: result.server, accountId: result.accountId };
      this.games = result.items;
      this.renderGames();
    } catch (error) {
      if (!this.disposed && request === this.cloudRequest) this.clearGames(error instanceof Error ? error.message : String(error));
    }
  }
  private renderGames() {
    const search = this.el<HTMLInputElement>("cloud-search").value.trim().toLocaleLowerCase();
    const games = this.games.filter(game => game.title.toLocaleLowerCase().includes(search));
    const select = this.el<HTMLSelectElement>("cloud-games");
    select.replaceChildren();
    for (const game of games) {
      const option = this.root.ownerDocument.createElement("option");
      option.value = game.gameId;
      option.textContent = `${game.title} · ${game.engine === "godot" ? "Godot" : "Web"}${game.busy ? " · 云端忙碌" : !game.hasSource ? " · 暂无源码" : ""}`;
      select.append(option);
    }
    const existing = this.el<HTMLSelectElement>("existing-game");
    existing.replaceChildren(...this.games.filter(game => game.hasSource && !game.busy).map(game => {
      const option = this.root.ownerDocument.createElement("option"); option.value = game.gameId; option.textContent = game.title; return option;
    }));
    select.selectedIndex = -1;
    this.el("cloud-status").textContent = games.length ? `${games.length} 个游戏 · 请选择要下载的游戏` : this.games.length ? "没有匹配的游戏。" : "当前环境没有可编辑的游戏。";
    this.selectGame();
  }
  private selectGame(updateName = true) {
    const game = this.games.find(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value);
    this.el<HTMLButtonElement>("cloud-download").disabled = !game || !game.hasSource || game.busy || this.active || this.selecting || !this.cloudIdentity;
    this.el("cloud-detail").textContent = game ? `更新于 ${new Date(game.updatedAt).toLocaleString()}${game.busy ? " · 等待云端任务结束后刷新。" : !game.hasSource ? " · 完成一次云端开发后再下载。" : " · 下载后仍关联此游戏。"}` : "";
    if (game && updateName) this.el<HTMLInputElement>("cloud-name").value = `${game.title.normalize("NFKC").replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "").slice(0, 48) || "game"}-${game.gameId.slice(-8)}`;
  }
  private async download() {
    if (this.active || this.selecting || !this.cloudIdentity) return;
    const game = this.games.find(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value);
    if (!game || game.busy || !game.hasSource) return;
    const name = this.el<HTMLInputElement>("cloud-name").value.trim();
    if (!name || name === "." || name === ".." || /[\/\\]/.test(name)) throw new Error("请输入单个新目录名称。");
    const parent = this.el<HTMLInputElement>("cloud-parent").value.trim() || ".";
    const project = parent === "." ? name : `${parent}/${name}`;
    this.selecting = true; clearTimeout(this.timer);
    this.el<HTMLButtonElement>("cloud-download").disabled = true;
    if (this.state) this.render(this.state, this.active);
    try {
      const result = await this.call("task.start", { action: "download", project, gameId: game.gameId, ...this.cloudIdentity });
      if (this.disposed) return;
      if (!result.state) throw new Error("无法读取下载任务，请刷新项目状态。");
      this.project = project; this.localPath = result.path;
      this.el<HTMLInputElement>("project").value = project;
      this.el("cloud-picker").hidden = true; this.el("cloud-open").setAttribute("aria-expanded", "false");
      this.changesPending = true;
      this.render(result.state, result.active ?? true, true);
      this.notice("正在下载源码，完成后可在本地继续开发。");
    } finally {
      this.selecting = false;
      if (!this.disposed) { if (this.state) this.render(this.state, this.active); this.selectGame(false); this.poll(); }
    }
  }
  private closeBrowser() {
    ++this.directoryRequest;
    this.el("directory-picker").hidden = true;
    this.el("browse").setAttribute("aria-expanded", "false");
    this.el(this.directoryPurpose === "parent" ? "cloud-browse" : "browse").focus();
  }
  private async browse(path: string) {
    if (this.active || this.selecting) return;
    const request = ++this.directoryRequest;
    this.el("directory-picker").hidden = false;
    this.el("browse").setAttribute("aria-expanded", "true");
    this.el("directory-path").textContent = path === "." ? "工作区根目录" : path;
    this.el("directory-status").textContent = "正在读取目录…";
    this.el("directory-list").replaceChildren();
    for (const id of ["directory-select", "directory-up", "directory-root"]) this.el<HTMLButtonElement>(id).disabled = true;
    try {
      const result = await this.call("project.directories", { path });
      if (this.disposed || request !== this.directoryRequest) return;
      if (!result.directories) throw new Error("无法浏览目录，请更新 Gear Cadre 后重试。");
      this.directory = path;
      this.el("directory-status").textContent = result.truncated ? "仅显示前 1000 个目录，可手动输入项目路径。" : result.directories.length ? "打开文件夹后，点击“选择此目录”。" : "没有子目录，可以选择当前目录。";
      for (const name of result.directories) {
        const button = this.root.ownerDocument.createElement("button");
        button.textContent = `▸ ${name}`;
        button.onclick = () => void this.browse(path === "." ? name : `${path}/${name}`);
        this.el("directory-list").append(button);
      }
      this.el<HTMLButtonElement>("directory-select").disabled = false;
      this.el<HTMLButtonElement>("directory-up").disabled = path === ".";
      (this.el("directory-list").querySelector("button") ?? this.el("directory-select")).focus();
    } catch (error) {
      if (this.disposed || request !== this.directoryRequest) return;
      this.el("directory-status").textContent = error instanceof Error ? error.message : String(error);
    } finally {
      if (!this.disposed && request === this.directoryRequest) this.el<HTMLButtonElement>("directory-root").disabled = false;
    }
  }
  private async inspect(project: string) {
    if (this.active || this.selecting) return;

    this.closeBrowser();
    this.selecting = true;
    clearTimeout(this.timer);
    if (this.state) this.render(this.state, this.active);
    try {
      const selected = await this.call("task.poll", { project });
      if (this.disposed) return;
      if (!selected.state) throw new Error("无法读取项目状态。");
      if (this.project !== project) this.uploadBlocker = undefined;
      this.project = project; this.localPath = selected.path;
      this.changesPending = false;
      this.render(selected.state, selected.active ?? false);
      this.el("files").replaceChildren();
      this.el("changes").textContent = "";
      if (!this.delivery && selected.state.binding?.helpRequestId) { this.showPage("sync"); return; }
      const needsAttention = ["scope", "conflicts"].includes(selected.state.phase) || selected.state.recoveryRequired;
      this.showPage("sync");
      if (this.active) { this.el("file-summary").textContent = "任务进行中，完成后可检查源码清单。"; this.changesPending = true; return; }
      this.el("file-summary").textContent = "正在检查项目…";
      this.el("upload-hint").textContent = "正在检查项目，请稍候…";
      const result = await this.call("project.inspect");
      if (this.disposed) return;
      if (result.state) this.render(result.state, result.active ?? false, !selected.state.presentation && !!result.state.presentation);
      this.files(result);
    } catch (error) {
      if (!this.disposed) this.el("file-summary").textContent = error instanceof Error ? error.message : String(error);
      throw error;
    } finally {
      this.selecting = false;
      if (!this.disposed) {
        this.el<HTMLInputElement>("project").value = this.project;
        if (this.state) this.render(this.state, this.active);
        this.poll();
      }
    }
  }
  private files(result: Reply) {
    if ("uploadBlocker" in result || result.files) {
      this.uploadBlocker = result.uploadBlocker;
      if (this.state) this.render(this.state, this.active);
    }
    if (this.uploadBlocker) {
      this.el("file-summary").textContent = this.uploadBlocker.message;
      this.el("files").replaceChildren(); this.el("changes").textContent = "";
      this.el("ignore-rules").textContent = this.uploadBlocker.message;
      this.el("excluded").textContent = "未发现 .gitignore；仅使用内置安全排除规则。确认清单后仍可上传。";
      this.el("excluded-stats").hidden = true; this.el("excluded-size").textContent = "";
      return;
    }
    if (!result.files) return;
    if (typeof result.localChanges === "number") this.el("changes").textContent = `本地 ${result.localChanges} 个文件有变化 · ${result.cloudChanged ? "云端也有变化，上传或拉取时将按所选方向完整覆盖" : "云端与本地状态一致"}`;
    this.el("file-summary").textContent = `${result.files.length} 个源码文件 · ${(result.files.reduce((n, f) => n + f.size, 0) / 1024 / 1024).toFixed(1)} MiB`;
    const files = result.gitignores && typeof result.gitignores === "object" ? Object.keys(result.gitignores) : [];
    this.el("ignore-rules").textContent = files.length ? Object.entries(result.gitignores as Record<string, string>).map(([path, rules]) => `${path}\n${rules}`).join("\n\n") : "项目尚未配置 .gitignore。可在项目中添加规则，下一次同步时确认范围。";
    this.el("excluded").textContent = files.length ? `源码遵循 ${files.join("、")}；排除文件保留在本地。` : "未发现 .gitignore；仅使用内置安全排除规则。无需创建 Git 仓库。";
    this.el("upload-hint").textContent = "清单已检查，请点击“确认清单并保存”后开始同步。";
    this.el("excluded-stats").hidden = files.length === 0;
    this.el("excluded-size").textContent = "";
    const list = this.el("files"); list.replaceChildren();
    for (const file of result.files) { const li = this.root.ownerDocument.createElement("li"); li.textContent = `${file.path}  ·  ${(file.size / 1024).toFixed(1)} KiB`; list.append(li); }
  }
  private renderRuleConflict() {
    const scope = this.state?.scope;
    if (!scope) return;
    const path = this.el<HTMLSelectElement>("scope-file").value;
    const editor = this.el<HTMLTextAreaElement>("scope-editor");
    const key = JSON.stringify([scope.revision, path]);
    if (editor.dataset.revision !== key) {
      editor.dataset.revision = key; editor.value = scope.rules.files[path] ?? "";
    }
    this.el("scope-diff").textContent = `本地：\n${scope.local.files[path] ?? "已删除或未设置"}\n\n云端：\n${scope.cloud.files[path] ?? "已删除或未设置"}`;
  }
  private render(state: State, active: boolean, refreshConfig = false) {
    const changed = refreshConfig || this.state?.server !== state.server || this.state?.projectId !== state.projectId || (state.action === "download" && state.phase === "ready" && this.state?.phase !== "ready");
    const attentionChanged = state.phase !== this.state?.phase || state.operation !== this.state?.operation || state.recoveryRequired !== this.state?.recoveryRequired;
    this.state = state; this.active = active;
    const migrated = !this.delivery && !!state.binding?.helpRequestId;
    this.el("help-migration").hidden = !migrated;
    this.el("sync-operations").hidden = migrated;
    this.el<HTMLButtonElement>("nav-settings").disabled = migrated;
    if (migrated && !this.root.querySelector<HTMLElement>('[data-page="settings"]')!.hidden) this.showPage("sync");
    this.environmentControls();
    const binding = this.selecting ? undefined : state.binding;
    const pendingDownload = state.action === "download" && !state.head;
    const bindingStatus = this.selecting ? "正在读取关联状态…" : binding ? pendingDownload ? "下载未完成 · 尚未完成关联" : "已关联 Gear Zero 游戏" : "未关联 Gear Zero 游戏";
    if (this.el("binding-status").textContent !== bindingStatus) this.el("binding-status").textContent = bindingStatus;
    this.el("binding-name").hidden = !binding;
    this.el("binding-name").textContent = binding?.title || (binding ? "云端游戏名称待刷新" : "");
    this.el("binding-detail").textContent = this.selecting ? "" : binding ? `游戏 ID：${binding.gameId} · 本地目录：${this.localPath ?? this.project}${pendingDownload ? " · 请继续下载，完成后即可同步。" : ""}` : `本地目录：${this.localPath ?? this.project} · 下载已有游戏，或首次上传以创建云端游戏。`;
    if (changed) {
      this.el<HTMLInputElement>("title").value = state.title;
      if (this.delivery) { this.el<HTMLSelectElement>("kind").value = state.build.kind; this.el<HTMLInputElement>("output").value = state.build.outputDir; }
      else this.el("kind-label").textContent = ({ godot: "Godot", npm: "npm / Vite", pnpm: "pnpm / Vite", static: "静态网页" })[state.build.kind];
    }
    this.el("side-project-name").textContent = state.title || "选择项目目录";
    this.el("current-path").textContent = this.localPath ?? this.project;

    this.el("log").textContent = state.log.join("\n");
    if (active && !this.el("directory-picker").hidden) this.closeBrowser();
    for (const id of ["project", "browse", "configure", "inspect", "upload", "pull", "resume", "unbind", "cloud-open", "cloud-refresh", "cloud-games", "cloud-parent", "cloud-browse", "cloud-name", "connect", "logout"]) this.el<HTMLInputElement | HTMLButtonElement>(id).disabled = active || this.selecting;
    this.el<HTMLSelectElement>("project-mode").disabled = active || this.selecting || !!binding;
    this.el<HTMLSelectElement>("project-mode").value = binding ? "existing" : this.el<HTMLSelectElement>("project-mode").value;
    this.el("existing-game-wrap").hidden = !!binding || this.el<HTMLSelectElement>("project-mode").value !== "existing";
    this.el<HTMLButtonElement>("cloud-download").disabled = active || this.selecting || !this.cloudIdentity || !this.games.some(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value && game.hasSource && !game.busy);
    this.el<HTMLButtonElement>("configure").disabled ||= state.action === "download" && !state.head;
    this.el<HTMLButtonElement>("cancel").disabled = (!active && state.phase !== "scope" && !(state.phase === "interrupted" && state.operation) && !(state.serverJob && state.serverStatus === "uploading")) || this.selecting;
    this.el("upload-blocker").textContent = this.uploadBlocker?.message ?? "";
    this.el("upload-blocker").hidden = !this.uploadBlocker;
    this.el<HTMLButtonElement>("upload").disabled ||= !!this.uploadBlocker || !this.connected || (!this.delivery && !this.sourcePush) || !state.configured;
    this.el("upload-hint").textContent = this.uploadBlocker?.message ?? (state.conflicts.length > 0 ? "这是旧版冲突任务；确认覆盖方向后会保留旧恢复数据并重新开始。" : !state.configured ? "请先检查项目并确认上传清单。" : !this.connected ? "请先连接 Gear Zero 账号。" : !this.sourcePush && !this.delivery ? "当前服务不支持源码上传，请更新 Gear Zero 服务。" : "清单已确认，可以上传。");
    this.el<HTMLButtonElement>("pull").disabled ||= !state.binding || (state.action === "download" && !state.head);
    this.el<HTMLButtonElement>("resume").disabled ||= ["ready", "idle"].includes(state.phase) || (state.phase === "cancelled" && state.action !== "download") || state.conflicts.length > 0;
    const scope = state.scope;
    const reviewing = state.phase === "scope" && !!scope;
    this.el("scope-review").hidden = !reviewing;
    for (const id of ["upload", "pull", "configure", "unbind"]) this.el<HTMLButtonElement>(id).disabled ||= reviewing;
    this.el<HTMLButtonElement>("resume").disabled ||= reviewing && (!scope?.confirmed || !!scope.conflict);
    for (const id of ["scope-local", "scope-cloud", "scope-manual", "scope-confirm", "excluded-stats"]) this.el<HTMLButtonElement>(id).disabled = active || this.selecting;
    if (reviewing && scope) {
      this.el("scope-rules").textContent = Object.entries(scope.rules.files).map(([path, content]) => `${path}\n${content}`).join("\n\n") || "未设置排除规则";
      this.el("scope-summary").textContent = scope.conflict ? "请先解决规则冲突，再检查文件的进出范围。" : `云端 ${scope.excludedPaths.length} 个文件退出同步（${["upload", "push"].includes(state.action ?? "") ? "从上传的新版本移除" : "本轮保留云端文件"}）；${scope.addedPaths.length} 个文件重新纳入同步。`;
      this.el("scope-paths").textContent = `退出同步：\n${scope.excludedPaths.join("\n") || "无"}\n\n重新纳入：\n${scope.addedPaths.join("\n") || "无"}`;
      const rulePaths = [...new Set([...Object.keys(scope.rules.files), ...Object.keys(scope.local.files), ...Object.keys(scope.cloud.files)])].sort();
      this.el("scope-conflict").hidden = rulePaths.length === 0 || scope.confirmed;
      this.el("scope-edit-hint").textContent = scope.conflict ? "本地和云端规则存在冲突，请先选择或编辑，再检查同步范围。" : "确认范围前，仍可修改本轮规则并重新检查。";
      this.el("scope-confirm").hidden = scope.conflict || scope.confirmed;
      const select = this.el<HTMLSelectElement>("scope-file");
      if (select.dataset.revision !== scope.revision) {
        const previous = select.value;
        select.replaceChildren(...rulePaths.map(path => {
          const option = this.root.ownerDocument.createElement("option"); option.value = path; option.textContent = `${scope.ruleConflicts.includes(path) ? "待解决 · " : ""}${path}`; return option;
        }));
        if (scope.ruleConflicts.includes(previous) || !scope.conflict && rulePaths.includes(previous)) select.value = previous;
        else if (scope.conflict) select.value = scope.ruleConflicts[0];
        select.dataset.revision = scope.revision;
      }
      this.renderRuleConflict();
    }
    this.el<HTMLButtonElement>("room").disabled = !binding;
    const failed = ["failed", "cancelled"].includes(state.serverStatus ?? "");
    this.el<HTMLButtonElement>("upload").disabled ||= !!state.serverJob && !failed;
    this.el("upload").textContent = this.delivery ? "回传源码与试玩" : failed ? "重新上传（本地覆盖云端）" : "上传（本地覆盖云端）";
    this.el<HTMLButtonElement>("resume").disabled ||= failed || !!state.recoveryRequired;
    this.el("resume").textContent = state.localApplyStatus === "pending" ? "完成本地同步" : "继续 / 重试";
    this.el("recover").hidden = !state.recoveryRequired;
    this.el<HTMLButtonElement>("recover").disabled = active || this.selecting;
    this.renderProgress();
    if (!this.environmentReady) for (const id of ["connect", "logout", "configure", "upload", "pull", "resume", "cancel", "recover", "unbind", "room", "open-result", "cloud-open", "cloud-refresh", "cloud-download", "inspect", "browse"]) this.el<HTMLButtonElement>(id).disabled = true;
    if (!this.delivery && state.binding?.helpRequestId) { for (const id of ["upload","pull","resume","cancel","configure","unbind","inspect","browse","room","open-result"]) this.el<HTMLButtonElement>(id).disabled = true; }
    if (!migrated && attentionChanged && (state.phase === "scope" || state.phase === "conflicts" || state.recoveryRequired)) this.showPage("sync");
    const container = this.el("conflicts");
    if (container.dataset.paths === JSON.stringify(state.conflicts)) return;
    container.dataset.paths = JSON.stringify(state.conflicts); container.replaceChildren();
    for (const path of state.conflicts) {
      const box = this.root.ownerDocument.createElement("div"); box.className = "conflict";
      const title = this.root.ownerDocument.createElement("strong"); title.textContent = path; box.append(title);
      const editor = this.root.ownerDocument.createElement("textarea"); editor.setAttribute("aria-label", `解决 ${path}`); editor.placeholder = "查看文本差异后可在此编辑；二进制文件请选择本地或云端。";
      const diff = this.root.ownerDocument.createElement("pre");
      const button = (label: string, run: () => Promise<unknown>) => { const b = this.root.ownerDocument.createElement("button"); b.textContent = label; b.onclick = () => void this.action(run); box.append(b); };
      button("查看差异", async () => { const data = await this.call("conflict.read", { path }); diff.textContent = `本地：\n${data.local ?? "二进制或已删除"}\n\n云端：\n${data.cloud ?? "二进制或已删除"}`; editor.value = String(data.merged ?? ""); });
      for (const [label, choice] of [["保留本地", "local"], ["使用云端", "cloud"], ["删除文件", "delete"], ["保存编辑", "manual"]]) button(label, () => this.call("conflict.resolve", { path, choice, ...(choice === "manual" ? { content: editor.value } : {}) }));
      box.append(diff, editor); container.append(box);
    }
  }
  private renderProgress() {
    const s = this.state;
    if (!s || this.disposed) return;
    const now = Date.now();
    const preparingSource = this.active && !!s.sourceRequest && s.sourceRequest.elapsedMs == null;
    const labels: Record<string, string> = { queued: "等待云端处理", validating: "正在校验文件", saving_source: "正在保存源码", registering: "正在登记私有版本", recovering: "正在恢复云端提交", ready: "私有试玩已就绪" };
    const cloudReady = s.serverStatus === "ready" || (s.phase === "ready" && s.action !== "download" && s.action !== "pull" && !!s.binding?.versionId);
    const pendingLocal = cloudReady && ["pending", "recovery_required"].includes(s.localApplyStatus ?? "");
    const paused = !this.active && (["binding", "snapshot", "downloading", "merging", "building", "capturing", "uploading", "applying"].includes(s.phase) || (s.phase === "finalizing" && (!s.serverJob || s.serverStatus === "uploading")));
    const finalizing = s.phase === "finalizing" || (!!s.serverJob && ["queued", "committing", "recovering"].includes(s.serverStatus ?? ""));
    const busy = preparingSource || s.phase === "uploading" || finalizing || pendingLocal || s.phase === "applying";
    const upload = s.uploadProgress;
    const uploaded = finalizing || cloudReady || (!!upload && upload.completedFiles === upload.totalFiles);
    const stage = s.progress?.stage;
    const cloudLabel = labels[stage ?? s.serverStatus ?? ""] ?? "云端处理中";
    const phaseLabel = preparingSource ? "正在准备云端源码" : pendingLocal ? "私有版本已就绪 · 本地同步待完成"
      : cloudReady ? (this.delivery ? "私有试玩已就绪" : "源码已同步") : paused ? "同步已中断 · 等待继续" : finalizing ? "云端处理中" : s.phase === "scope" ? "确认同步范围" : phases[s.phase] ?? s.phase;
    if (this.el("phase").textContent !== phaseLabel) this.el("phase").textContent = phaseLabel;
    const head = cloudReady ? s.binding?.head ?? s.head : s.head;
    this.el("version").textContent = head ? `${(busy || s.serverJob) && !cloudReady ? "上次同步版本" : "版本"} ${head.slice(0, 9)}`
      : uploaded ? "文件已上传" : "尚未上传";
    this.el("progress-card").hidden = !busy;
    this.el("open-result").hidden = (!this.delivery && !!s.binding?.helpRequestId) || !cloudReady;
    this.el<HTMLButtonElement>("open-result").disabled = !s.binding || this.selecting;
    this.el("cancel").hidden = pendingLocal || ["queued", "committing", "recovering", "ready"].includes(s.serverStatus ?? "")
      || (finalizing && !s.serverStatus);
    for (const id of ["upload", "pull"]) this.el(id).hidden = this.active || finalizing || pendingLocal;
    this.el("resume").hidden = this.active || ["idle", "ready"].includes(s.phase);
    this.el("changes").hidden = this.active || busy || s.phase === "scope";
    const connectionLabel = this.pollError ? "暂时无法查询本机任务状态，将自动重试。" : "";
    if (this.el("connection-error").textContent !== connectionLabel) this.el("connection-error").textContent = connectionLabel;
    this.el("upload-summary").textContent = preparingSource ? (s.phase === "scope" ? "读取云端规则后更新同步范围" : s.action === "download" ? "读取云端源码后继续下载" : "读取云端源码后准备覆盖") : uploaded ? `✓ 文件已上传${upload ? ` · ${upload.completedFiles}/${upload.totalFiles}` : ""}` : paused ? "已保留上传进度" : (this.delivery ? "正在上传源码与试玩文件" : "正在上传源码文件");
    this.root.querySelector<HTMLElement>(".sync-steps")!.hidden = preparingSource;
    const count = preparingSource ? undefined : s.phase === "uploading" ? upload : ["validating", "saving_source"].includes(stage ?? "") ? s.progress : undefined;
    this.el("progress-detail").textContent = `${preparingSource ? "正在准备云端源码" : pendingLocal ? "等待完成本地同步" : paused ? "等待继续同步" : s.phase === "uploading" ? "正在上传文件" : s.phase === "applying" ? "正在完成本地同步" : cloudLabel}${count ? ` · ${count.completedFiles}/${count.totalFiles}` : ""}`;
    const bar = this.el<HTMLProgressElement>("sync-progress");
    bar.hidden = !count && (paused || (pendingLocal && !this.active));
    if (count && count.totalFiles > 0) { bar.max = count.totalFiles; bar.value = Math.min(count.totalFiles, count.completedFiles); }
    else bar.removeAttribute("value");
    const started = preparingSource ? s.sourceRequest!.startedAt : s.progress ? Date.parse(s.progress.startedAt) : s.phaseStartedAt;
    const updated = s.progress ? Date.parse(s.progress.updatedAt) : s.uploadUpdatedAt ?? s.phaseStartedAt;
    const seconds = (stamp: number) => Math.max(0, Math.floor((now - stamp) / 1000));
    const elapsed = started && Number.isFinite(started) ? seconds(started) : 0;
    const stalled = updated && Number.isFinite(updated) ? seconds(updated) >= 300 : false;
    this.el("progress-timing").textContent = `${started ? `已用时 ${Math.floor(elapsed / 60)} 分 ${elapsed % 60} 秒` : "正在获取处理状态"}${!preparingSource && s.lastCheckedAt ? ` · ${seconds(s.lastCheckedAt)} 秒前查询成功` : ""}`;
    this.el("progress-hint").textContent = s.connectionError || this.pollError ? "连接暂时中断，正在重试查询；云端任务可能仍在处理。"
      : preparingSource ? `${elapsed >= 30 ? "云端准备较慢，仍在等待源码返回。" : ""}可以离开此页面，完成后会在 Gear Cadre 内提醒。`
      : pendingLocal ? "云端试玩已可用。完成本地同步后，可继续下一次上传。"
      : paused ? "本机任务已暂停，请点击“继续 / 重试”恢复。"
      : stalled ? "处理时间较长，尚未收到新的进度。将继续查询，可查看诊断信息。"
      : `${elapsed >= 60 ? "文件较多或云端处理较慢，请耐心等待。" : ""}可以离开此页面，完成后会在 Gear Cadre 内提醒。`;
    this.el("diagnostics").hidden = !(preparingSource && elapsed >= 30) && !stalled && !s.error && !s.connectionError && !this.pollError;
    const current = pendingLocal || s.phase === "applying" ? 4 : s.phase === "uploading" ? 0 : stage === "saving_source" ? 2 : stage === "registering" ? 3 : 1;
    this.root.querySelectorAll<HTMLElement>(".sync-steps li").forEach((el, i) => {
      el.dataset.state = i < current ? "done" : i === current ? "current" : "pending";
      if (i === current) el.setAttribute("aria-current", "step"); else el.removeAttribute("aria-current");
    });
    const errorLabel = s.localApplyStatus === "local_changes" ? "私有版本已就绪；已保留你在等待期间的本地修改，下次同步将继续合并。" : s.error ?? "";
    if (this.el("task-error").textContent !== errorLabel) this.el("task-error").textContent = errorLabel;
  }
  private poll() {
    if (this.disposed) return;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      const project = this.project, wasActive = this.active, previousHead = this.state?.head, environmentRequest = this.environmentRequest;
      void this.call("task.poll").then(async result => {
        if (this.disposed || this.selecting || project !== this.project || environmentRequest !== this.environmentRequest) return;
        this.pollError = "";
        if (typeof result.focusEnvironment === "string" && result.focusEnvironment !== this.environment) {
          await this.switchEnvironment(result.focusEnvironment, typeof result.focusProject === "string" ? result.focusProject : this.project, false); return;
        }
        if (typeof result.focusProject === "string" && result.focusProject !== this.project && !result.active) {
          await this.inspect(result.focusProject); return;
        }
        await this.checkCloudIdentity();
        if (this.disposed || this.selecting || project !== this.project || environmentRequest !== this.environmentRequest) return;
        this.changesPending ||= wasActive || previousHead !== result.state?.head;
        if (!result.active && this.changesPending && !(result.state?.binding?.helpRequestId && !this.delivery)) {
          const inspected = await this.call("project.inspect");
          if (this.disposed || this.selecting || project !== this.project || environmentRequest !== this.environmentRequest) return;
          this.files(inspected);
          this.changesPending = false;
        }
      }).catch(error => { if (!this.disposed && project === this.project && environmentRequest === this.environmentRequest) { this.pollError = String(error); this.renderProgress(); } }).finally(() => { if (!this.selecting && environmentRequest === this.environmentRequest) this.poll(); });
    }, 1500);
  }
  private pollAuth() {
    if (this.disposed) return;
    const request = this.environmentRequest;
    this.authTimer = setTimeout(() => { void this.call("auth.poll").then(data => {
      if (data.status === "pending") this.pollAuth();
      else { this.clearGames("账号已连接，请刷新游戏列表。"); this.el("account").textContent = `已连接：${data.name}`; this.el("device-code").textContent = "账号已连接。"; void this.call("status"); }
    }).catch(error => { if (!this.disposed && request === this.environmentRequest) this.notice(String(error)); }); }, 3000);
  }
  dispose() { this.sidebarCleanup?.(); this.disposed = true; ++this.directoryRequest; ++this.cloudRequest; clearTimeout(this.timer); clearTimeout(this.authTimer); clearInterval(this.clockTimer); this.bridge.dispose(); }
}

/** Keep the compact sidebar operable by keyboard inside the sandboxed frame. */
function bindSidebar(root: HTMLElement) {
  const sidebar = root.querySelector<HTMLElement>(".sidebar")!;
  const main = root.querySelector<HTMLElement>("main")!;
  const scrim = root.querySelector<HTMLElement>("#menu-scrim")!;
  const opener = root.querySelector<HTMLElement>("#menu-open")!;
  const toggle = (open: boolean, restoreFocus = true) => {
    sidebar.classList.toggle("sidebar-open", open); scrim.hidden = !open; main.inert = open;
    opener.setAttribute("aria-expanded", String(open));
    if (open) sidebar.querySelector<HTMLElement>(".nav-item")?.focus(); else if (restoreFocus) opener.focus();
  };
  opener.onclick = () => toggle(true);
  root.querySelector<HTMLElement>("#menu-close")!.onclick = scrim.onclick = () => toggle(false);
  root.addEventListener("keydown", event => { if (event.key === "Escape" && sidebar.classList.contains("sidebar-open")) { event.preventDefault(); toggle(false); } });
  sidebar.querySelectorAll<HTMLElement>(".nav-item").forEach(item => item.addEventListener("click", () => { if (main.inert) toggle(false); }));
  const window = root.ownerDocument.defaultView;
  const resize = () => { if (window && window.innerWidth > 900 && main.inert) toggle(false, false); };
  window?.addEventListener("resize", resize);
  return () => window?.removeEventListener("resize", resize);
}
