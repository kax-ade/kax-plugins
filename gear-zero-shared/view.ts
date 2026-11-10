import { translator, viewLocale, type Translate } from "./i18n.js";
import type { CloudGame, Publication, Reply, SourcePlan, State } from "./types.js";

type Bridge = { callBinary?(method: string, bytes: Uint8Array, params?: unknown): Promise<unknown>; readonly locale?: string; connect(): Promise<void>; call(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<unknown>; dispose(): void };
const phases: Record<string, string> = { idle: "准备同步", snapshot: "准备源码", downloading: "下载云端修改", merging: "合并源码", conflicts: "等待解决冲突", building: "构建试玩", capturing: "截取实机画面", binding: "创建私有游戏", uploading: "上传文件", finalizing: "登记版本", applying: "写回本地", ready: "同步完成", interrupted: "需要处理", cancelled: "已取消" };
const languages = [["zh", "简体中文"], ["en", "English"], ["zh-Hant", "繁體中文"], ["es", "Español"], ["ja", "日本語"], ["ko", "한국어"]];
const fileSize = (bytes: number) => bytes < 1024 ? `${bytes} B` : bytes < 1048576 ? `${(bytes / 1024).toFixed(1)} KiB` : `${(bytes / 1048576).toFixed(2)} MiB`;
const buildNames = { godot: "Godot Web", npm: "npm / Vite", pnpm: "pnpm / Vite", static: "静态 HTML" };
phases["source-plan"] = "检查源码上传计划";
phases["screenshot-ready"] = "截图就绪 · 等待上传";
phases["language-check"] = "检查 lang 参数";
const environments = [["https://zero-staging.alayalab.ai", "Staging"], ["https://gearzero.ai", "Prod"], ["https://zero.alayalab.ai", "Legacy production"], ["http://127.0.0.1:8082", "本地测试"]];
export class SyncView {
  private locale: "en" | "zh-CN" = "en";
  private t: Translate = translator("en");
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
  private playableUpload = false;
  private sourceMerge = false;
  private sourcePlan?: SourcePlan;
  private publicationChoices = false;
  private customCoverUpload = false;
  private coverDraft?: { file: File; dataUrl: string; name: string; expectedCoverId: string | null };
  private coverTarget = "";
  private previewKey = "";
  private publicationRequest = 0;
  private coverPreviews = new Map<string, string>();
  private targetPublication?: Publication;
  private emptyDirectoryDownload = false;
  private delivery: boolean;
  private flow: "home" | "upload" | "download" = "home";
  private projectError = "";
  private downloadFolderError = "";
  private flowRequest = 0;
  private requestedResult?: string;
  private accountKey?: string;
  private statusRequest = 0;
  private appliedStatusRequest = 0;
  private changesPending = false;
  private renderedLocalResult = "";
  private pollError = "";
  private uploadBlocker: Reply["uploadBlocker"];
  private project = ".";
  private localPath?: string;
  private workspaceName?: string;
  private workspacePath?: string;
  private manifest?: Reply;
  private dirty = false;
  private excludedStats?: { files: number; truncated: boolean };
  private statsRequest = 0;
  private overwriteResolve?: (accepted: boolean) => void;
  private overwriteIdentity?: string;
  private selecting = false;
  private directory = ".";
  private directoryRequest = 0;
  private cloudRequest = 0;
  private games: CloudGame[] = [];
  private cloudIdentity?: { server: string; accountId: string };
  private root: HTMLElement;
  private bridge: Bridge;
  constructor(root: HTMLElement, bridge: Bridge, delivery = false) { this.root = root; this.bridge = bridge; this.delivery = delivery; }
  private el<T extends HTMLElement>(id: string): T { return this.root.querySelector(`#${id}`)!; }
  private notice(message: string) { this.el("notice").textContent = this.t(message); }
  private mode() { return this.state?.binding || this.el<HTMLInputElement>("mode-existing").checked ? "existing" : "create"; }
  private folderName() { return this.localPath?.replace(/\\/g, "/").split("/").filter(Boolean).at(-1) || (this.project === "." ? this.state?.titleHint || this.workspaceName || this.t("工作区根目录") : this.project.split("/").at(-1)!); }
  private workspaceLabel() { const name = this.workspaceName || (this.project === "." ? this.folderName() : ""); return name && name !== this.t("工作区根目录") ? this.t("工作区根目录（{0}）", name) : this.t("工作区根目录"); }
  private destination() {
    const binding = this.state?.binding;
    const game = this.games.find(game => game.gameId === this.el<HTMLSelectElement>("existing-game").value);
    const target = binding ? `${binding.title || this.t("云端游戏")} · ${binding.gameId}`
      : this.mode() === "existing" ? game ? `${game.title} · ${game.gameId}` : this.t("请选择已有项目")
      : this.t("新建私有项目 · {0}", this.el<HTMLInputElement>("title").value.trim() || this.t("名称待填写"));
    return `${target} · ${this.t(environments.find(([url]) => url === this.environment)?.[1] || "PR Preview")}`;
  }
  private finishOverwrite(accepted: boolean) {
    const resolve = this.overwriteResolve;
    this.overwriteResolve = undefined; this.overwriteIdentity = undefined;
    const review = this.root.querySelector<HTMLElement>("#overwrite-review");
    if (review) review.hidden = true;
    if (this.state) this.render(this.state, this.active);
    resolve?.(accepted);
  }
  private async confirmOverwrite(direction: "upload" | "pull" | "merge" | "undo") {
    this.el("overwrite-title").textContent = direction === "upload" ? this.t("确认本地 → 云端") : this.t("确认云端 → 本地");
    this.el("overwrite-target").textContent = `${this.t("{0}（{1}）", this.folderName(), this.project)} ↔ ${this.destination()}`;
    this.el("overwrite-scope").textContent = direction === "upload"
      ? `${this.el("preview-files").textContent}${this.locale === "zh-CN" ? "。" : ". "}${this.mode() === "existing" ? this.t("Web 构建通过后，云端受管理源码将被完整替换，云端独有的受管理文件会被删除，并新增私有试玩版本。") : this.t("Web 构建通过后创建私有项目，上传源码与试玩。")}`
      : this.t("云端受管理源码将完整写入 {0}；本地新增或修改的受管理文件会被覆盖或删除。", this.localPath || this.folderName());
    this.el("overwrite-exclusions").textContent = this.t("{0} Git 历史、依赖缓存、凭据和恢复目录保留在本地。云端历史版本保留。", this.el("excluded").textContent);
    if (direction === "merge" || direction === "undo") {
      const review = this.state?.cloudMerge;
      this.el("overwrite-title").textContent = this.t(direction === "merge" ? "确认应用合并" : "确认撤销合并");
      this.el("overwrite-scope").textContent = this.t(direction === "merge"
        ? "将已检查的合并结果写入本地目录 {0}。云端不会变化。"
        : "将本地目录 {0} 恢复到合并前；后续修改会阻止撤销。", this.localPath || this.folderName());
      const counts = review?.changes;
      const changes = counts ? this.t("新增 {0} · 修改 {1} · 删除 {2}", direction === "undo" ? counts.deleted.length : counts.added.length, counts.modified.length, direction === "undo" ? counts.added.length : counts.deleted.length) : "";
      this.el("overwrite-exclusions").textContent = this.t("账号：{0} · 基础版本：{1} · 云端版本：{2} · {3}", this.state?.accountId || this.accountKey || "", review?.base || "", review?.head || "", changes);
    }
    this.el("overwrite-review").hidden = false;
    this.overwriteIdentity = this.consentIdentity(this.state);
    return new Promise<boolean>(resolve => {
      this.overwriteResolve = resolve;
      if (this.state) this.render(this.state, this.active);
      this.el("overwrite-cancel").focus();
    });
  }
  private consentIdentity(state?: State) {
    return JSON.stringify([this.project, this.environment, this.accountKey, state?.accountId, state?.binding, state?.head,
      state?.cloudMerge?.operationId, state?.cloudMerge?.revision, state?.cloudMerge?.phase]);
  }
  private async call(method: string, params: Record<string, unknown> = {}, bytes?: Uint8Array): Promise<Reply> {
    if (!this.environmentReady && !["status", "task.poll", "help.lobby", "open.help", "workspace.choose", "flow.ack"].includes(method)) throw new Error(this.t("请先切回可用环境，或更新 Gear Cadre 后重试。"));
    const project = params.project ?? this.project;
    const sourceReview = method === "scope.confirm" && typeof params.sourcePlanRevision === "string"
      ? JSON.stringify([this.project, this.state?.operation, this.state?.sourcePlan?.revision]) : undefined;
    const environmentRequest = this.environmentRequest;
    const statusRequest = method === "status" ? ++this.statusRequest : 0;
    const scoped = { project, ...params, ...(this.environment ? { environment: this.environment } : {}) };
    if (bytes && !this.bridge.callBinary) throw new Error(this.t("请更新 Gear Cadre 后重试上传封面。"));
    const response = bytes ? await this.bridge.callBinary!(method, bytes, scoped)
      : await this.bridge.call(method, scoped, method === "workspace.choose" ? { timeoutMs: 610_000 } : undefined);
    if (sourceReview && sourceReview !== JSON.stringify([this.project, this.state?.operation, this.state?.sourcePlan?.revision])) throw new Error(this.t("源码上传计划已变化，请重新检查。"));
    if (this.disposed || environmentRequest !== this.environmentRequest) throw new Error(this.t("环境已切换，已忽略旧响应。"));
    const binary = response as { encoding?: string; bytes?: ArrayBuffer };
    const envelope = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer
      ? JSON.parse(new TextDecoder().decode(binary.bytes)) : response) as { ok: boolean; value?: Reply; error?: { code?: string; message: string } };
    if (!envelope.ok) {
      const message = this.t(method === "cover.upload" && envelope.error?.code === "cover_changed"
        ? "云端封面已变化，请刷新结果并重新选择图片后保存。" : envelope.error?.message ?? "插件请求失败");
      if (method === "project.inspect" && !this.disposed && project === this.project) {
        this.manifest = undefined; this.el("file-summary").textContent = message; this.el("files").replaceChildren();
        if (this.state) this.render(this.state, this.active);
      }
      throw new Error(message);
    }
    const result = envelope.value ?? {};
    if (!this.environment && (result.server || result.state?.server)) {
      this.environment = result.server ?? result.state!.server;
      this.account({ ...result, server: this.environment });
    }
    if (this.environment && (result.server && result.server !== this.environment || result.state && result.state.server !== this.environment)) throw new Error(this.t("账号或环境已变化：服务返回了其他环境的数据，请更新 Gear Cadre 后重试。"));
    if (!this.environmentReady && method === "task.poll") {
      if (result.environmentSelection !== true || !result.state) throw new Error(this.t("当前 Gear Cadre 尚不支持面板环境切换，请更新后重试。"));
      this.environmentReady = true;
    }
    if (statusRequest > this.appliedStatusRequest && !this.disposed) {
      this.appliedStatusRequest = statusRequest;
      const accountKey = JSON.stringify([result.server, result.connected ? result.accountId : null]);
      this.sourceMerge = result.sourceMerge === true;
      this.connected = result.connected === true; this.playableUpload = result.playableUpload === true; this.emptyDirectoryDownload = result.emptyDirectoryDownload === true; this.account(result);
      this.publicationChoices = (result.capabilities as { publicationChoices?: number })?.publicationChoices === 1;
      this.customCoverUpload = (result.capabilities as { customCoverUpload?: number })?.customCoverUpload === 1;
      this.renderDownloadLocation();
      if (this.accountKey && this.accountKey !== accountKey) {
        this.clearGames(this.t("账号或环境已变化，请刷新游戏列表。"));
        if (this.overwriteResolve) this.finishOverwrite(false);
      }
      this.accountKey = accountKey;
    }
    if (typeof result.workspacePath === "string") {
      this.workspacePath = result.workspacePath;
      this.workspaceName = result.workspacePath.replace(/\\/g, "/").split("/").filter(Boolean).at(-1);
      this.el("workspace-path").textContent = result.workspacePath;
      this.renderDownloadLocation();
    }
    if (typeof result.workspaceName === "string") this.workspaceName = result.workspaceName;
    if (project === this.project && result.state && result.path) this.localPath = result.path;
    // Polling refreshes task progress; it must not undo a newer explicit publication refresh.
    if (method === "task.poll" && result.state && this.state?.publication && project === this.project
      && result.state.projectId === this.state.projectId && result.state.binding?.gameId === this.state.binding?.gameId
      && result.state.operation === this.state.operation && result.state.lastPush?.versionId === this.state.lastPush?.versionId) {
      result.state.publication = this.state.publication;
    }
    if (!this.disposed && !this.selecting && project === this.project && result.state) this.render(result.state, result.active ?? this.active);
    return result;
  }
  private async action(run: () => Promise<unknown>) {
    const request = this.environmentRequest;
    ++this.pendingActions; if (this.state) this.render(this.state, this.active); else this.environmentControls();
    try { this.notice(""); await run(); } catch (error) { if (!this.disposed && request === this.environmentRequest) this.notice(error instanceof Error ? error.message : String(error)); }
    finally { --this.pendingActions; if (!this.disposed) { if (this.state) this.render(this.state, this.active); else this.environmentControls(); this.renderFlow(); } }
  }
  async start() {
    this.root.innerHTML = `<p role="status">${this.t("正在连接…")}</p>`;
    await this.bridge.connect();
    if (this.disposed) return;
    this.locale = viewLocale(this.root, this.bridge.locale);
    this.t = translator(this.locale);
    this.root.ownerDocument.documentElement.lang = this.locale;
    this.root.innerHTML = `<div class="app-shell ${this.delivery ? "" : "transfer-shell"}" data-flow="home">
      <aside class="sidebar"><div class="brand"><span class="brand-mark">G</span><div><strong>Gear Zero</strong><small>${this.delivery ? "Assistant" : "Sync"}</small></div><button class="icon-button sidebar-close" id="menu-close" aria-label="${this.t("关闭菜单")}">×</button></div>
        <nav class="side-nav" aria-label="${this.t("插件导航")}"><p class="nav-label">${this.t("工作空间")}</p><button class="nav-item active" id="nav-sync">↔ <span>${this.delivery ? this.t("交付与回传") : this.t("源码同步")}</span></button><button class="nav-item" id="nav-settings" hidden>⚙ <span>${this.t("项目设置")}</span></button>${this.delivery ? `<button class="nav-item" id="back-lobby">↖ <span>${this.t("返回接单大厅")}</span></button>` : ''}</nav>
        <div class="side-project"><span class="project-icon">⌘</span><div><small>${this.t("当前项目")}</small><strong id="side-project-name">${this.t("选择项目目录")}</strong></div></div><div class="side-footer"><span class="status-dot"></span><span id="environment">${this.t("正在连接…")}</span></div></aside>
      <button class="sidebar-scrim" id="menu-scrim" aria-label="${this.t("关闭菜单")}" hidden></button>
      <main class="main-panel"><header class="topbar"><div class="topbar-title"><button class="icon-button menu-button" id="menu-open" aria-label="${this.t("打开菜单")}">☰</button><span id="current-path">${this.t("读取项目…")}</span><strong id="breadcrumb">${this.delivery ? this.t("交付与回传") : this.t("源码同步")}</strong></div><div class="account-actions"><select id="environment-select" aria-label="${this.t("同步环境")}" disabled>${environments.map(([url,label]) => `<option value="${url}">${this.t(label)}</option>`).join("")}</select><span id="account">${this.t("尚未连接账号")}</span><button id="connect">${this.t("连接账号")}</button><button id="logout" class="quiet">${this.t("退出")}</button></div></header>
      <div class="content-wrap"><div class="page-heading"><div><p class="eyebrow">GEAR ZERO</p><h1 id="page-title">${this.delivery ? this.t("交付与回传") : "Gear Zero Sync"}</h1><p id="page-description">${this.delivery ? this.t("完成本地修改，回传源码与私有试玩。") : this.t("上传本地游戏，或下载云端源码。")}</p></div></div>
      <div class="folder-context" ${this.delivery ? "hidden" : ""}><p id="workspace-path" class="muted"></p><button id="workspace-choose" class="quiet">${this.t("选择其他本地目录…")}</button></div>
      <div id="transfer-switch" class="transfer-switch" ${this.delivery ? "hidden" : ""} aria-label="${this.t("选择操作")}">
        <button id="upload-open" aria-pressed="false"><strong>${this.t("↑ 上传（本地覆盖云端）")}</strong><small>${this.t("创建新游戏，或上传已有游戏的新版本。")}</small></button>
        <button id="cloud-open" aria-pressed="false" aria-expanded="false" aria-controls="cloud-picker"><strong>${this.t("↓ 下载到本地")}</strong><small>${this.t("选择云端游戏，下载到一个本地目录。")}</small></button>
      </div>
      <p id="device-code" role="status"></p><button id="environment-retry" hidden>${this.t("重试连接")}</button><p id="notice" role="alert" aria-live="polite"></p><p id="upload-blocker" role="status" hidden></p>
      <div>      <div id="cloud-picker" class="directory-picker" hidden>
        <h2><span>${this.t("选择云端游戏")}</span></h2><p class="muted">${this.t("下载有编辑权限的游戏源码，在本地继续开发。")}</p>
        <div class="row"><label>${this.t("搜索游戏")}<input id="cloud-search" type="search" placeholder="${this.t("输入游戏名称")}" /></label><button id="cloud-refresh">${this.t("刷新列表")}</button></div>
        <p id="cloud-status" class="muted" role="status"></p><label>${this.t("云端游戏")}<select id="cloud-games" size="5" aria-label="${this.t("云端游戏")}"></select></label>
        <p id="cloud-detail" class="muted"></p>
        <fieldset class="target-cards"><legend>${this.t("文件放在哪里")}</legend>
          <label class="target-card"><input type="radio" name="download-location" id="cloud-current" disabled /><span><strong>${this.t("直接到此目录")}</strong><small>${this.t("仅限空目录；隐藏文件和空子目录也算非空。")}</small></span></label>
          <label class="target-card"><input type="radio" name="download-location" id="cloud-new" checked /><span><strong>${this.t("在此目录新建子目录")}</strong><small>${this.t("创建独立文件夹存放游戏源码。")}</small></span></label>
        </fieldset>
        <label id="cloud-name-wrap">${this.t("子目录名称")}<input id="cloud-name" maxlength="100" /></label>
        <p id="cloud-target" class="muted" role="status"></p><p id="cloud-location-hint" class="muted"></p>
        <div class="toolbar"><button id="cloud-download" class="primary" disabled>${this.t("下载游戏源码")}</button><button id="cloud-close" class="quiet">${this.t("返回")}</button></div>
      </div>
</div>
      <section id="help-migration" hidden><h2>${this.t("此项目属于接单协助")}</h2><p>${this.t("在接单助手中继续回传源码与试玩。")}</p><button id="open-help" class="primary">${this.t("打开接单交付面板")}</button></section>
      <div data-page="sync"><section class="binding" aria-label="${this.t("当前项目的云端关联")}"><div class="section-heading"><span class="section-icon">☁</span><div><h2>${this.t("当前项目")}</h2><p>${this.t("本地目录与云端项目的关联")}</p></div><span id="binding-status" class="pill" role="status">${this.t("正在读取…")}</span></div><div class="binding-heading"><div><h3 id="binding-name" hidden></h3><p id="binding-detail" class="muted"></p></div><button id="room">${this.t("打开云端游戏 ↗")}</button></div></section>
      <section id="configuration"><p id="project-error" role="alert"></p><div class="section-heading"><span class="section-icon">⌘</span><div><h2>${this.t("本地项目")}</h2><p>${this.t("选择目录和云端目标，确认后自动构建并上传。")}</p></div></div>
        <div class="project-identity"><div><h3 id="project-name">${this.t("读取项目…")}</h3><small id="project-relative" class="muted">${this.t("工作区相对路径：.")}</small></div><div class="toolbar"><button id="browse" class="quiet" aria-expanded="false" aria-controls="directory-picker">${this.t("更换目录")}</button><button id="inspect">${this.t("检查项目")}</button></div></div>
        <details class="path-settings"><summary>${this.t("手动输入目录")}</summary><label>${this.t("工作区相对路径")}<input id="project" value="." /></label></details>
        <fieldset id="project-mode" class="target-cards"><legend>${this.t("上传到哪里")}</legend>
          <label class="target-card"><input type="radio" name="sync-target" id="mode-create" value="create" checked /><span><strong>${this.t("创建新游戏")}</strong><small>${this.t("首次上传时创建，后续更新同一项目。")}</small></span></label>
          <label class="target-card"><input type="radio" name="sync-target" id="mode-existing" value="existing" /><span><strong>${this.t("上传已有游戏的新版本")}</strong><small>${this.t("选择有编辑权限的云端游戏。")}</small></span></label>
        </fieldset>
        <div id="existing-game-wrap" hidden><label>${this.t("已有项目")}<select id="existing-game" aria-label="${this.t("已有 Gear Zero 项目")}"></select></label><p id="existing-status" class="muted" role="status"></p><button id="existing-refresh" class="quiet">${this.t("刷新项目列表")}</button></div>
        <p id="target-summary" class="muted"></p>
        <label id="game-title-label">${this.delivery ? this.t("项目名称") : this.t("云端游戏名称")}<input id="title" maxlength="40" aria-describedby="title-source" /></label><p id="title-source" class="muted"></p><p id="supported-languages" class="muted"></p>
        <details id="advanced"><summary>${this.t("高级设置 · 名称与简介")}</summary><p class="muted">${this.t("各语言名称默认沿用主名称；保留游戏已有名称，不自动翻译。")}</p>
          <label>${this.t("主名称语言")}<select id="language">${languages.map(([value, label]) => `<option value="${value}">${label}</option>`).join("")}</select></label>
          <label>${this.t("游戏简介")}<textarea id="description" maxlength="2000" rows="3"></textarea></label>
          <div class="grid">${languages.map(([value, label]) => `<label>${label}<input id="name-${value}" maxlength="40" /></label>`).join("")}</div>
        </details>
        <details id="publication-options"><summary>${this.t("语言与封面")}</summary>
          <label>${this.t("默认内容语言")}<select id="content-language">${languages.map(([value, label]) => `<option value="${value}">${label}</option>`).join("")}</select></label>
          <fieldset><legend>${this.t("游戏支持语言")}</legend><div class="toolbar">${languages.map(([value, label]) => `<label><input type="checkbox" id="supports-${value}" />${label}</label>`).join("")}</div></fieldset>
          <label>${this.t("英文入口")}<select id="english-entry"><option value="auto">${this.t("按最终构建检测")}</option><option value="index.html">${this.t("根入口（原生英文或内置语言切换）")}</option><option value="en/index.html">${this.t("额外英文入口 en/index.html")}</option><option value="none">${this.t("不提供英文")}</option></select></label>
          <label>${this.t("封面")}<select id="cover-mode"><option value="preserve">${this.t("沿用当前公开封面")}</option><option value="generate">${this.t("生成新封面")}</option><option value="screenshot">${this.t("改用本次实机截图")}</option></select></label>
          <label id="cover-language-wrap">${this.t("新封面文字语言")}<select id="cover-language">${languages.map(([value, label]) => `<option value="${value}">${label}</option>`).join("")}</select></label>
          <p id="cover-choice-hint" class="muted"></p><img id="cover-preview" class="cover-preview" alt="${this.t("当前封面预览")}" hidden />
        </details>
        ${this.delivery ? `<div class="grid"><label>${this.t("构建方式")}<select id="kind"><option value="godot">Godot Web</option><option value="npm">npm / Vite</option><option value="pnpm">pnpm / Vite</option><option value="static">${this.t("静态 HTML")}</option></select></label><label>${this.t("试玩产物目录")}<input id="output" value="dist" /></label></div>` : `<div class="build-summary"><span>${this.t("构建类型")}</span><strong id="kind-label">${this.t("等待识别")}</strong><span class="pill">${this.t("自动识别")}</span></div>`}
        <div class="compact-section"><details><summary id="file-summary">${this.t("检查项目后查看源码清单")}</summary><ul id="files"></ul></details><p id="excluded" class="muted"></p><details><summary>${this.t("查看排除范围")}</summary><pre id="ignore-rules">${this.t("项目尚未配置 .gitignore。")}</pre><p class="muted">${this.t("源码不含 Git 历史、依赖缓存、构建产物和凭据文件。")}</p></details><button id="excluded-stats" class="quiet" hidden>${this.t("重新统计排除文件")}</button><p id="excluded-size" class="muted" role="status"></p></div>
        <div class="save-bar"><span id="configure-hint">${this.t("确认项目与源码清单。")}</span><button id="configure">${this.t("确认清单")}</button></div><button id="unbind" class="quiet" hidden>${this.delivery ? this.t("解除本地绑定") : this.t("更换云端游戏…")}</button>
      </section>
      <section id="sync-operations"><div class="section-heading"><span class="section-icon">↔</span><div><h2>${this.delivery ? this.t("交付进度") : this.t("源码同步")}</h2><p>${this.delivery ? this.t("回传成功后，回到大厅填写说明并归还。") : this.t("上传完整源码覆盖云端，或用云端版本覆盖本地。")}</p></div></div>
      <div id="upload-preview" class="upload-preview" role="region" aria-label="${this.t("上传前预览")}"><h3>${this.t("上传前预览")}</h3><dl><dt>${this.t("本地项目")}</dt><dd id="preview-name"></dd><dt>${this.t("目标")}</dt><dd id="preview-target"></dd><dt>${this.t("方向")}</dt><dd>${this.t("本地 → 云端")}</dd><dt>${this.t("源码范围")}</dt><dd id="preview-files">${this.t("等待检查项目")}</dd><dt>${this.t("排除文件")}</dt><dd id="preview-excluded">${this.t("等待统计")}</dd><dt>${this.t("构建类型")}</dt><dd id="preview-kind"></dd></dl><p class="source-only">${this.delivery ? this.t("回传源码与私有试玩，不发布公开游戏。") : this.t("先构建 Web，再上传源码与私有试玩；构建失败不会上传，不发布公开游戏。")}</p></div>
      <p id="upload-hint" class="muted" role="status"></p><div class="toolbar"><button id="upload" class="primary" aria-describedby="upload-hint">${this.delivery ? this.t("回传源码与试玩") : this.t("构建并上传（本地覆盖云端）")}</button><button id="merge" hidden>${this.t("合并云端修改（先检查）")}</button><button id="pull" aria-describedby="pull-hint">${this.t("拉取云端源码（覆盖本地）")}</button><button id="recapture" hidden>${this.t("重新截图")}</button><button id="resume">${this.t("继续 / 重试")}</button><button id="cancel" class="quiet">${this.t("取消任务")}</button></div>
      <p id="pull-hint" class="muted" role="status"></p>
      <div id="overwrite-review" class="directory-picker" hidden role="region" aria-label="${this.t("覆盖范围确认")}"><h3 id="overwrite-title"></h3><p id="overwrite-target"></p><p id="overwrite-scope"></p><p id="overwrite-exclusions" class="muted"></p><div class="toolbar"><button id="overwrite-confirm" class="primary">${this.t("确认范围并执行")}</button><button id="overwrite-cancel">${this.t("返回检查")}</button></div></div>
      <div class="status"><span id="phase" role="status">${this.t("准备同步")}</span><span id="version" class="muted"></span></div><div id="progress-card" hidden><ol class="sync-steps" aria-label="${this.t("同步阶段")}">${[this.t("上传文件"),this.t("云端校验"),this.t("保存源码"),this.t("登记结果"),this.t("完成同步")].map(label => `<li>${label}</li>`).join("")}</ol><p id="upload-summary"></p><p id="progress-detail"></p><progress id="sync-progress" aria-label="${this.t("当前阶段进度")}"></progress><p id="progress-timing" class="muted"></p><p id="progress-hint" class="muted"></p></div>
      <button id="open-result" hidden>${this.t("打开云端游戏")}</button>
      <section id="source-plan-review" class="upload-preview" aria-label="${this.t("源码上传计划")}" hidden><h3>${this.t("源码上传计划")}</h3><p id="source-plan-summary"></p><p>${this.t("仅可舍弃的参考资料会为满足上传限制而留在本机。必要源码、笔记、关键帧、截图和云端已有路径始终保留在清单中。本地文件不会删除。")}</p><details><summary>${this.t("包含的源码")}</summary><pre id="source-plan-taken"></pre></details><details id="source-plan-held-details"><summary>${this.t("留在本机")}</summary><pre id="source-plan-held"></pre></details><p id="source-plan-reserved"></p><p id="source-plan-blocker" role="alert"></p><button id="source-plan-confirm" hidden>${this.t("确认包含与留在本机的文件后继续")}</button></section>
      <div id="local-sync-result" class="upload-preview" role="region" aria-label="${this.t("本次拉取结果")}" hidden><h3 id="local-result-title"></h3><p id="local-result-summary" role="status"></p><p id="local-result-target"></p><p id="local-result-version" class="muted"></p><details id="local-result-details"><summary>${this.t("查看变更文件")}</summary><div id="local-result-files"></div></details></div>
      <p id="lang-check" class="muted" role="status" hidden></p>
      <div id="publication-result" class="upload-preview" hidden><h3>${this.t("上传与发布结果")}</h3><p id="publication-versions" role="status"></p><p id="publication-language"></p><p id="publication-cover-status" class="muted"></p><img id="result-cover" class="cover-preview" alt="${this.t("已上传版本的实际封面")}" hidden /><div class="toolbar"><button id="private-play">${this.t("试玩已上传版本")}</button><button id="public-play">${this.t("打开公开版本")}</button><button id="refresh-publication" class="quiet">${this.t("刷新结果")}</button></div></div>
      <div id="custom-cover" class="upload-preview" hidden><h3>${this.t("上传自己的封面")}</h3><p id="custom-cover-hint" class="muted"></p><label>${this.t("选择图片")}<input id="custom-cover-file" type="file" accept="image/png,image/jpeg,image/webp" /></label><p id="custom-cover-name"></p><img id="custom-cover-preview" class="cover-preview" alt="${this.t("待保存的封面预览")}" hidden /><div class="toolbar"><button id="custom-cover-save">${this.t("保存封面")}</button><button id="custom-cover-cancel" class="quiet">${this.t("取消选择")}</button></div></div>
      <section id="merge-review" class="upload-preview" hidden aria-label="${this.t("检查云端合并")}"><h3>${this.t("检查云端合并")}</h3><p id="merge-state" role="status"></p><p id="merge-summary"></p><p id="merge-versions" class="muted"></p><details><summary>${this.t("查看合并文件")}</summary><ul id="merge-files"></ul></details><div class="toolbar"><button id="merge-apply">${this.t("应用已检查的合并")}</button><button id="merge-undo">${this.t("撤销本次合并")}</button></div></section>
      <p id="changes" class="muted"></p><p id="connection-error" role="status"></p><p id="task-error" role="alert"></p><div id="conflicts"></div>
      <div id="scope-review" class="directory-picker" hidden role="region" aria-label="${this.t("确认源码同步范围")}">
        <h3>${this.t("确认源码同步范围")}</h3><p>${this.t("排除文件保留在本地，不参与上传、拉取和冲突检测。云端历史版本保留。")}</p>
        <pre id="scope-rules"></pre><p id="scope-summary"></p>
        <details><summary>${this.t("查看退出与重新纳入同步的文件")}</summary><pre id="scope-paths"></pre></details>
        <div id="scope-conflict" hidden><p id="scope-edit-hint"></p><label>${this.t("规则文件")}<select id="scope-file"></select></label><pre id="scope-diff"></pre><textarea id="scope-editor" aria-label="${this.t("编辑源码排除规则")}" maxlength="16384"></textarea><div class="toolbar"><button id="scope-local">${this.t("使用本地规则")}</button><button id="scope-cloud">${this.t("使用云端规则")}</button><button id="scope-manual">${this.t("检查编辑后的规则")}</button></div></div>
        <button id="scope-confirm" class="primary">${this.t("确认范围并继续")}</button>
      </div>
      <details id="task-log"><summary>${this.t("任务日志")}</summary><pre id="log"></pre></details><div class="toolbar"><button id="recover" hidden>${this.t("恢复中断的本地写回")}</button><button id="diagnostics" class="quiet" hidden>${this.t("查看诊断信息")}</button></div><pre id="diagnostic-info" tabindex="0" hidden></pre></section></div>
      <div data-page="settings" hidden>
      <div id="directory-picker" class="directory-picker" hidden role="group" aria-label="${this.t("选择项目目录")}">
        <div class="toolbar"><button id="directory-root" class="quiet">${this.t("工作区根目录")}</button><button id="directory-up" class="quiet">${this.t("上一级")}</button></div>
        <p id="directory-path"></p><p id="directory-status" class="muted" role="status"></p><div id="directory-list"></div>
        <div class="toolbar"><button id="directory-select" class="primary" disabled>${this.t("选择此目录")}</button><button id="directory-cancel" class="quiet">${this.t("取消")}</button></div>
      </div>
      </div>
      <footer>Gear Zero ${this.delivery ? "Assistant" : "Sync"}${this.t(" · macOS 本机")}</footer></div></main></div>`;
    const on = (id: string, run: () => Promise<unknown>) => { const el = this.root.querySelector<HTMLElement>(`#${id}`); if (el) el.onclick = () => { void this.action(run); }; };
    on("nav-sync", async () => this.showPage("sync")); on("nav-settings", async () => this.showPage("sync"));
    this.sidebarCleanup = bindSidebar(this.root);
    on("open-help", () => this.call("open.help")); on("back-lobby", () => this.call("help.lobby"));
    this.el("cloud-picker").after(this.el("directory-picker"));
    if (!this.delivery) {
      const update = this.root.ownerDocument.createElement("details"); update.id = "download-update";
      const summary = this.root.ownerDocument.createElement("summary"); summary.textContent = this.t("用云端版本更新当前本地项目…");
      update.append(summary, this.el("pull")); this.el("cloud-picker").append(update);
    }
    this.el<HTMLSelectElement>("environment-select").onchange = () => { void this.switchEnvironment(); };
    this.el("environment-retry").onclick = () => { void this.switchEnvironment(); };
    on("connect", async () => { this.clearGames(this.t("连接后刷新游戏列表。")); const result = await this.call("auth.start"); this.el("device-code").textContent = this.t("在浏览器输入设备码：{0}", result.userCode); this.pollAuth(); });
    on("logout", async () => { this.clearGames(this.t("请先连接 Gear Zero。")); await this.call("auth.logout"); this.connected = false; this.playableUpload = false; if (this.state) this.render(this.state, this.active); this.el("account").textContent = this.t("尚未连接账号"); });
    on("workspace-choose", () => this.call("workspace.choose", { flow: this.flow === "download" ? "download" : "upload" }));
    on("upload-open", async () => { this.setFlow("upload"); await this.inspect(this.project); });
    on("cloud-open", async () => {
      this.setFlow("download"); this.notice("");
      this.el("cloud-picker").hidden = false; this.el("cloud-open").setAttribute("aria-expanded", "true");
      this.renderDownloadLocation(); await this.loadDownloadState(); await this.loadGames();
    });
    on("cloud-close", async () => { if (this.active || this.selecting || this.overwriteResolve) return; this.clearGames(""); this.el("cloud-picker").hidden = true; this.el("cloud-open").setAttribute("aria-expanded", "false"); this.setFlow("home"); });
    on("cloud-refresh", () => this.loadGames());
    on("cloud-download", () => this.download());
    for (const id of ["cloud-current", "cloud-new"]) this.el<HTMLInputElement>(id).onchange = () => this.renderDownloadLocation();
    this.el<HTMLInputElement>("cloud-name").oninput = () => { this.downloadFolderError = ""; this.renderDownloadLocation(); };
    this.el<HTMLInputElement>("cloud-search").oninput = () => this.renderGames();
    this.el<HTMLSelectElement>("cloud-games").onchange = () => this.selectGame();
    for (const id of ["mode-create", "mode-existing"]) this.el<HTMLInputElement>(id).onchange = () => {
      this.dirty = true;
      if (this.state) this.render(this.state, this.active);
      if (this.mode() === "existing" && !this.games.length) void this.action(() => this.loadGames());
    };
    on("existing-refresh", () => this.loadGames());
    this.el<HTMLSelectElement>("existing-game").onchange = () => { this.dirty = true; this.targetPublication = undefined; if (this.state) this.render(this.state, this.active); if (this.publicationChoices) void this.action(() => this.loadTargetPublication()); };
    on("refresh-publication", () => this.loadTargetPublication());
    this.el<HTMLInputElement>("custom-cover-file").onchange = () => void this.action(() => this.chooseCover());
    this.el<HTMLInputElement>("custom-cover-file").onclick = () => { this.el<HTMLInputElement>("custom-cover-file").value = ""; };
    on("custom-cover-save", () => this.saveCover());
    on("custom-cover-cancel", async () => { this.coverDraft = undefined; this.el<HTMLInputElement>("custom-cover-file").value = ""; });
    this.el("overwrite-confirm").onclick = () => this.finishOverwrite(true);
    this.el("overwrite-cancel").onclick = () => this.finishOverwrite(false);
    for (const id of ["title", "language", "description", "kind", "output", "content-language", "english-entry", "cover-mode", "cover-language", ...languages.map(([value]) => `supports-${value}`), ...languages.map(([value]) => `name-${value}`)]) {
      const input = this.root.querySelector<HTMLInputElement>(`#${id}`);
      if (!input) continue;
      input.oninput = () => {
        const title = this.el<HTMLInputElement>("title");
        if (id === "title") for (const [value] of languages) {
          const name = this.el<HTMLInputElement>(`name-${value}`);
          if (name.value === (title.dataset.previous || "") || value === this.el<HTMLSelectElement>("language").value) name.value = title.value;
        }
        title.dataset.previous = title.value;
        this.dirty = true;
        if (this.state) this.render(this.state, this.active);
      };
    }
    this.el<HTMLInputElement>("project").oninput = () => { this.manifest = undefined; if (this.state) this.render(this.state, this.active); };
    on("inspect", () => this.inspect(this.el<HTMLInputElement>("project").value.trim() || "."));
    on("browse", () => this.browse(this.project));
    on("directory-root", () => this.browse("."));
    on("directory-up", () => this.browse(this.directory.split("/").slice(0, -1).join("/") || "."));
    on("directory-select", () => this.inspect(this.directory));
    on("directory-cancel", async () => this.closeBrowser());
    on("configure", async () => { await this.configure(); this.notice(this.t("清单已确认，可以开始同步。")); });
    on("merge", async () => {
      if (!this.sourceMerge || this.delivery || !this.state?.head) return;
      await this.call("task.start", { action: "merge", expectedHead: this.state.head }); this.poll();
    });
    for (const direction of ["merge", "undo"] as const) on(direction === "merge" ? "merge-apply" : "merge-undo", async () => {
      const review = this.state?.cloudMerge;
      if (!this.sourceMerge || this.delivery || !review || !await this.confirmOverwrite(direction)) return;
      await this.call(direction === "merge" ? "merge.apply" : "merge.undo", { operationId: review.operationId, revision: review.revision });
    });
    for (const [id, action] of [["upload", "upload"], ["pull", "pull"], ["resume", "resume"], ["recapture", "recapture"]]) on(id, async () => {
      this.showPage("sync");
      if (action === "resume" && (this.state?.action === "merge" || this.state?.phase === "source-plan" && this.state.sourcePlan?.confirmed)) {
        await this.call("task.start", { action: "resume" }); this.poll(); return;
      }
      const direction = action === "pull" || action === "resume" && ["pull", "download"].includes(this.state?.action || "") ? "pull" : "upload";
      const retryFrozenScreenshot = action === "resume" && this.state?.operation && (this.state?.frozenUpload || this.state?.screenshot) && !["idle", "ready", "cancelled", "conflicts"].includes(this.state.phase);
      if (action !== "recapture" && !retryFrozenScreenshot && !await this.confirmOverwrite(direction)) return;
      if (!this.delivery && action === "upload") await this.configure();
      const mode = this.mode();
      await this.call("task.start", { action, mode,
        ...(mode === "existing" ? { gameId: this.state?.binding?.gameId || this.el<HTMLSelectElement>("existing-game").value } : {}),
        overwriteDirection: direction === "pull" ? "cloud_to_local" : "local_to_cloud", replaceSource: true,
      }); this.active = true; if (this.state) this.render(this.state, true); this.poll();
    });
    on("cancel", async () => { await this.call("task.cancel"); this.active = false; });
    on("excluded-stats", () => this.loadExcludedStats());
    for (const choice of ["local", "cloud", "manual"]) on(`scope-${choice}`, () => this.call("scope.confirm", { revision: this.state?.scope?.revision, path: this.el<HTMLSelectElement>("scope-file").value, choice, ...(choice === "manual" ? { content: this.el<HTMLTextAreaElement>("scope-editor").value } : {}) }));
    this.el<HTMLSelectElement>("scope-file").onchange = () => this.renderRuleConflict();
    on("source-plan-confirm", async () => {
      const project = this.project, environment = this.environmentRequest, operation = this.state?.operation, revision = this.state?.sourcePlan?.revision;
      const result = await this.call("scope.confirm", { sourcePlanRevision: revision });
      if (!result.confirmed || project !== this.project || environment !== this.environmentRequest || operation !== this.state?.operation || revision !== this.state?.sourcePlan?.revision) return;
      await this.call("task.start", { action: "resume", project }); this.poll();
    });
    on("scope-confirm", async () => {
      await this.call("scope.confirm", { revision: this.state?.scope?.revision });
      await this.call("task.start", { action: "resume" }); this.poll();
    });
    on("room", () => this.call("open.room"));
    on("open-result", () => this.call("open.room"));
    on("private-play", () => this.call("open.room", { target: "preview", versionId: this.state?.publication?.uploadedVersion?.id }));
    on("public-play", () => this.call("open.room", { target: "public" }));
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
    on("unbind", async () => { await this.call("project.unbind"); if (!this.delivery) await this.inspect(this.project); this.notice(this.t("本地绑定已解除，云端游戏保留。")); });
    await this.action(async () => {
      const status = await this.call("status");
      if (typeof status.selectedProject === "string") {
        this.project = status.selectedProject;
        this.el<HTMLInputElement>("project").value = this.project;
      }
      this.environment = status.server;
      this.account(status);
      if (status.selectedFlow === "upload" || status.selectedFlow === "download") { this.flow = status.selectedFlow; this.flowRequest = Number(status.flowRequest) || 0; this.requestedResult = typeof status.resultOperation === "string" ? status.resultOperation : undefined; if (this.flowRequest) await this.call("flow.ack", { flowRequest: this.flowRequest }); }
      if (!this.delivery && this.flow === "download") await this.loadDownloadState();
      if (this.delivery) {
        const task = await this.call("task.poll");
        if (!task.active) this.files(await this.call("project.inspect"));
      }
    });
    if (this.disposed) return;
    this.renderFlow();
    if (!this.delivery && this.flow === "upload") await this.action(() => this.inspect(this.project));
    if (!this.delivery && this.flow === "download") { this.el("cloud-picker").hidden = !!this.requestedResult && this.requestedResult === this.state?.operation && ["pull", "download"].includes(this.state.action || ""); await this.action(() => this.loadGames()); this.renderFlow(); }
    this.clockTimer = setInterval(() => this.renderProgress(), 1000);
    this.poll();
  }
  private async configure() {
    const mode = this.mode(), gameId = this.el<HTMLSelectElement>("existing-game").value;
    if (mode === "existing" && !this.state?.binding && !gameId) throw new Error(this.t("请选择要关联的 Gear Zero 项目。"));
    if (mode === "existing" && !this.state?.binding) {
      await this.checkCloudIdentity();
      if (!this.cloudIdentity || !this.games.some(game => game.gameId === gameId && !game.busy)) throw new Error(this.t("账号或目标已变化，请重新选择项目。"));
    }
    const title = !this.delivery && mode === "existing" ? this.state?.title || this.games.find(game => game.gameId === gameId)?.title || this.folderName() : this.el<HTMLInputElement>("title").value.trim();
    const language = this.el<HTMLSelectElement>("language").value;
    const presentation = { title, language,
      description: this.el<HTMLTextAreaElement>("description").value,
      localizedTitles: Object.fromEntries(languages.map(([value]) => [value, value === language ? title : this.el<HTMLInputElement>(`name-${value}`).value.trim() || title])),
    };
    const result = await this.call("project.configure", { ...(!this.delivery && this.state?.binding ? { title: this.state.title || title } : { title, presentation }),
      ...(!this.delivery ? { content: { language: this.el<HTMLSelectElement>("content-language").value,
        supportedLanguages: languages.filter(([value]) => this.el<HTMLInputElement>(`supports-${value}`).checked).map(([value]) => value),
        englishEntry: this.el<HTMLSelectElement>("english-entry").value },
        cover: { mode: this.el<HTMLSelectElement>("cover-mode").value, language: this.el<HTMLSelectElement>("cover-mode").value === "generate" ? this.el<HTMLSelectElement>("cover-language").value : null } } : {}),
      ...(this.delivery ? { build: { kind: this.el<HTMLSelectElement>("kind").value, outputDir: this.el<HTMLInputElement>("output").value } } : {}) });
    this.files(result);
    if (result.uploadBlocker) throw new Error(this.t(result.uploadBlocker.message));
    if (mode === "existing" && !this.state?.binding) await this.call("project.bind", { gameId });
    this.dirty = false;
    if (this.state) this.render(this.state, this.active);
  }
  private async loadTargetPublication() {
    const gameId = this.state?.binding?.gameId || this.el<HTMLSelectElement>("existing-game").value;
    if (!gameId || !this.connected || !this.publicationChoices) return;
    const identity = this.accountKey, project = this.project, operation = this.state?.operation, version = this.state?.lastPush?.versionId, request = ++this.publicationRequest;
    const result = await this.call("games.get", { gameId, ...(this.state?.lastPush?.versionId ? { versionId: this.state.lastPush.versionId } : {}) });
    if (this.disposed || request !== this.publicationRequest || operation !== this.state?.operation || version !== this.state?.lastPush?.versionId || identity !== this.accountKey || project !== this.project || gameId !== (this.state?.binding?.gameId || this.el<HTMLSelectElement>("existing-game").value)) return;
    this.targetPublication = result.publication as Publication | undefined;
    this.previewKey = JSON.stringify([this.accountKey, this.state?.projectId, this.targetPublication?.uploadedVersion?.id, this.targetPublication?.cover?.assetId, this.targetPublication?.publicCover?.assetId]);
    for (const cover of [this.targetPublication?.cover, this.targetPublication?.publicCover]) {
      if (cover?.dataUrl && cover.dataUrl.length < 1_000_000 && /^data:image\/jpeg;base64,[A-Za-z0-9+/=]+$/.test(cover.dataUrl)) this.coverPreviews.set(cover.assetId, cover.dataUrl);
    }
    if (this.state?.binding) this.state.publication = this.targetPublication;
    if (this.state) this.render(this.state, this.active);
  }
  private async chooseCover() {
    const file = this.el<HTMLInputElement>("custom-cover-file").files?.[0];
    if (!file) return;
    this.coverDraft = undefined;
    if (!file.size || file.size > 8 * 1024 * 1024 || !["image/png", "image/jpeg", "image/webp"].includes(file.type))
      throw new Error(this.t("请选择不超过 8 MiB 的 PNG、JPEG 或 WebP 图片。"));
    const target = this.coverTarget, expectedCoverId = this.state?.publication?.cover?.assetId || null;
    const dataUrl = await new Promise<string>((resolve, reject) => {
      const reader = new this.root.ownerDocument.defaultView!.FileReader();
      reader.onload = () => resolve(String(reader.result));
      reader.onerror = () => reject(new Error(this.t("无法读取图片，请重新选择。")));
      reader.readAsDataURL(file);
    });
    if (!this.disposed && target === this.coverTarget) this.coverDraft = { file, dataUrl, name: file.name, expectedCoverId };
  }
  private async saveCover() {
    const draft = this.coverDraft, gameId = this.state?.binding?.gameId, versionId = this.state?.publication?.uploadedVersion?.id;
    if (!this.connected || !draft || !gameId || !versionId || !this.customCoverUpload) return;
    const target = this.coverTarget;
    const expectedAccountId = JSON.parse(this.accountKey || "[]")[1];
    const bytes = new Uint8Array(await draft.file.arrayBuffer());
    if (this.disposed || target !== this.coverTarget) return;
    await this.call("cover.upload", { gameId, versionId, expectedAccountId, expectedCoverId: draft.expectedCoverId }, bytes);
    if (target !== this.coverTarget) return;
    this.coverDraft = undefined; this.el<HTMLInputElement>("custom-cover-file").value = "";
    this.notice(this.t("封面已保存，游戏的公开状态未改变。"));
    await this.loadTargetPublication();
  }
  private renderPublication() {
    const s = this.state;
    const result = s?.binding ? s.publication : this.mode() === "existing" ? this.targetPublication : undefined;
    const target = JSON.stringify([this.accountKey, this.project, s?.binding?.gameId, result?.uploadedVersion?.id]);
    if (target !== this.coverTarget) {
      this.coverTarget = target; this.coverDraft = undefined; this.el<HTMLInputElement>("custom-cover-file").value = "";
    }
    const canEditCover = !this.delivery && !!s?.binding && !!result?.uploadedVersion && ["ready", "idle"].includes(s.phase);
    this.el("custom-cover").hidden = !canEditCover;
    this.el("custom-cover-hint").textContent = !this.customCoverUpload ? this.t("当前云端尚未支持自定义封面；更新服务端后可用。") : result?.publishedVersion?.id === result?.uploadedVersion?.id
      ? this.t("PNG、JPEG 或 WebP，最大 8 MiB。保存会更新此版本的公开封面。")
      : this.t("PNG、JPEG 或 WebP，最大 8 MiB。只更新此私有版本，不会公开游戏。");
    const coverBusy = this.active || this.selecting || this.pendingActions > 0 || !this.connected || !this.customCoverUpload || !canEditCover;
    this.el<HTMLInputElement>("custom-cover-file").disabled = coverBusy;
    this.el<HTMLButtonElement>("custom-cover-save").disabled = coverBusy || !this.coverDraft;
    this.el<HTMLButtonElement>("custom-cover-cancel").disabled = coverBusy || !this.coverDraft;
    this.el("custom-cover-name").textContent = this.coverDraft?.name || "";
    const draftImage = this.el<HTMLImageElement>("custom-cover-preview");
    draftImage.hidden = !this.coverDraft;
    if (this.coverDraft) draftImage.src = this.coverDraft.dataUrl; else draftImage.removeAttribute("src");
    const chosen = this.el<HTMLSelectElement>("cover-mode").value;
    this.el("publication-options").hidden = this.delivery;
    this.el("cover-language-wrap").hidden = chosen !== "generate";
    const cover = result?.publicCover || result?.cover;
    const key = JSON.stringify([this.accountKey, s?.projectId, result?.uploadedVersion?.id, result?.cover?.assetId, result?.publicCover?.assetId]);
    if (this.publicationChoices && this.connected && result?.uploadedVersion && this.previewKey !== key) {
      this.previewKey = key;
      void this.loadTargetPublication().catch(() => {});
    }
    this.el("cover-choice-hint").textContent = !this.publicationChoices ? this.t("当前云端尚未支持封面选择；更新服务端后可用。")
      : chosen === "preserve" ? cover ? this.t("沿用现有封面 · 语言：{0}", cover.language || this.t("未知")) : this.t("首次上传没有封面时，云端会生成新封面。")
      : chosen === "generate" ? this.t("上传后按所选语言标题生成；结果显示在下方。") : this.t("使用本轮真实游戏截图替换封面；结果显示在下方。");
    const url = (path?: string) => {
      if (!path || !this.environment) return "";
      try { const value = new URL(path, this.environment); return value.origin === new URL(this.environment).origin && ["https:", "http:"].includes(value.protocol) ? value.href : ""; } catch { return ""; }
    };
    for (const [id, value] of [["cover-preview", chosen === "preserve" ? cover : null], ["result-cover", result?.cover]] as const) {
      const img = this.el<HTMLImageElement>(id), src = value ? this.coverPreviews.get(value.assetId) || "" : "";
      img.hidden = !src;
      if (src && img.src !== src) img.src = src;
      if (!src) img.removeAttribute("src");
    }
    this.el("publication-result").hidden = this.delivery || !s?.binding || !result?.uploadedVersion || !["ready", "idle"].includes(s.phase);
    this.el("publication-versions").textContent = result?.uploadedVersion ? this.t("已上传：Version {0} · 当前公开：{1}", result.uploadedVersion.number, result.publishedVersion ? `Version ${result.publishedVersion.number}` : this.t("尚未公开发布")) : "";
    const check = s?.languageCheck?.operationId === s?.operation ? s?.languageCheck : null;
    this.el("publication-language").textContent = this.t("默认内容语言：{0} · 英文入口：{1}", result?.english?.contentLanguage || this.t("未知"), check?.entry ? `${check.entry} · ${this.t(check.ready ? "加载通过" : "未通过")}` : result?.english?.entry || this.t("未声明"));
    this.el("publication-cover-status").textContent = result?.cover ? this.t("实际封面 · 语言：{0}；上传成功不等于公开发布。", result.cover.language || this.t("未知")) : this.t("游戏已上传，封面尚未就绪；生成失败不影响源码和试玩。");
    for (const [id, path] of [["private-play", result?.previewUrl], ["public-play", result?.pageUrl]] as const) {
      const button = this.el<HTMLButtonElement>(id); button.hidden = !url(path);
      button.disabled = this.active || this.pendingActions > 0 || !this.connected;
    }
  }
  private setFlow(flow: "home" | "upload" | "download") {
    if (this.delivery) return;
    this.flow = flow;
    if (!this.el("directory-picker").hidden) this.closeBrowser();
    this.renderProgress(); this.renderFlow();
    this.poll();
  }
  private renderFlow() {
    if (this.delivery) return;
    const upload = this.flow === "upload", download = this.flow === "download";
    const shell = this.root.querySelector<HTMLElement>(".app-shell")!;
    shell.dataset.flow = this.flow;
    shell.dataset.projectReady = String(!!this.state && !this.projectError);
    for (const [id, selected] of [["upload-open", upload], ["cloud-open", download]] as const) {
      this.el(id).setAttribute("aria-pressed", String(selected));
      this.el<HTMLButtonElement>(id).disabled = this.active || this.selecting || this.pendingActions > 0 || !!this.overwriteResolve;
    }
    if (!download) this.el("cloud-picker").hidden = true;
    this.el("cloud-open").setAttribute("aria-expanded", String(!this.el("cloud-picker").hidden));
    this.el("upload-blocker").hidden = !upload || !this.uploadBlocker;
    this.el("project-error").textContent = upload ? this.projectError : "";
    this.renderDownloadLocation();
    if (!this.state || !this.manifest?.files) this.el<HTMLButtonElement>("upload").disabled = true;
    this.el("sync-operations").hidden = this.flow === "home" || !!this.state?.binding?.helpRequestId || download && !["download", "pull"].includes(this.state?.action || "") && !this.overwriteResolve;
    for (const id of ["resume", "cancel"]) this.el(id).hidden ||= this.el<HTMLButtonElement>(id).disabled;
    this.el<HTMLButtonElement>("cloud-close").disabled = this.active || this.selecting || !!this.overwriteResolve;
    this.el("connect").hidden = this.connected;
    this.el("logout").hidden = !this.connected;
    this.el("game-title-label").hidden = !!this.state?.binding || this.mode() === "existing";
    this.el("title-source").hidden = this.el("game-title-label").hidden;
    this.el("advanced").hidden = this.el("game-title-label").hidden;
    this.el<HTMLButtonElement>("workspace-choose").disabled = this.active || this.selecting || this.pendingActions > 0 || !!this.overwriteResolve;
    if (this.state?.binding) this.el("pull").textContent = this.t("下载 {0} 的最新源码（覆盖本地）", this.state.binding.title || this.state.binding.gameId);
    this.el("pull").hidden ||= !download || !this.state?.binding || this.state.action === "download" && !this.state.head;
    this.el("pull-hint").hidden = true;
    this.el("download-update").hidden = !this.state?.binding || !download;
  }
  private environmentControls() {
    const busy = this.active || this.selecting || this.pendingActions > 0;
    this.el<HTMLSelectElement>("environment-select").disabled = busy;
    this.el<HTMLButtonElement>("environment-retry").hidden = this.environmentReady;
    this.el<HTMLButtonElement>("environment-retry").disabled = busy;
  }
  private account(status: Reply) {
    if (typeof status.connected === "boolean") { this.connected = status.connected; this.playableUpload = status.playableUpload === true; }
    const select = this.el<HTMLSelectElement>("environment-select");
    if (status.server && ![...select.options].some(o => o.value === status.server)) { const option = this.root.ownerDocument.createElement("option"); option.value = status.server; option.textContent = "PR Preview"; select.append(option); }
    this.el("environment").textContent = String(status.server);
    this.el<HTMLSelectElement>("environment-select").value = status.server ?? "";
    this.el("account").textContent = status.connected ? this.t("已连接：{0}", status.name ?? "Gear Zero") : this.t("尚未连接账号");
  }
  private async switchEnvironment(environment = this.el<HTMLSelectElement>("environment-select").value, project = this.project, restoreFocus = true) {
    const select = this.el<HTMLSelectElement>("environment-select");
    if (select.disabled || this.environmentReady && environment === this.environment && project === this.project) { select.value = this.environment ?? ""; return; }
    this.environment = environment; this.environmentReady = false; ++this.environmentRequest;
    this.projectError = ""; this.downloadFolderError = "";
    this.uploadBlocker = undefined; this.manifest = undefined; this.excludedStats = undefined; ++this.statsRequest;
    this.project = project; this.localPath = undefined; this.el<HTMLInputElement>("project").value = project;
    clearTimeout(this.timer); clearTimeout(this.authTimer);
    this.clearGames(this.t("环境已切换，请刷新游戏列表。"));
    if (!this.el("directory-picker").hidden) this.closeBrowser();
    this.selecting = true; this.changesPending = false; this.pollError = "";
    this.account({ server: this.environment });
    this.el("device-code").textContent = "";
    this.el("diagnostic-info").hidden = true;
    this.el("diagnostic-info").textContent = "";
    this.el("files").replaceChildren(); this.el("changes").textContent = "";
    this.el("file-summary").textContent = this.t("检查项目后查看源码清单");
    this.render({ projectId: "", title: "", server: this.environment, configured: false,
      build: { kind: "static", outputDir: "." }, phase: "idle", log: [], conflicts: [] }, false, true);
    await this.action(async () => {
      const status = await this.call("status"); this.account(status);
      if (!this.delivery && this.flow !== "upload") {
        this.environmentReady = status.environmentSelection === true;
        if (this.flow === "download") await this.loadDownloadState();
        return;
      }
      const task = await this.call("task.poll");
      if (!task.state) throw new Error(this.t("无法读取环境状态，请重试。"));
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
    if (!this.delivery) { this.renderFlow(); return; }
    this.root.querySelectorAll<HTMLElement>("[data-page]").forEach(el => { el.hidden = el.dataset.page !== page; });
    for (const name of ["sync", "settings"]) this.el(`nav-${name}`).classList.toggle("active", name === page);
    const title = page === "settings" ? this.t("项目设置") : this.delivery ? this.t("交付与回传") : this.t("源码同步");
    this.el("page-title").textContent = title; this.el("breadcrumb").textContent = title;
    this.el("page-description").textContent = page === "settings" ? this.t("管理项目来源与同步设置。") : this.delivery ? this.t("完成本地修改，回传源码与私有试玩。") : this.t("构建并上传可试玩的游戏，让本地源码与 Gear Zero 保持同步。");
    const main = this.root.querySelector<HTMLElement>("main")!;
    if (main.inert) { main.inert = false; this.el("menu-open").focus(); }
    this.root.querySelector(".sidebar")!.classList.remove("sidebar-open"); this.el("menu-scrim").hidden = true; this.el("menu-open").setAttribute("aria-expanded", "false");
  }
  private clearGames(message: string) {
    ++this.cloudRequest;
    ++this.publicationRequest;
    this.targetPublication = undefined; this.previewKey = ""; this.coverPreviews.clear();
    this.games = []; this.cloudIdentity = undefined;
    this.el("cloud-games").replaceChildren(); this.el("cloud-detail").textContent = "";
    this.el<HTMLButtonElement>("cloud-download").disabled = true;
    this.el("cloud-status").textContent = message;
    this.el("existing-status").textContent = message;
    this.el("existing-game").replaceChildren();
    if (this.state) this.render(this.state, this.active);
  }
  private async checkCloudIdentity() {
    const identity = this.cloudIdentity, request = this.cloudRequest;
    try {
      const status = await this.call("status");
      if (request !== this.cloudRequest || this.disposed) return;
      if (!this.delivery && !this.active && !this.selecting && !this.pendingActions && !this.overwriteResolve && Number(status.flowRequest) > this.flowRequest && (status.selectedFlow === "upload" || status.selectedFlow === "download")) {
        const flowRequest = Number(status.flowRequest);
        await this.call("flow.ack", { flowRequest });
        if (request !== this.cloudRequest || this.disposed || this.active || this.selecting || this.pendingActions || this.overwriteResolve) return;
        this.flowRequest = flowRequest;
        this.requestedResult = typeof status.resultOperation === "string" ? status.resultOperation : undefined;
        if (status.selectedProject !== this.project) {
          this.state = undefined; this.uploadBlocker = undefined; this.localPath = undefined; this.dirty = false;
          this.downloadFolderError = ""; this.projectError = ""; this.manifest = undefined; this.excludedStats = undefined; ++this.statsRequest;
        }
        if (typeof status.selectedProject === "string") { this.project = status.selectedProject; this.el<HTMLInputElement>("project").value = this.project; }
        this.setFlow(status.selectedFlow);
        if (typeof status.focusEnvironment === "string" && status.focusEnvironment !== this.environment) await this.switchEnvironment(status.focusEnvironment);
        if (this.disposed) return;
        if (this.flow === "upload") await this.action(() => this.inspect(this.project));
        else { await this.loadDownloadState(); if (this.disposed) return; this.el("cloud-picker").hidden = !!this.requestedResult && this.requestedResult === this.state?.operation && ["pull", "download"].includes(this.state.action || ""); if (!this.active) await this.loadGames(); this.renderFlow(); }
        return;
      }
      if (request !== this.cloudRequest || this.disposed) return;
      if (identity && (!status.connected || status.server !== identity.server || status.accountId !== identity.accountId)) {
        this.clearGames(this.t("账号或环境已变化，请刷新游戏列表。"));
        this.el("environment").textContent = String(status.server);
        this.el("account").textContent = status.connected ? this.t("已连接：{0}", status.name ?? "Gear Zero") : this.t("尚未连接账号");
      }
    } catch (error) { if (request === this.cloudRequest && !this.disposed) this.clearGames(String(error)); }
  }
  private async loadDownloadState() {
    try { const result = await this.call("task.poll"); if (result.state) this.render(result.state, result.active ?? false); this.downloadFolderError = ""; if (result.active && !["pull", "download"].includes(result.state?.action || "")) this.setFlow("upload"); }
    catch (error) {
      if (/No such file or directory|os error 2/.test(String(error))) this.downloadFolderError = this.t("下载目录不存在，请选择其他本地目录。");
      // Download does not depend on a readable upload project or manifest.
    }
    this.renderFlow();
  }
  private async loadGames() {
    if (this.active || this.selecting) return;
    this.clearGames(this.t("正在加载当前账号的游戏…"));
    const request = this.cloudRequest;
    try {
      const result = await this.call("games.list");
      if (this.disposed || request !== this.cloudRequest) return;
      const status = await this.call("status");
      if (this.disposed || request !== this.cloudRequest) return;
      this.el("environment").textContent = String(status.server);
      this.el("account").textContent = status.connected ? this.t("已连接：{0}", status.name ?? "Gear Zero") : this.t("尚未连接账号");
      if (!status.connected || !result.accountId || status.accountId !== result.accountId || status.server !== result.server) throw new Error(this.t("账号或环境已变化，请刷新游戏列表。"));
      if (!result.items || !result.server) throw new Error(this.t("当前服务器尚不支持游戏列表，请更新后重试。"));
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
      option.textContent = `${game.title} · ${game.engine === "godot" ? "Godot" : "Web"}${game.busy ? this.t(" · 云端忙碌") : !game.hasSource ? this.t(" · 暂无源码") : ""}`;
      select.append(option);
    }
    const existing = this.el<HTMLSelectElement>("existing-game"), selected = existing.value;
    const placeholder = this.root.ownerDocument.createElement("option"); placeholder.value = ""; placeholder.textContent = this.t("请选择要关联的项目");
    existing.replaceChildren(placeholder, ...this.games.filter(game => !game.busy).map(game => {
      const option = this.root.ownerDocument.createElement("option"); option.value = game.gameId; option.textContent = `${game.title} · ${game.gameId}`; return option;
    }));
    existing.value = selected;
    this.el("existing-status").textContent = this.games.length ? this.t("关联只保存目标；点击上传或拉取并确认后才覆盖源码。") : this.t("当前环境没有可编辑的游戏。");
    if (this.state) this.render(this.state, this.active);
    select.selectedIndex = -1;
    this.el("cloud-status").textContent = games.length ? this.t("{0} 个游戏 · 请选择要下载的游戏", games.length) : this.games.length ? this.t("没有匹配的游戏。") : this.t("当前环境没有可编辑的游戏。");
    this.selectGame();
  }
  private selectGame(updateName = true) {
    const game = this.games.find(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value);
    this.el("cloud-detail").textContent = game ? this.t("更新于 {0}{1}", new Date(game.updatedAt).toLocaleString(this.locale), game.busy ? this.t(" · 等待云端任务结束后刷新。") : !game.hasSource ? this.t(" · 完成一次云端开发后再下载。") : this.t(" · 下载后仍关联此游戏。")) : "";
    if (game && updateName) this.el<HTMLInputElement>("cloud-name").value = `${game.title.normalize("NFKC").replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "").slice(0, 48) || "game"}-${game.gameId.slice(-8)}`;
    this.renderDownloadLocation();
  }
  private downloadTarget() {
    const parent = this.project.trim() || ".";
    const name = this.el<HTMLInputElement>("cloud-name").value.trim();
    return this.el<HTMLInputElement>("cloud-current").checked ? parent : parent === "." ? name : `${parent}/${name}`;
  }
  private renderDownloadLocation() {
    const current = this.el<HTMLInputElement>("cloud-current").checked;
    const busy = this.active || this.selecting || this.pendingActions > 0 || !!this.overwriteResolve;
    this.el<HTMLInputElement>("cloud-current").disabled = busy || !this.emptyDirectoryDownload;
    this.el<HTMLInputElement>("cloud-new").disabled = busy;
    this.el("cloud-name-wrap").hidden = current;
    const target = this.downloadTarget();
    this.el("cloud-target").textContent = this.t("目标路径（工作区内）：{0}", this.workspacePath ? target === "." ? this.workspacePath : `${this.workspacePath.replace(/\/$/, "")}/${target}` : target === "." ? this.workspaceLabel() : target || "—");
    this.el("cloud-location-hint").textContent = this.downloadFolderError || (!this.emptyDirectoryDownload ? this.t("直接下载到空目录需要更新 Gear Cadre。") : "");
    this.el<HTMLButtonElement>("cloud-download").disabled = busy || !!this.downloadFolderError || !this.environmentReady || current && !this.emptyDirectoryDownload || !this.cloudIdentity || !this.games.some(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value && game.hasSource && !game.busy);
  }
  private async download() {
    if (this.active || this.selecting || !this.cloudIdentity) return;
    const game = this.games.find(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value);
    if (!game || game.busy || !game.hasSource) return;
    const name = this.el<HTMLInputElement>("cloud-name").value.trim();
    const existing = this.el<HTMLInputElement>("cloud-current").checked;
    if (existing && !this.emptyDirectoryDownload) throw new Error(this.t("直接下载到空目录需要更新 Gear Cadre。"));
    if (!existing && (!name || name === "." || name === ".." || /[/\\]/.test(name))) throw new Error(this.t("请输入单个新目录名称。"));
    const project = this.downloadTarget();
    this.selecting = true; clearTimeout(this.timer);
    this.el<HTMLButtonElement>("cloud-download").disabled = true;
    if (this.state) this.render(this.state, this.active);
    try {
      if (existing) {
        const status = await this.call("status");
        if (status.emptyDirectoryDownload !== true) throw new Error(this.t("直接下载到空目录需要更新 Gear Cadre。"));
        if (!this.cloudIdentity) throw new Error(this.t("账号或环境已变化，请刷新游戏列表。"));
      }
      const result = await this.call("task.start", { action: "download", project, ...(existing ? { existing: true } : {}), gameId: game.gameId, ...this.cloudIdentity });
      if (this.disposed) return;
      if (!result.state) throw new Error(this.t("无法读取下载任务，请刷新项目状态。"));
      this.manifest = undefined; this.excludedStats = undefined; ++this.statsRequest;
      this.project = project; this.projectError = ""; this.localPath = result.path;
      this.el<HTMLInputElement>("project").value = project;
      this.el("cloud-picker").hidden = true; this.el("cloud-open").setAttribute("aria-expanded", "false");
      this.changesPending = true;
      this.render(result.state, result.active ?? true, true);
    } finally {
      this.selecting = false;
      if (!this.disposed) { if (this.state) this.render(this.state, this.active); this.selectGame(false); this.poll(); }
    }
  }
  private closeBrowser() {
    ++this.directoryRequest;
    this.el("directory-picker").hidden = true;
    this.el("browse").setAttribute("aria-expanded", "false");
    this.el("browse").focus();
  }
  private async browse(path: string) {
    if (this.active || this.selecting) return;
    const request = ++this.directoryRequest;
    this.el("directory-picker").hidden = false;
    this.el("browse").setAttribute("aria-expanded", "true");
    this.el("directory-path").textContent = path === "." ? this.workspaceLabel() : path;
    this.el("directory-status").textContent = this.t("正在读取目录…");
    this.el("directory-list").replaceChildren();
    for (const id of ["directory-select", "directory-up", "directory-root"]) this.el<HTMLButtonElement>(id).disabled = true;
    try {
      const result = await this.call("project.directories", { path });
      if (this.disposed || request !== this.directoryRequest) return;
      if (!result.directories) throw new Error(this.t("无法浏览目录，请更新 Gear Cadre 后重试。"));
      this.directory = path;
      this.el("directory-root").textContent = this.workspaceLabel();
      this.el("directory-path").textContent = path === "." ? this.el("directory-root").textContent : path;
      this.el("directory-status").textContent = result.truncated ? this.t("仅显示前 1000 个目录，可手动输入项目路径。") : result.directories.length ? this.t("打开文件夹后，点击“选择此目录”。") : this.t("没有子目录，可以选择当前目录。");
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
    this.projectError = "";
    const previousManifest = this.manifest, previousStats = this.excludedStats;
    this.selecting = true; this.manifest = undefined; this.excludedStats = undefined; ++this.statsRequest;
    clearTimeout(this.timer);
    if (this.state) this.render(this.state, this.active);
    try {
      const selected = await this.call("task.poll", { project });
      if (this.disposed) return;
      if (!selected.state) throw new Error(this.t("无法读取项目状态。"));
      if (this.project !== project) { this.uploadBlocker = undefined; this.dirty = false; }
      this.project = project; this.localPath = selected.path;
      this.changesPending = false;
      this.render(selected.state, selected.active ?? false);
      this.el("files").replaceChildren();
      this.el("changes").textContent = "";
      if (!this.delivery && selected.state.binding?.helpRequestId) { this.showPage("sync"); return; }
      this.showPage("sync");
      if (this.active) { this.el("file-summary").textContent = this.t("任务进行中，完成后可检查源码清单。"); this.changesPending = true; return; }
      this.el("file-summary").textContent = this.t("正在检查项目…");
      this.el("upload-hint").textContent = this.t("正在检查项目，请稍候…");
      const result = await this.call("project.inspect");
      if (this.disposed) return;
      if (result.state) this.render(result.state, result.active ?? false, !selected.state.presentation && !!result.state.presentation);
      this.files(result);
    } catch (error) {
      if (this.project !== project) { this.manifest = previousManifest; this.excludedStats = previousStats; }
      if (!this.disposed) {
        const detail = error instanceof Error ? error.message : String(error);
        if (this.project !== project) this.notice(detail);
        else {
          const missing = /No such file or directory|os error 2/.test(detail);
          this.projectError = missing ? this.t("无法读取本地目录 {0}。请重新选择目录。{1}", project, detail) : detail;
          this.el("file-summary").textContent = this.projectError;
          if (missing) this.el("project-name").textContent = this.t("请选择本地目录");
        }
      }
      if (this.delivery) throw error;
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
    if ("sourcePlan" in result) this.sourcePlan = result.sourcePlan;
    if (result.files) this.projectError = "";
    if (result.files) this.manifest = result;
    if ("uploadBlocker" in result || result.files) {
      this.uploadBlocker = result.uploadBlocker;
      if (this.state) this.render(this.state, this.active);
    }
    if (this.uploadBlocker) {
      this.manifest = undefined; this.excludedStats = undefined; ++this.statsRequest;
      this.el("file-summary").textContent = this.t(this.uploadBlocker.message);
      this.el("files").replaceChildren(); this.el("changes").textContent = "";
      this.el("ignore-rules").textContent = this.t(this.uploadBlocker.message);
      this.el("excluded").textContent = this.t("请先修复清单检查错误，再确认上传范围。");
      this.el("excluded-stats").hidden = true; this.el("excluded-size").textContent = "";
      return;
    }
    if (!result.files) return;
    if (result.localChanges === null) this.el("changes").textContent = this.t("当前仅检查路径与大小；确认上传计划前不计算内容改动。");
    else if (typeof result.localChanges === "number") this.el("changes").textContent = this.t("当前未同步改动：本地 {0} 个文件 · {1}", result.localChanges, result.cloudChanged ? this.t("云端也有变化，上传或拉取时将按所选方向完整覆盖") : this.t("云端自上次同步后无新版本"));
    this.el("file-summary").textContent = this.t("{0} 个源码文件 · {1}", result.files.length, fileSize(result.files.reduce((n, f) => n + f.size, 0)));
    const files = result.gitignores && typeof result.gitignores === "object" ? Object.keys(result.gitignores) : [];
    this.el("ignore-rules").textContent = files.length ? Object.entries(result.gitignores as Record<string, string>).map(([path, rules]) => `${path}
${rules}`).join("\n\n") : this.t("项目尚未配置 .gitignore。可在项目中添加规则，下一次同步时确认范围。");
    this.el("excluded").textContent = files.length ? this.t("源码遵循 {0}；排除文件保留在本地。", files.join(this.locale === "zh-CN" ? "、" : ", ")) : this.t("未发现 .gitignore；仅使用内置安全排除规则。无需创建 Git 仓库。");
    this.el("excluded-stats").hidden = false;
    this.el("excluded-size").textContent = "";
    const list = this.el("files"); list.replaceChildren();
    void this.loadExcludedStats();
    if (this.state) this.render(this.state, this.active);
    for (const file of result.files) { const li = this.root.ownerDocument.createElement("li"); li.textContent = `${file.path}  ·  ${(file.size / 1024).toFixed(1)} KiB`; list.append(li); }
  }
  private async loadExcludedStats() {
    const request = ++this.statsRequest, project = this.project;
    this.el("excluded-size").textContent = this.t("正在统计排除文件…");
    try {
      const result = await this.call("project.excludedStats");
      if (this.disposed || request !== this.statsRequest || project !== this.project) return;
      this.excludedStats = typeof result.excludedFiles === "number" ? { files: result.excludedFiles, truncated: result.truncated === true } : undefined;
      this.el("excluded-size").textContent = this.excludedStats ? this.t("{0}{1} 个排除文件 · {2} MiB（保留在本地{3}）", this.excludedStats.truncated ? this.t("至少 ") : "", this.excludedStats.files, ((Number(result.bytes) || 0) / 1048576).toFixed(2), result.unreadable === true ? this.t("；部分排除内容无法读取，统计为下限") : "") : this.t("排除文件数量暂不可用，可重新统计。");
    } catch (error) {
      if (this.disposed || request !== this.statsRequest || project !== this.project) return;
      this.excludedStats = undefined; this.el("excluded-size").textContent = this.t("无法统计排除文件：{0}", error instanceof Error ? error.message : String(error));
    }
    this.el("excluded-stats").hidden = !!this.excludedStats;
    if (this.state) this.render(this.state, this.active);
  }
  private renderSourcePlan(state: State, active: boolean) {
    const reviewing = state.phase === "source-plan" && !!state.sourcePlan;
    const plan = reviewing ? state.sourcePlan?.plan : this.sourcePlan;
    this.el("source-plan-review").hidden = !plan;
    if (!plan) return;
    this.el("source-plan-summary").textContent = this.t("包含 {0} 个文件 · {1}；留在本机 {2} 个文件 · {3}。", plan.taken.length, fileSize(plan.bytes), plan.heldBack.length, fileSize(plan.heldBack.reduce((n, f) => n + f.bytes, 0)));
    const entries = (files: { path: string; bytes: number }[]) => files.map(f => `${f.path} · ${fileSize(f.bytes)}`).join("\n") || this.t("无");
    this.el("source-plan-taken").textContent = entries(plan.taken);
    this.el("source-plan-held").textContent = entries(plan.heldBack);
    this.el<HTMLDetailsElement>("source-plan-held-details").open = reviewing && plan.heldBack.length > 0;
    this.el("source-plan-reserved").textContent = this.t("保留的云端源码：{0} 个文件 · {1}。新增构建配置文件：{2}。上传会替换云端源码；构建设置不新增源码文件。", plan.carried.length, fileSize(plan.carried.reduce((n, f) => n + f.bytes, 0)), plan.recipeBytes == null ? this.t("无") : fileSize(plan.recipeBytes));
    this.el("source-plan-blocker").textContent = plan.over ? this.t("上传受阻：必要源码超过{0}限制（上限 {1}）。{2} 个文件 · {3}。最大的文件：{4}。请调整项目或明确排除规则，取消后重新检查。", this.t(plan.over.limit === "file" ? "单文件大小" : plan.over.limit === "bytes" ? "总大小" : "文件数"), plan.over.allowed, plan.over.files, fileSize(plan.over.bytes), entries(plan.over.largest)) : "";
    this.el("source-plan-confirm").hidden = !reviewing || !!state.sourcePlan?.confirmed;
    this.el<HTMLButtonElement>("source-plan-confirm").disabled = active || !!plan.over || this.selecting || this.pendingActions > 0 || !this.connected;
    this.el<HTMLButtonElement>("resume").disabled ||= reviewing && (!state.sourcePlan?.confirmed || !!plan.over);
    if (reviewing) for (const id of ["upload", "pull", "configure", "unbind", "merge"]) {
      const button = this.root.querySelector<HTMLButtonElement>(`#${id}`); if (button) button.disabled = true;
    }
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
    this.el("scope-diff").textContent = this.t("本地：\n{0}\n\n云端：\n{1}", scope.local.files[path] ?? this.t("已删除或未设置"), scope.cloud.files[path] ?? this.t("已删除或未设置"));
  }
  private renderLocalResult() {
    const state = this.state;
    const visible = !!state && !this.active && !this.selecting && state.phase === "ready"
      && ["pull", "download"].includes(state.action || "") && !state.error && !state.recoveryRequired
      && (!state.localApplyStatus || state.localApplyStatus === "applied");
    this.el("local-sync-result").hidden = !visible;
    if (!visible) { this.renderedLocalResult = ""; return; }
    const result = state.localSyncResult && state.localSyncResult.operationId === state.operation && state.localSyncResult.action === state.action ? state.localSyncResult : undefined;
    const key = JSON.stringify([state.projectId, state.server, state.accountId, state.operation, state.action, state.head, this.localPath, result?.operationId, result?.completedAt]);
    if (key === this.renderedLocalResult) return;
    this.renderedLocalResult = key;
    const label = state.action === "download" ? "下载" : "拉取";
    this.el("local-result-title").textContent = this.t(`本次${label}结果`);
    this.el("local-sync-result").setAttribute("aria-label", this.t(`本次${label}结果`));
    const counts = result?.changes;
    const total = counts ? counts.added.length + counts.modified.length + counts.deleted.length : 0;
    this.el("local-result-summary").textContent = !counts ? this.t(`${label}完成，历史变更明细未记录`)
      : total === 0 ? this.t(`${label}完成，文件已一致，无需修改`)
      : this.t(`${label}完成：新增 {0}、修改 {1}、删除 {2}`, counts.added.length, counts.modified.length, counts.deleted.length);
    this.el("local-result-target").textContent = this.t("云端 → 本地 · {0}", result?.path || this.localPath || this.folderName());
    this.el("local-result-version").textContent = this.t("云端版本：{0}{1}", result?.head || state.head || this.t("未记录"), result ? this.t(" · 完成于 {0}", new Date(result.completedAt).toLocaleString(this.locale)) : "");
    const details = this.el<HTMLDetailsElement>("local-result-details");
    details.hidden = !total; details.open = false;
    const files = this.el("local-result-files"); files.replaceChildren();
    for (const [kind, title] of [["added", "新增"], ["modified", "修改"], ["deleted", "删除"]] as const) {
      if (!counts?.[kind].length) continue;
      const heading = this.root.ownerDocument.createElement("h4"); heading.textContent = this.t("{0}（{1}）", this.t(title), counts[kind].length);
      const list = this.root.ownerDocument.createElement("ul");
      for (const path of counts[kind]) { const item = this.root.ownerDocument.createElement("li"); item.textContent = path; list.append(item); }
      files.append(heading, list);
    }
  }
  private render(state: State, active: boolean, refreshConfig = false) {
    const uploadCompleted = ["push", "upload"].includes(state.action || "") && state.phase === "ready" && (this.state?.phase !== "ready" || this.state?.operation !== state.operation);
    const changed = refreshConfig || (!this.delivery && !!this.state?.binding !== !!state.binding) || (!this.dirty && !this.state?.presentation && !!state.presentation) || this.state?.server !== state.server || this.state?.projectId !== state.projectId || (state.action === "download" && state.phase === "ready" && this.state?.phase !== "ready");
    const attentionChanged = state.phase !== this.state?.phase || state.operation !== this.state?.operation || state.recoveryRequired !== this.state?.recoveryRequired;
    if (this.overwriteResolve && this.overwriteIdentity !== this.consentIdentity(state)) this.finishOverwrite(false);
    this.state = state; this.active = active;
    this.renderLocalResult();
    const merge = state.cloudMerge;
    const mergeBusy = active || this.selecting || this.pendingActions > 0 || !!this.overwriteResolve || !this.environmentReady || !this.connected;
    this.el("merge").hidden = this.delivery || !this.sourceMerge || !!state.binding?.helpRequestId;
    this.el<HTMLButtonElement>("merge").disabled = mergeBusy || !state.binding || !state.head || !!state.recoveryRequired || !!state.serverJob || state.phase === "scope";
    this.el("merge-review").hidden = this.delivery || !this.sourceMerge || !merge;
    this.el("merge-state").textContent = merge ? this.t(merge.phase === "applied" ? "合并已应用；云端未变化。" : merge.phase === "undone" ? "合并已撤销；已恢复合并前的本地源码与基础版本。" : "本地源码未变化。请先解决冲突并检查文件列表。") : "";
    this.el("merge-summary").textContent = merge ? this.t("新增 {0} · 修改 {1} · 删除 {2}", merge.changes.added.length, merge.changes.modified.length, merge.changes.deleted.length) : "";
    this.el("merge-versions").textContent = merge ? `${merge.base} → ${merge.head}` : "";
    this.el("merge-apply").hidden = merge?.phase !== "review";
    this.el<HTMLButtonElement>("merge-apply").disabled = mergeBusy || state.conflicts.length > 0 || state.phase !== "merge-review";
    this.el("merge-undo").hidden = merge?.phase !== "applied";
    this.el<HTMLButtonElement>("merge-undo").disabled = mergeBusy || !!state.recoveryRequired;
    const mergeFiles = this.el("merge-files");
    if (mergeFiles.dataset.revision !== merge?.revision) {
      mergeFiles.replaceChildren(); mergeFiles.dataset.revision = merge?.revision;
      for (const kind of ["added", "modified", "deleted"] as const) for (const path of merge?.changes[kind] || []) {
        const li = this.root.ownerDocument.createElement("li"); li.textContent = `${this.t({added:"新增",modified:"修改",deleted:"删除"}[kind])}: ${path}`; mergeFiles.append(li);
      }
    }
    if (changed) this.dirty = false;
    const migrated = !this.delivery && !!state.binding?.helpRequestId;
    this.el("help-migration").hidden = !migrated;
    this.el("sync-operations").hidden = migrated;
    this.el<HTMLButtonElement>("nav-settings").disabled = migrated;
    if (migrated && !this.root.querySelector<HTMLElement>('[data-page="settings"]')!.hidden) this.showPage("sync");
    this.environmentControls();
    const binding = this.selecting ? undefined : state.binding;
    const pendingDownload = state.action === "download" && !state.head;
    const bindingStatus = this.selecting ? this.t("正在读取关联状态…") : binding ? pendingDownload ? this.t("下载未完成 · 尚未完成关联") : this.t("已关联 Gear Zero 游戏") : this.t("未关联 Gear Zero 游戏");
    if (this.el("binding-status").textContent !== bindingStatus) this.el("binding-status").textContent = bindingStatus;
    this.el("binding-name").hidden = !binding;
    this.el("binding-name").textContent = binding?.title || (binding ? this.t("云端游戏名称待刷新") : "");
    this.el("binding-detail").textContent = this.selecting ? "" : binding ? this.t("游戏 ID：{0} · 环境：{1} · 本地目录：{2}{3}", binding.gameId, this.t(environments.find(([url]) => url === state.server)?.[1] || "PR Preview"), this.folderName(), pendingDownload ? this.t(" · 请继续下载，完成后即可同步。") : "") : this.t("本地目录：{0} · 选择下方目标，首次上传后保存私有源码版本。", this.folderName());
    if (changed) {
      const title = this.el<HTMLInputElement>("title"); title.value = state.title; title.dataset.previous = state.title;
      this.el<HTMLSelectElement>("language").value = state.presentation?.language || "en";
      this.el<HTMLTextAreaElement>("description").value = state.presentation?.description || "";
      this.el<HTMLSelectElement>("content-language").value = state.content?.language || state.publication?.english?.contentLanguage || state.presentation?.language || "en";
      this.el<HTMLSelectElement>("english-entry").value = state.content?.englishEntry || "auto";
      this.el<HTMLSelectElement>("cover-mode").value = state.cover?.mode || "preserve";
      this.el<HTMLSelectElement>("cover-language").value = state.cover?.language || state.publication?.english?.contentLanguage || state.presentation?.language || "en";
      for (const [value] of languages) this.el<HTMLInputElement>(`supports-${value}`).checked = (state.content?.supportedLanguages || state.presentation?.supportedLanguages || []).includes(value);
      for (const [value] of languages) this.el<HTMLInputElement>(`name-${value}`).value = state.presentation?.localizedTitles[value] || state.title;
      this.el<HTMLInputElement>("mode-create").checked = !binding;
      this.el<HTMLInputElement>("mode-existing").checked = !!binding;
      if (this.delivery) { this.el<HTMLSelectElement>("kind").value = state.build.kind; this.el<HTMLInputElement>("output").value = state.build.outputDir; }
      else this.el("kind-label").textContent = this.t(buildNames[state.build.kind] ?? state.build.kind);
    }
    if (uploadCompleted) this.el<HTMLSelectElement>("cover-mode").value = state.cover?.mode || "preserve";
    const cloudName = !this.delivery && !!state.binding;
    const titleInput = this.el<HTMLInputElement>("title");
    titleInput.readOnly = cloudName;
    if (cloudName) titleInput.value = state.binding?.title || "";
    this.el("advanced").hidden = cloudName;
    const folder = this.folderName(), title = cloudName ? state.title : titleInput.value.trim();
    this.el("side-project-name").textContent = this.delivery ? folder : cloudName ? state.binding?.title || this.t("名称待刷新") : title || folder;
    this.el("project-name").textContent = folder;
    this.el("project-relative").textContent = this.t("工作区相对路径：{0}", this.project);
    this.el("current-path").textContent = folder;
    this.el("current-path").title = this.localPath || this.project;
    titleInput.placeholder = cloudName ? this.t("名称待刷新") : state.titleHint || folder;
    this.el("title-source").textContent = !this.delivery ? cloudName ? this.t("显示已关联的云端游戏名称；保存设置不会修改此名称。") : this.t("仅用于首次上传创建私有云端游戏，不影响本地目录名称。") : state.presentation?.detectedFrom && title === state.presentation.title ? this.t("已从 {0} 读取", state.presentation.detectedFrom) : title ? this.t("沿用游戏名称，可按需要修改。") : this.t("未读取到正式名称，可使用文件夹名或填写游戏名称。");
    if (!this.delivery && !cloudName && state.presentation?.detectedFrom && title === state.presentation.title) this.el("title-source").textContent += ` ${this.t("已从 {0} 读取", state.presentation.detectedFrom)}`;
    this.el("supported-languages").hidden = cloudName;
    const supported = state.presentation?.supportedLanguages || [];
    this.el("supported-languages").textContent = supported.length ? this.t("游戏界面支持 {0} 种语言 · 项目名称默认沿用游戏原名", supported.length) : this.t("未检测到游戏界面语言 · 项目名称默认沿用游戏原名");
    this.el("target-summary").textContent = this.destination();
    this.el("preview-name").textContent = this.t("{0}（{1}）", cloudName ? state.binding?.title || this.t("名称待刷新") : title || this.t("名称待填写"), folder);
    this.el("preview-target").textContent = this.destination();
    this.el("preview-files").textContent = this.manifest?.files ? this.t("{0} 个源码文件 · {1}", this.manifest.files.length, fileSize(this.manifest.files.reduce((n, f) => n + f.size, 0))) : this.t("请先检查项目");
    this.el("preview-excluded").textContent = this.excludedStats ? this.t("{0}{1} 个文件（保留在本地）", this.excludedStats.truncated ? this.t("至少 ") : "", this.excludedStats.files) : this.t("数量待统计 · 按下方排除规则保留在本地");
    this.el("preview-kind").textContent = this.t("{0} · 上传前必须构建通过", this.t(buildNames[state.build.kind] ?? state.build.kind));
    this.el("unbind").hidden = this.delivery || !binding;
    this.el("room").hidden = !binding;

    this.el("log").textContent = state.log.join("\n");
    const langCheck = state.languageCheck?.operationId === state.operation ? state.languageCheck : undefined;
    this.el("lang-check").hidden = this.delivery || !["push", "upload"].includes(state.action || "") || !langCheck;
    this.el("lang-check").textContent = this.t(langCheck?.error ? "lang 参数：无法判断，请查看日志。"
      : langCheck?.read ? "lang 参数：启动入口已读取（不验证翻译内容）。"
      : "lang 参数：未检测到读取，可能使用其他解析方式。检查不阻止上传。");
    if (state.content && langCheck) this.el("lang-check").textContent = langCheck.error ? this.t("英文入口检查未通过：{0}", langCheck.error)
      : this.t("英文入口：{0} · {1}", langCheck.entry || this.t("未声明"), this.t(langCheck.ready ? "加载通过" : "未声明"));
    const frozenUpload = !!state.operation && !!(state.frozenUpload || state.screenshot) && !["idle", "ready", "cancelled", "conflicts"].includes(state.phase);
    if (active && !this.el("directory-picker").hidden) this.closeBrowser();
    for (const id of ["project", "browse", "configure", "inspect", "upload", "pull", "recapture", "resume", "unbind", "cloud-open", "cloud-refresh", "cloud-games", "cloud-name", "connect", "logout"]) this.el<HTMLInputElement | HTMLButtonElement>(id).disabled = active || this.selecting || this.pendingActions > 0 || !!this.overwriteResolve;
    for (const id of ["mode-create", "mode-existing"]) this.el<HTMLInputElement>(id).disabled = active || this.selecting || this.pendingActions > 0 || !!binding || !!this.overwriteResolve || frozenUpload;
    if (binding) { this.el<HTMLInputElement>("mode-existing").checked = true; this.el<HTMLInputElement>("mode-create").checked = false; }
    this.el("project-mode").hidden = !!binding || this.delivery;
    this.el("existing-game-wrap").hidden = !!binding || this.mode() !== "existing";
    for (const id of ["title", "language", "description", "kind", "output", "existing-game", "existing-refresh", "content-language", "english-entry", "cover-mode", "cover-language", ...languages.map(([value]) => `supports-${value}`), ...languages.map(([value]) => `name-${value}`)]) {
      const input = this.root.querySelector<HTMLInputElement>(`#${id}`);
      if (input) input.disabled = active || this.selecting || this.pendingActions > 0 || !!this.overwriteResolve || !this.manifest?.files || frozenUpload;
    }
    this.el<HTMLButtonElement>("logout").disabled = active || this.selecting || !!this.overwriteResolve;
    this.renderDownloadLocation();
    for (const id of ["configure", "unbind"]) this.el<HTMLButtonElement>(id).disabled ||= frozenUpload;
    this.el<HTMLButtonElement>("configure").disabled ||= state.action === "download" && !state.head;
    this.el<HTMLButtonElement>("cancel").disabled = (!active && state.phase !== "scope" && state.phase !== "source-plan" && !(["interrupted", "screenshot-ready"].includes(state.phase) && state.operation) && !(state.serverJob && state.serverStatus === "uploading")) || this.selecting;
    this.el("upload-blocker").textContent = this.t(this.uploadBlocker?.message ?? "");
    this.el("upload-blocker").hidden = !this.uploadBlocker;
    const checking = !this.manifest?.files;
    const missingTarget = this.mode() === "existing" && !binding;
    const reason = !this.environmentReady ? this.t("当前环境不可用，请重试连接。") : active ? this.t("任务进行中，完成后可再次同步。") : this.selecting ? this.t("正在检查项目，请稍候…") : this.t(this.uploadBlocker?.message ?? "")
      || (!this.connected ? this.t("请先连接 Gear Zero 账号。") : !this.playableUpload && !this.delivery ? this.t("当前连接不支持上传前 Web 构建，请更新 Gear Cadre 与 Gear Zero 服务。") : checking ? this.t("请先检查项目，确认源码文件范围。") : !this.excludedStats ? this.t("请等待排除文件统计完成；失败时可重新统计。") : !title && (this.delivery || this.mode() === "create") ? this.t("请填写项目名称。") : missingTarget && !this.el<HTMLSelectElement>("existing-game").value ? this.t("请选择要关联的已有项目。") : this.delivery && (this.dirty || !state.configured || missingTarget) ? this.t("请确认清单并保存目标与项目信息。") : ["scope", "source-plan"].includes(state.phase) ? this.t("请先确认本轮源码同步范围。") : state.serverJob && !["failed", "cancelled"].includes(state.serverStatus || "") ? this.t("请先完成当前云端任务。") : "");
    this.el<HTMLButtonElement>("upload").disabled ||= !!reason;
    this.el("upload-hint").textContent = state.uploadConflict ? this.t("云端有新修改。请先取消本轮任务，再拉取更新并重新上传。") : frozenUpload ? this.t("本轮源码与配置已固定。重试继续当前版本；上传新修改请先取消本轮任务。") : reason || (state.conflicts.length ? this.t("这是旧版冲突任务；确认覆盖方向后会保留旧恢复数据并重新开始。") : (this.delivery ? this.t("清单已确认。先构建 Web 并截取实机画面，全部通过后才会上传源码与私有试玩。") : this.t("确认目标和文件范围后，自动构建、截取实机画面并上传。")));
    this.el<HTMLButtonElement>("configure").disabled ||= checking || !title || !!this.uploadBlocker || missingTarget && (!this.connected || !this.cloudIdentity || !this.el<HTMLSelectElement>("existing-game").value);
    this.el("configure-hint").textContent = checking ? this.t("请先检查项目。") : !title ? this.t("请填写项目名称。") : missingTarget ? this.t("选择云端目标后确认清单。") : this.dirty || !state.configured ? this.t("检查范围与名称后确认清单。") : this.t("清单已确认。修改后请重新确认。");
    const pullReason = !this.connected ? this.t("拉取前请连接 Gear Zero 账号。") : !state.binding ? this.t("拉取前请先关联已有云端项目。") : state.action === "download" && !state.head ? this.t("请先完成当前下载。") : ["scope", "source-plan"].includes(state.phase) ? this.t("请先确认本轮源码同步范围。") : "";
    this.el<HTMLButtonElement>("pull").disabled ||= !!pullReason;
    this.el("pull-hint").textContent = pullReason;
    this.el<HTMLButtonElement>("resume").disabled ||= ["ready", "idle"].includes(state.phase) || (state.phase === "cancelled" && state.action !== "download") || state.conflicts.length > 0;
    const scope = state.scope;
    const reviewing = state.phase === "scope" && !!scope;
    this.el("scope-review").hidden = !reviewing;
    for (const id of ["upload", "pull", "configure", "unbind"]) this.el<HTMLButtonElement>(id).disabled ||= reviewing;
    this.el<HTMLButtonElement>("resume").disabled ||= reviewing && (!scope?.confirmed || !!scope.conflict);
    for (const id of ["scope-local", "scope-cloud", "scope-manual", "scope-confirm", "excluded-stats"]) this.el<HTMLButtonElement>(id).disabled = active || this.selecting;
    if (reviewing && scope) {
      this.el("scope-rules").textContent = Object.entries(scope.rules.files).map(([path, content]) => `${path}
${content}`).join("\n\n") || this.t("未设置排除规则");
      this.el("scope-summary").textContent = scope.conflict ? this.t("请先解决规则冲突，再检查文件的进出范围。") : this.t("云端 {0} 个文件退出同步（{1}）；{2} 个文件重新纳入同步。", scope.excludedPaths.length, ["upload", "push"].includes(state.action ?? "") ? this.t("从上传的新版本移除") : this.t("本轮保留云端文件"), scope.addedPaths.length);
      this.el("scope-paths").textContent = this.t("退出同步：\n{0}\n\n重新纳入：\n{1}", scope.excludedPaths.join("\n") || this.t("无"), scope.addedPaths.join("\n") || this.t("无"));
      const rulePaths = [...new Set([...Object.keys(scope.rules.files), ...Object.keys(scope.local.files), ...Object.keys(scope.cloud.files)])].sort();
      this.el("scope-conflict").hidden = rulePaths.length === 0 || scope.confirmed;
      this.el("scope-edit-hint").textContent = scope.conflict ? this.t("本地和云端规则存在冲突，请先选择或编辑，再检查同步范围。") : this.t("确认范围前，仍可修改本轮规则并重新检查。");
      this.el("scope-confirm").hidden = scope.conflict || scope.confirmed;
      const select = this.el<HTMLSelectElement>("scope-file");
      if (select.dataset.revision !== scope.revision) {
        const previous = select.value;
        select.replaceChildren(...rulePaths.map(path => {
          const option = this.root.ownerDocument.createElement("option"); option.value = path; option.textContent = `${scope.ruleConflicts.includes(path) ? this.t("待解决 · ") : ""}${path}`; return option;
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
    this.el("upload").textContent = this.delivery ? this.t("回传源码与试玩") : failed ? this.t("重新构建并上传（本地覆盖云端）") : this.t("确认并上传");
    this.el<HTMLButtonElement>("resume").disabled ||= (failed && !state.frozenUpload && !state.screenshot && state.action !== "upload") || !!state.recoveryRequired || !!state.uploadConflict;
    this.el("resume").textContent = state.localApplyStatus === "pending" ? this.t("完成本地同步") : ["upload", "push"].includes(state.action || "") ? this.t("重试上传") : this.t("继续 / 重试");
    this.el("recover").hidden = !state.recoveryRequired;
    this.el<HTMLButtonElement>("recover").disabled = active || this.selecting;
    this.renderSourcePlan(state, active);
    this.renderProgress();
    this.renderPublication();
    this.el<HTMLSelectElement>("cover-mode").disabled ||= !this.publicationChoices;
    if (!this.environmentReady) for (const id of ["source-plan-confirm", "connect", "logout", "configure", "upload", "pull", "recapture", "resume", "cancel", "recover", "unbind", "room", "open-result", "cloud-open", "cloud-refresh", "cloud-download", "inspect", "browse"]) this.el<HTMLButtonElement>(id).disabled = true;
    if (!this.delivery && state.binding?.helpRequestId) { for (const id of ["source-plan-confirm","upload","pull","recapture","resume","cancel","configure","unbind","inspect","browse","room","open-result"]) this.el<HTMLButtonElement>(id).disabled = true; }
    if (!migrated && attentionChanged && (state.phase === "scope" || state.phase === "source-plan" || state.phase === "conflicts" || state.recoveryRequired)) this.showPage("sync");
    this.renderFlow();
    const container = this.el("conflicts");
    if (container.dataset.paths === JSON.stringify(state.conflicts)) return;
    container.dataset.paths = JSON.stringify(state.conflicts); container.replaceChildren();
    for (const path of state.conflicts) {
      const box = this.root.ownerDocument.createElement("div"); box.className = "conflict";
      const title = this.root.ownerDocument.createElement("strong"); title.textContent = path; box.append(title);
      const editor = this.root.ownerDocument.createElement("textarea"); editor.setAttribute("aria-label", this.t("解决 {0}", path)); editor.placeholder = this.t("查看文本差异后可在此编辑；二进制文件请选择本地或云端。");
      const diff = this.root.ownerDocument.createElement("pre");
      const button = (label: string, run: () => Promise<unknown>) => { const b = this.root.ownerDocument.createElement("button"); b.textContent = label; b.onclick = () => void this.action(run); box.append(b); };
      button(this.t("查看差异"), async () => { const data = await this.call("conflict.read", { path }); diff.textContent = this.t("本地：\n{0}\n\n云端：\n{1}", data.local ?? this.t("二进制或已删除"), data.cloud ?? this.t("二进制或已删除")); editor.value = String(data.merged ?? ""); });
      for (const [label, choice] of [[this.t("保留本地"), "local"], [this.t("使用云端"), "cloud"], [this.t("删除文件"), "delete"], [this.t("保存编辑"), "manual"]]) button(label, () => this.call("conflict.resolve", { path, choice, ...(choice === "manual" ? { content: editor.value } : {}) }));
      box.append(diff, editor); container.append(box);
    }
  }
  private renderProgress() {
    const s = this.state;
    if (!s || this.disposed) return;
    const now = Date.now();
    const localDownload = ["download", "pull"].includes(s.action ?? "");
    const downloading = s.phase === "downloading" || localDownload && !!s.downloadProgress && s.downloadProgress.completedFiles < s.downloadProgress.totalFiles && ["interrupted", "cancelled"].includes(s.phase);
    const downloadStep = downloading || localDownload && s.phase === "applying";
    const preparingSource = this.active && !!s.sourceRequest && s.sourceRequest.elapsedMs == null;
    const labels: Record<string, string> = { queued: this.t("等待云端处理"), validating: this.t("正在校验文件"), saving_source: this.t("正在保存源码"), registering: this.t("正在登记私有版本"), recovering: this.t("正在恢复云端提交"), ready: this.t("私有试玩已就绪") };
    const cloudReady = s.serverStatus === "ready" || (s.phase === "ready" && s.action !== "download" && s.action !== "pull" && !!s.binding?.versionId);
    const playableVersion = ["push", "upload"].includes(s.action || "") && s.operation && s.lastPush?.operationId === s.operation ? s.lastPush?.versionId : s.binding?.versionId;
    const pendingLocal = cloudReady && ["pending", "recovery_required"].includes(s.localApplyStatus ?? "");
    const paused = !this.active && (["binding", "snapshot", "downloading", "merging", "building", "capturing", "language-check", "uploading", "applying"].includes(s.phase) || (s.phase === "finalizing" && (!s.serverJob || s.serverStatus === "uploading")));
    const finalizing = s.phase === "finalizing" || (!!s.serverJob && ["queued", "committing", "recovering"].includes(s.serverStatus ?? ""));
    const preparingWeb = this.active && ["building", "capturing", "language-check"].includes(s.phase);
    const busy = downloadStep || preparingWeb || preparingSource || s.phase === "uploading" || finalizing || pendingLocal || s.phase === "applying";
    const upload = s.uploadProgress;
    const uploaded = finalizing || cloudReady || (!!upload && upload.completedFiles === upload.totalFiles);
    const stage = s.progress?.stage;
    const cloudLabel = labels[stage ?? s.serverStatus ?? ""] ?? this.t("云端处理中");
    const phaseLabel = preparingSource ? this.t("正在准备云端源码") : pendingLocal ? this.t("私有版本已就绪 · 本地同步待完成")
      : cloudReady ? (playableVersion ? this.t("私有试玩已就绪") : this.t("源码已同步 · 尚未构建试玩")) : paused ? this.t("同步已中断 · 等待继续") : finalizing ? this.t("云端处理中") : s.phase === "scope" ? this.t("确认同步范围") : localDownload && s.phase === "ready" ? this.t(s.action === "download" ? "下载完成" : "拉取完成") : this.t(phases[s.phase] ?? s.phase);
    if (this.el("phase").textContent !== phaseLabel) this.el("phase").textContent = phaseLabel;
    const head = cloudReady ? s.binding?.head ?? s.head : s.head;
    this.el("version").textContent = cloudReady && playableVersion ? this.t("私有试玩版本 {0}{1}", playableVersion, head ? ` · ${head.slice(0, 9)}` : "") : head ? `${(busy || s.serverJob) && !cloudReady ? this.t("上次同步版本") : this.t("版本")} ${head.slice(0, 9)}`
      : localDownload || downloading ? "" : uploaded ? this.t("文件已上传") : this.t("尚未上传");
    this.el("progress-card").hidden = !busy;
    this.el("open-result").hidden = (!this.delivery && !!s.binding?.helpRequestId) || !cloudReady;
    this.el<HTMLButtonElement>("open-result").disabled = !s.binding || this.selecting;
    this.el("cancel").hidden = (!this.active && ["idle", "ready", "cancelled"].includes(s.phase)) || pendingLocal || ["queued", "committing", "recovering", "ready"].includes(s.serverStatus ?? "")
      || (finalizing && !s.serverStatus);
    const frozenScreenshot = !!s.operation && !!(s.frozenUpload || s.screenshot) && !["idle", "ready", "cancelled", "conflicts"].includes(s.phase);
    for (const id of ["upload", "pull"]) this.el(id).hidden = this.active || finalizing || pendingLocal || frozenScreenshot;
    this.el("resume").hidden = this.active || ["idle", "ready"].includes(s.phase);
    const canRecapture = !this.active && !s.uploadConflict && !!s.screenshot && ["push", "upload"].includes(s.action || "") && !["idle", "ready", "cancelled", "conflicts"].includes(s.phase) && (!s.serverStatus || ["uploading", "failed", "cancelled"].includes(s.serverStatus));
    this.el("recapture").hidden = !canRecapture;
    this.el<HTMLButtonElement>("recapture").disabled ||= !canRecapture;

    this.el("task-log").hidden = !this.active && ["idle", "ready"].includes(s.phase);
    this.el("changes").hidden = this.active || busy || s.phase === "scope";
    const connectionLabel = this.pollError ? this.t("暂时无法查询本机任务状态，将自动重试。") : "";
    if (this.el("connection-error").textContent !== connectionLabel) this.el("connection-error").textContent = connectionLabel;
    this.el("upload-summary").textContent = downloadStep && !preparingSource ? (s.downloadProgress ? this.t("已接收 {0} / {1}", fileSize(s.downloadProgress.completedBytes), fileSize(s.downloadProgress.totalBytes)) : this.t("下载大小暂不可用")) : preparingWeb ? this.t("Web 构建和实机截图通过后才会上传文件") : preparingSource ? (s.phase === "scope" ? this.t("读取云端规则后更新同步范围") : s.action === "download" ? this.t("读取云端源码后继续下载") : this.t("读取云端源码后准备覆盖")) : uploaded ? this.t("✓ 文件已上传{0}", upload ? ` · ${upload.completedFiles}/${upload.totalFiles}` : "") : paused ? this.t("已保留上传进度") : this.t("正在上传源码与试玩文件");
    this.root.querySelector<HTMLElement>(".sync-steps")!.hidden = downloadStep || preparingSource || preparingWeb;
    const count = preparingSource || preparingWeb ? undefined : downloading ? s.downloadProgress : localDownload && s.phase === "applying" ? undefined : s.phase === "uploading" ? upload : ["validating", "saving_source"].includes(stage ?? "") ? s.progress : undefined;
    this.el("progress-detail").textContent = `${preparingWeb ? this.t(phases[s.phase] ?? s.phase) : preparingSource ? this.t("正在准备云端源码") : pendingLocal ? this.t("等待完成本地同步") : paused ? this.t("等待继续同步") : downloading ? this.t(s.phase === "cancelled" ? "下载已取消" : s.phase === "interrupted" ? "下载已中断" : "正在下载源码文件") : s.phase === "uploading" ? this.t("正在上传文件") : s.phase === "applying" ? this.t("正在完成本地同步") : cloudLabel}${count ? ` · ${count.completedFiles}/${count.totalFiles}` : ""}`;
    const bar = this.el<HTMLProgressElement>("sync-progress");
    if (preparingSource) this.el("progress-detail").textContent = this.t("{0} · 第 {1}/3 次尝试", this.t(s.sourceRequest?.stage === "metadata" ? "读取云端元信息" : "读取云端源码"), s.sourceRequest?.attempt || 1);
    bar.hidden = downloading && ["interrupted", "cancelled"].includes(s.phase) || !count && (paused || (pendingLocal && !this.active));
    const total = downloading && count?.totalBytes ? count.totalBytes : count?.totalFiles;
    const completed = downloading && count?.totalBytes ? count.completedBytes : count?.completedFiles;
    if (total && completed != null) {
      bar.max = total; bar.value = Math.min(total, completed);
      if (downloading && !bar.hidden) this.el("upload-summary").textContent += ` · ${Math.min(100, Math.floor(completed / total * 100))}%`;
    }
    else bar.removeAttribute("value");
    const started = preparingSource ? s.sourceRequest!.startedAt : downloadStep ? s.phaseStartedAt : s.progress ? Date.parse(s.progress.startedAt) : s.phaseStartedAt;
    const updated = downloading ? s.downloadUpdatedAt ?? s.phaseStartedAt : downloadStep ? s.phaseStartedAt : s.progress ? Date.parse(s.progress.updatedAt) : s.uploadUpdatedAt ?? s.phaseStartedAt;
    const clock = downloading && !this.active ? s.downloadUpdatedAt ?? s.phaseStartedAt ?? now : now;
    const seconds = (stamp: number) => Math.max(0, Math.floor((clock - stamp) / 1000));
    const elapsed = started && Number.isFinite(started) ? seconds(started) : 0;
    const stalled = (!downloadStep || this.active) && updated && Number.isFinite(updated) ? seconds(updated) >= 300 : false;
    this.el("progress-timing").textContent = `${started ? this.t("已用时 {0} 分 {1} 秒", Math.floor(elapsed / 60), elapsed % 60) : this.t("正在获取处理状态")}${!downloadStep && !preparingSource && s.lastCheckedAt ? this.t(" · {0} 秒前查询成功", seconds(s.lastCheckedAt)) : ""}`;
    this.el("progress-hint").textContent = downloadStep && this.pollError ? this.t("暂时无法查询本机任务状态，将自动重试。")
      : downloadStep && ["interrupted", "cancelled"].includes(s.phase) ? this.t("下载尚未完成，请重试。")
      : s.connectionError || this.pollError ? this.t("连接暂时中断，正在重试查询；云端任务可能仍在处理。")
      : preparingWeb ? this.t("正在本机构建固定源码快照，尚未上传。可以离开此页面，构建失败会保留日志。")
      : preparingSource ? this.t("{0}可以离开此页面，完成后会在 Gear Cadre 内提醒。", elapsed >= 30 ? this.t("云端准备较慢，仍在等待源码返回。") : "")
      : pendingLocal ? this.t("云端试玩已可用。完成本地同步后，可继续下一次上传。")
      : paused ? this.t("本机任务已暂停，请点击“继续 / 重试”恢复。")
      : downloadStep && !stalled ? this.t("文件校验并写入本地后才会显示完成；完成后会在 Gear Cadre 内提醒。")
      : stalled ? this.t("处理时间较长，尚未收到新的进度。将继续查询，可查看诊断信息。")
      : this.t("{0}可以离开此页面，完成后会在 Gear Cadre 内提醒。", elapsed >= 60 ? this.t("文件较多或云端处理较慢，请耐心等待。") : "");
    this.el("diagnostics").hidden = !(preparingSource && elapsed >= 30) && !stalled && !s.error && !s.connectionError && !this.pollError;
    const current = pendingLocal || s.phase === "applying" ? 4 : s.phase === "uploading" ? 0 : stage === "saving_source" ? 2 : stage === "registering" ? 3 : 1;
    this.root.querySelectorAll<HTMLElement>(".sync-steps li").forEach((el, i) => {
      el.dataset.state = i < current ? "done" : i === current ? "current" : "pending";
      if (i === current) el.setAttribute("aria-current", "step"); else el.removeAttribute("aria-current");
    });
    const errorLabel = s.localApplyStatus === "local_changes" ? this.t("私有版本已就绪；已保留你在等待期间的本地修改，下次同步前请重新确认覆盖方向。") : this.t(s.error ?? "");
    if (this.el("task-error").textContent !== errorLabel) this.el("task-error").textContent = errorLabel;
    this.renderFlow();
  }
  private poll() {
    if (this.disposed) return;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      const project = this.project, wasActive = this.active, previousHead = this.state?.head, environmentRequest = this.environmentRequest;
      if (!this.delivery && !this.active && (this.flow === "home" || this.projectError && !this.state?.operation || this.flow === "download" && !this.active && (!this.state?.operation || !["pull", "download"].includes(this.state.action || "")))) {
        void this.checkCloudIdentity().finally(() => this.poll()); return;
      }
      void this.call("task.poll").then(async result => {
        if (this.disposed || this.selecting || project !== this.project || environmentRequest !== this.environmentRequest) return;
        this.pollError = "";
        if (typeof result.focusEnvironment === "string" && result.focusEnvironment !== this.environment) {
          await this.switchEnvironment(result.focusEnvironment, typeof result.focusProject === "string" ? result.focusProject : this.project, false); return;
        }
        if (this.delivery && typeof result.focusProject === "string" && result.focusProject !== this.project && !result.active) {
          await this.inspect(result.focusProject); return;
        }
        await this.checkCloudIdentity();
        if (this.disposed || this.selecting || project !== this.project || environmentRequest !== this.environmentRequest) return;
        this.changesPending ||= wasActive || previousHead !== result.state?.head;
        if (!result.active && this.changesPending && (this.delivery || this.flow === "upload") && !(result.state?.binding?.helpRequestId && !this.delivery)) {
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
      else { this.clearGames(this.t("账号已连接，请刷新游戏列表。")); this.el("account").textContent = this.t("已连接：{0}", data.name); this.el("device-code").textContent = this.t("账号已连接。"); void this.call("status"); }
    }).catch(error => { if (!this.disposed && request === this.environmentRequest) this.notice(String(error)); }); }, 3000);
  }
  dispose() { this.finishOverwrite(false); this.sidebarCleanup?.(); this.disposed = true; ++this.directoryRequest; ++this.cloudRequest; clearTimeout(this.timer); clearTimeout(this.authTimer); clearInterval(this.clockTimer); this.bridge.dispose(); }
}

/** Keep the compact sidebar operable by keyboard inside the sandboxed frame. */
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
  opener.setAttribute("aria-expanded", "false");
  opener.onclick = () => toggle(true);
  root.querySelector<HTMLElement>("#menu-close")!.onclick = scrim.onclick = () => toggle(false);
  root.addEventListener("keydown", event => { if (event.key === "Escape" && sidebar.classList.contains("sidebar-open")) { event.preventDefault(); toggle(false); } });
  sidebar.querySelectorAll<HTMLElement>(".nav-item").forEach(item => item.addEventListener("click", () => { if (main.inert) toggle(false); }));
  const window = root.ownerDocument.defaultView;
  const resize = () => { if (window && window.innerWidth > 900 && main.inert) toggle(false, false); };
  window?.addEventListener("resize", resize);
  return () => window?.removeEventListener("resize", resize);
}
