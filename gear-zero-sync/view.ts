import type { CloudGame, Reply, State } from "./contract.js";

type Bridge = { connect(): Promise<void>; call(method: string, params?: unknown): Promise<unknown>; dispose(): void };
const phases: Record<string, string> = { idle: "准备同步", snapshot: "准备源码", downloading: "下载云端修改", merging: "合并源码", conflicts: "等待解决冲突", building: "构建试玩", capturing: "截取实机画面", binding: "创建私有游戏", uploading: "上传文件", finalizing: "登记版本", applying: "写回本地", ready: "同步完成", interrupted: "需要处理", cancelled: "已取消" };
export class SyncView {
  private timer?: ReturnType<typeof setTimeout>;
  private authTimer?: ReturnType<typeof setTimeout>;
  private clockTimer?: ReturnType<typeof setInterval>;
  private state?: State;
  private disposed = false;
  private active = false;
  private localizing = false;
  private localizationRequest = 0;
  private accountKey?: string;
  private statusRequest = 0;
  private appliedStatusRequest = 0;
  private changesPending = false;
  private pollError = "";
  private project = ".";
  private selecting = false;
  private directory = ".";
  private directoryRequest = 0;
  private directoryPurpose: "project" | "parent" = "project";
  private cloudRequest = 0;
  private games: CloudGame[] = [];
  private cloudIdentity?: { server: string; accountId: string };
  private root: HTMLElement;
  private bridge: Bridge;
  constructor(root: HTMLElement, bridge: Bridge) { this.root = root; this.bridge = bridge; }
  private el<T extends HTMLElement>(id: string): T { return this.root.querySelector(`#${id}`)!; }
  private notice(message: string) { this.el("notice").textContent = message; }
  private async call(method: string, params: Record<string, unknown> = {}): Promise<Reply> {
    const project = params.project ?? this.project;
    const statusRequest = method === "status" ? ++this.statusRequest : 0;
    const response = await this.bridge.call(method, { project, ...params });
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
    if (statusRequest > this.appliedStatusRequest && !this.disposed) {
      this.appliedStatusRequest = statusRequest;
      const accountKey = JSON.stringify([result.server, result.connected ? result.accountId : null]);
      if (this.localizing && this.accountKey !== undefined && this.accountKey !== accountKey) this.invalidateLocalization(result.connected ? "账号或环境已变化，已丢弃生成请求，请重试。" : "请先连接 Gear Zero，再重试生成。");
      this.accountKey = accountKey;
    }
    if (!this.disposed && !this.selecting && project === this.project && result.state) this.render(result.state, result.active ?? this.active);
    return result;
  }
  private async action(run: () => Promise<unknown>) {
    try { this.notice(""); await run(); } catch (error) { this.notice(error instanceof Error ? error.message : String(error)); }
  }
  async start() {
    this.root.innerHTML = `<main>
      <header><div class="mark">↥</div><div><p class="eyebrow">GEAR ZERO</p><h1>带着游戏，继续创作</h1><p class="muted">本地与云端源码同步 · 私有试玩 · 独立公开发布</p></div></header>
      <section class="account"><div><strong id="environment">正在连接插件…</strong><p id="account" class="muted">尚未连接账号</p></div><button id="connect">连接 Gear Zero</button><button id="logout" class="quiet">退出</button></section>
      <p id="device-code" role="status"></p>
      <section class="binding" aria-label="当前项目的云端关联"><p class="eyebrow">当前项目的云端关联</p><div class="binding-heading"><strong id="binding-status" role="status">正在读取关联状态…</strong><button id="room" disabled>打开云端游戏</button></div><p id="binding-name" hidden></p><p id="binding-detail" class="muted"></p></section>
      <section><div class="toolbar"><button id="cloud-open" aria-expanded="false" aria-controls="cloud-picker">从 Gear Zero 下载</button></div>
      <div id="cloud-picker" class="directory-picker" hidden>
        <h2><span>选择云端游戏</span></h2><p class="muted">下载有编辑权限的游戏源码，在本地继续开发。</p>
        <div class="row"><label>搜索游戏<input id="cloud-search" type="search" placeholder="输入游戏名称" /></label><button id="cloud-refresh">刷新列表</button></div>
        <p id="cloud-status" class="muted" role="status"></p><label>云端游戏<select id="cloud-games" size="5" aria-label="云端游戏"></select></label>
        <p id="cloud-detail" class="muted"></p>
        <div class="row"><label>下载到工作区内的父目录<input id="cloud-parent" value="." /></label><button id="cloud-browse">选择父目录…</button></div>
        <label>新目录名称<input id="cloud-name" maxlength="100" /></label>
        <div class="toolbar"><button id="cloud-download" class="primary" disabled>下载并关联</button><button id="cloud-close" class="quiet">收起</button></div>
      </div>
      <details id="configuration" open><summary class="config-title">01　选择项目与构建方式</summary><div class="row"><label>工作区内的项目目录<input id="project" value="." placeholder=". 或 games/my-game" /></label><button id="browse" aria-expanded="false" aria-controls="directory-picker">浏览目录…</button><button id="inspect">检查项目</button></div>
      <div id="directory-picker" class="directory-picker" hidden role="group" aria-label="选择项目目录">
        <div class="toolbar"><button id="directory-root" class="quiet">工作区根目录</button><button id="directory-up" class="quiet">上一级</button></div>
        <p id="directory-path"></p><p id="directory-status" class="muted" role="status"></p><div id="directory-list"></div>
        <div class="toolbar"><button id="directory-select" class="primary" disabled>选择此目录</button><button id="directory-cancel" class="quiet">取消</button></div>
      </div>
      <div class="grid"><label>正式游戏名称<input id="title" maxlength="40" /></label><label>名称语言<select id="language"><option value="zh">简体中文</option><option value="en">English</option><option value="zh-Hant">繁體中文</option><option value="ja">日本語</option><option value="ko">한국어</option><option value="es">Español</option></select></label><label>构建方式<select id="kind"><option value="godot">Godot Web</option><option value="npm">npm / Vite</option><option value="pnpm">pnpm / Vite</option><option value="static">静态 HTML</option></select></label><label>试玩产物目录<input id="output" value="dist" /></label></div>
      <label>玩法简介<textarea id="description" maxlength="2000" rows="3"></textarea></label><details><summary>已知本地化名称</summary><p class="muted">名称语言选择简体中文后，可根据正式游戏名称重填其他五种语言。生成后可编辑，再确认配置保存。</p><div class="toolbar"><button id="localize" disabled>根据中文名生成其他语言</button></div><p id="localize-status" class="muted" role="status" aria-live="polite"></p><div id="localized" class="grid">${[["zh", "简体中文"], ["en", "English"], ["zh-Hant", "繁體中文"], ["ja", "日本語"], ["ko", "한국어"], ["es", "Español"]].map(([code, label]) => `<label>${label}<input data-language="${code}" maxlength="40" /></label>`).join("")}</div></details><p class="muted">上传后，云端已手动修改的名称会保留。将自动拍摄实机画面用于封面，请先安装 Chrome。</p>
      <details><summary id="file-summary">检查后查看上传清单</summary><ul id="files"></ul></details>
      <p id="excluded" class="muted"></p><button id="excluded-stats" class="quiet" hidden>统计排除文件体积</button><p id="excluded-size" class="muted" role="status"></p>
      <p class="muted">源码不含 Git 历史、依赖缓存和凭据文件。构建在临时副本中执行。</p><button id="configure">确认清单和配置</button></details></section>
      <section><h2>02 <span>同步与预览</span></h2><div class="toolbar"><button id="upload" class="primary">一键打包上传</button><button id="pull">拉取云端修改</button><button id="resume">继续 / 重试</button><button id="cancel" class="quiet">取消任务</button></div>
      <div class="status"><span id="phase" role="status">准备同步</span><span id="version" class="muted"></span></div>
      <div id="progress-card" hidden><ol class="sync-steps" aria-label="同步阶段">${["上传文件", "云端校验", "保存源码", "登记版本", "本地同步"].map(label => `<li>${label}</li>`).join("")}</ol>
      <p id="upload-summary"></p><p id="progress-detail"></p><progress id="sync-progress" aria-label="当前阶段进度"></progress>
      <p id="progress-timing" class="muted"></p><p id="progress-hint" class="muted"></p></div>
      <div class="toolbar result-actions"><button id="open-result" class="primary" hidden>打开云端游戏</button></div>
      <p id="changes" class="muted"></p><p id="connection-error" role="status"></p><p id="task-error" role="alert"></p><p id="notice" role="alert" aria-live="polite"></p><div id="conflicts"></div>
      <div id="scope-review" class="directory-picker" hidden role="region" aria-label="确认源码同步范围">
        <h3>确认源码同步范围</h3><p>排除文件保留在本地，不参与上传、拉取和冲突检测。云端历史版本保留。</p>
        <pre id="scope-rules"></pre><p id="scope-summary"></p>
        <details><summary>查看退出与重新纳入同步的文件</summary><pre id="scope-paths"></pre></details>
        <div id="scope-conflict" hidden><p id="scope-edit-hint"></p><label>规则文件<select id="scope-file"></select></label><pre id="scope-diff"></pre><textarea id="scope-editor" aria-label="编辑源码排除规则" maxlength="16384"></textarea><div class="toolbar"><button id="scope-local">使用本地规则</button><button id="scope-cloud">使用云端规则</button><button id="scope-manual">检查编辑后的规则</button></div></div>
        <button id="scope-confirm" class="primary">确认范围并继续</button>
      </div>
      <details id="task-log"><summary>任务日志</summary><pre id="log"></pre></details>
      <div class="toolbar"><button id="recover" class="quiet" hidden>恢复中断的本地写回</button><button id="diagnostics" class="quiet" hidden>查看诊断信息</button></div>
      <pre id="diagnostic-info" tabindex="0" hidden></pre></section>
      <section id="publish-section"><h2>03 <span>准备好后，再公开</span></h2><p class="muted">上传保持私有；公开链接继续使用上次发布的版本。</p><div class="toolbar"><button id="publish">发布到 Arcade</button><button id="play">打开公开游戏</button><button id="unbind" class="quiet">解除本地绑定</button></div></section>
      <footer>macOS 本机 · Godot / Vite / HTML</footer></main>`;
    const on = (id: string, run: () => Promise<unknown>) => this.el<HTMLButtonElement>(id).onclick = () => { void this.action(run); };
    this.el("cloud-picker").after(this.el("directory-picker"));
    on("connect", async () => { this.invalidateLocalization(); this.clearGames("连接后刷新游戏列表。"); const result = await this.call("auth.start"); this.el("device-code").textContent = `在浏览器输入设备码：${result.userCode}`; this.pollAuth(); });
    on("logout", async () => { this.invalidateLocalization(); this.clearGames("请先连接 Gear Zero。"); await this.call("auth.logout"); this.el("account").textContent = "尚未连接账号"; });
    on("localize", () => this.localize());
    this.el<HTMLInputElement>("title").oninput = () => this.localizationControls();
    this.el<HTMLSelectElement>("language").onchange = () => this.localizationControls();
    on("cloud-open", async () => { this.el("cloud-picker").hidden = false; this.el("cloud-open").setAttribute("aria-expanded", "true"); await this.loadGames(); });
    on("cloud-close", async () => { this.clearGames(""); this.el("cloud-picker").hidden = true; this.el("cloud-open").setAttribute("aria-expanded", "false"); });
    on("cloud-refresh", () => this.loadGames());
    on("cloud-browse", async () => { this.directoryPurpose = "parent"; await this.browse(this.el<HTMLInputElement>("cloud-parent").value.trim() || "."); });
    on("cloud-download", () => this.download());
    this.el<HTMLInputElement>("cloud-search").oninput = () => this.renderGames();
    this.el<HTMLSelectElement>("cloud-games").onchange = () => this.selectGame();
    on("inspect", () => this.inspect(this.el<HTMLInputElement>("project").value.trim() || "."));
    on("browse", async () => { this.directoryPurpose = "project"; await this.browse(this.project); });
    on("directory-root", () => this.browse("."));
    on("directory-up", () => this.browse(this.directory.split("/").slice(0, -1).join("/") || "."));
    on("directory-select", async () => { if (this.directoryPurpose === "parent") { this.el<HTMLInputElement>("cloud-parent").value = this.directory; this.closeBrowser(); } else await this.inspect(this.directory); });
    on("directory-cancel", async () => this.closeBrowser());
    on("configure", async () => {
      const result = await this.call("project.configure", { title: this.el<HTMLInputElement>("title").value,
        presentation: { title: this.el<HTMLInputElement>("title").value, language: this.el<HTMLSelectElement>("language").value, description: this.el<HTMLTextAreaElement>("description").value, localizedTitles: Object.fromEntries([...this.root.querySelectorAll<HTMLInputElement>("[data-language]")].filter(el => el.value.trim()).map(el => [el.dataset.language, el.value.trim()])) },
        build: { kind: this.el<HTMLSelectElement>("kind").value, outputDir: this.el<HTMLInputElement>("output").value } });
      this.files(result); this.notice("配置已保存。上传会将清单内的源码和试玩放入私有游戏。");
    });
    for (const [id, action] of [["upload", "upload"], ["pull", "pull"], ["resume", "resume"]]) on(id, async () => { await this.call("task.start", { action }); this.active = true; if (this.state) this.render(this.state, true); this.poll(); });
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
    on("room", () => this.call("open.room")); on("play", () => this.call("open.play"));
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
    on("publish", async () => { await this.call("publish"); this.notice("已发布到当前环境的 Arcade。"); });
    on("unbind", async () => { await this.call("project.unbind"); this.notice("本地绑定已解除，云端游戏保留。"); });
    await this.bridge.connect();
    await this.action(async () => {
      const status = await this.call("status");
      if (typeof status.selectedProject === "string") {
        this.project = status.selectedProject;
        this.el<HTMLInputElement>("project").value = this.project;
      }
      this.el("environment").textContent = String(status.server);
      this.el("account").textContent = status.connected ? `已连接：${status.name ?? "Gear Zero"}` : "尚未连接账号";
      this.el("publish").textContent = String(status.server).includes("staging") ? "发布到 Staging Arcade" : "发布到当前环境 Arcade";
      const task = await this.call("task.poll");
      if (!task.active) this.files(await this.call("project.inspect"));
    });
    if (this.disposed) return;
    this.clockTimer = setInterval(() => this.renderProgress(), 1000);
    this.poll();
  }
  private invalidateLocalization(message = "") {
    ++this.localizationRequest;
    this.localizing = false;
    this.el("localize-status").textContent = message;
    if (this.state) this.render(this.state, this.active);
  }
  private localizationControls() {
    const title = this.el<HTMLInputElement>("title").value.trim();
    const chinese = this.el<HTMLSelectElement>("language").value === "zh";
    const zh = this.root.querySelector<HTMLInputElement>('[data-language="zh"]')!;
    zh.readOnly = chinese;
    if (chinese) zh.value = title;
    for (const input of this.root.querySelectorAll<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>("#title, #language, #description, [data-language]")) input.disabled = this.localizing || this.active || this.selecting;
    this.el<HTMLButtonElement>("localize").disabled = this.localizing || this.active || this.selecting || !chinese || !title || [...title].length > 40;
    this.el("localize").textContent = this.localizing ? "正在生成…" : "根据中文名生成其他语言";
  }
  private async localize() {
    if (this.el<HTMLButtonElement>("localize").disabled) return;
    const request = ++this.localizationRequest, project = this.project, server = this.state?.server;
    const title = this.el<HTMLInputElement>("title").value.trim();
    const description = this.el<HTMLTextAreaElement>("description").value.trim();
    const current = () => !this.disposed && request === this.localizationRequest && project === this.project && server === this.state?.server && !this.active && !this.selecting;
    this.localizing = true;
    if (this.state) this.render(this.state, this.active);
    this.el("localize-status").textContent = "正在根据中文名生成其他语言…";
    try {
      const identity = await this.call("status");
      if (!current()) return;
      if (!identity.connected) throw new Error("请先连接 Gear Zero，再重试生成。");
      if (!identity.accountId || identity.server !== server) throw new Error("账号或环境已变化，请重新检查项目后重试。");
      const result = await this.call("presentation.localize", { title, description });
      if (!current()) return;
      const status = await this.call("status");
      if (!current()) return;
      if (!status.connected || status.accountId !== identity.accountId || status.server !== identity.server) throw new Error("账号或环境已变化，已丢弃生成结果，请重试。");
      const inputs = [...this.root.querySelectorAll<HTMLInputElement>("[data-language]")];
      const titles = result.localizedTitles;
      if (!titles || inputs.some(input => {
        const value = titles[input.dataset.language!];
        return typeof value !== "string" || !value.trim() || [...value.trim()].length > 40;
      })) throw new Error("生成的名称不完整或无效，原内容已保留，请重试。");
      for (const input of inputs) input.value = input.dataset.language === "zh" ? title : titles[input.dataset.language!].trim();
      this.el("localize-status").textContent = "已生成五种语言名称，可继续编辑；请确认配置保存。云端已有名称会保留。";
    } catch (error) {
      if (current()) this.el("localize-status").textContent = `${error instanceof Error ? error.message : String(error)} 原内容已保留，可手动重试。`;
    } finally {
      if (!this.disposed && request === this.localizationRequest) {
        this.localizing = false;
        if (this.state) this.render(this.state, this.active);
      }
    }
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
    if (!identity) return;
    try {
      const status = await this.call("status");
      if (request !== this.cloudRequest || this.disposed) return;
      if (!status.connected || status.server !== identity.server || status.accountId !== identity.accountId) {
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
    select.selectedIndex = -1;
    this.el("cloud-status").textContent = games.length ? `${games.length} 个游戏 · 请选择要下载的游戏` : this.games.length ? "没有匹配的游戏。" : "当前环境没有可编辑的游戏。";
    this.selectGame();
  }
  private selectGame(updateName = true) {
    const game = this.games.find(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value);
    this.el<HTMLButtonElement>("cloud-download").disabled = !game || !game.hasSource || game.busy || this.active || this.selecting || this.localizing || !this.cloudIdentity;
    this.el("cloud-detail").textContent = game ? `更新于 ${new Date(game.updatedAt).toLocaleString()}${game.busy ? " · 等待云端任务结束后刷新。" : !game.hasSource ? " · 完成一次云端开发后再下载。" : " · 下载后仍关联此游戏。"}` : "";
    if (game && updateName) this.el<HTMLInputElement>("cloud-name").value = `${game.title.normalize("NFKC").replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "").slice(0, 48) || "game"}-${game.gameId.slice(-8)}`;
  }
  private async download() {
    if (this.active || this.selecting || this.localizing || !this.cloudIdentity) return;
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
      this.project = project;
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
    this.invalidateLocalization();
    this.closeBrowser();
    this.selecting = true;
    clearTimeout(this.timer);
    if (this.state) this.render(this.state, this.active);
    try {
      const selected = await this.call("task.poll", { project });
      if (this.disposed) return;
      if (!selected.state) throw new Error("无法读取项目状态。");
      this.project = project;
      this.changesPending = false;
      this.render(selected.state, selected.active ?? false);
      this.el("files").replaceChildren();
      this.el("file-summary").textContent = "正在检查项目…";
      this.el("changes").textContent = "";
      this.el<HTMLDetailsElement>("configuration").open = true;
      if (this.active) return;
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
    if (!result.files) return;
    if (typeof result.localChanges === "number") this.el("changes").textContent = `本地 ${result.localChanges} 个文件有变化 · ${result.cloudChanged ? "云端有新修改，上传前将合并" : "云端与共同版本一致"}`;
    this.el("file-summary").textContent = `${result.files.length} 个源码文件 · ${(result.files.reduce((n, f) => n + f.size, 0) / 1024 / 1024).toFixed(1)} MiB`;
    const files = result.gitignores && typeof result.gitignores === "object" ? Object.keys(result.gitignores) : [];
    this.el("excluded").textContent = files.length ? `源码遵循 ${files.join("、")}；排除文件保留在本地。` : "源码支持项目内的 .gitignore，例如 /artifacts/ 只排除根目录的验收文件夹；支持通配符、! 例外和子目录规则。无需创建 Git 仓库。";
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
    const changed = refreshConfig || this.state?.projectId !== state.projectId || (state.action === "download" && state.phase === "ready" && this.state?.phase !== "ready");
    if (this.localizing && (changed || state.server !== this.state?.server || active)) {
      ++this.localizationRequest; this.localizing = false;
      this.el("localize-status").textContent = "项目或环境状态已变化，已丢弃生成请求。";
    }
    if (this.cloudIdentity && state.server !== this.cloudIdentity.server) this.clearGames("环境已变化，请刷新游戏列表。");
    this.state = state; this.active = active;
    const binding = this.selecting ? undefined : state.binding;
    const pendingDownload = state.action === "download" && !state.head;
    this.el("binding-status").textContent = this.selecting ? "正在读取关联状态…" : binding ? pendingDownload ? "下载未完成 · 尚未完成关联" : "已关联 Gear Zero 游戏" : "未关联 Gear Zero 游戏";
    this.el("binding-name").hidden = !binding;
    this.el("binding-name").textContent = binding?.title || (binding ? "云端游戏名称待刷新" : "");
    this.el("binding-detail").textContent = this.selecting ? "" : binding ? `游戏 ID：${binding.gameId} · 本地目录：${this.project}${pendingDownload ? " · 请继续下载，完成后即可同步。" : ""}` : `本地目录：${this.project} · 下载已有游戏，或首次上传以创建云端游戏。`;
    if (changed) { this.el<HTMLInputElement>("title").value = state.presentation?.title ?? state.title; this.el<HTMLInputElement>("title").placeholder = state.titleHint || this.project.split("/").pop() || "请输入正式名称"; this.el<HTMLSelectElement>("language").value = state.presentation?.language ?? "zh"; this.el<HTMLTextAreaElement>("description").value = state.presentation?.description ?? ""; for (const el of this.root.querySelectorAll<HTMLInputElement>("[data-language]")) el.value = state.presentation?.localizedTitles[el.dataset.language!] ?? ""; this.el<HTMLSelectElement>("kind").value = state.build.kind; this.el<HTMLInputElement>("output").value = state.build.outputDir; this.el<HTMLDetailsElement>("configuration").open = !state.configured; }
    this.el("log").textContent = state.log.join("\n");
    if (active && !this.el("directory-picker").hidden) this.closeBrowser();
    for (const id of ["project", "browse", "configure", "inspect", "upload", "pull", "resume", "unbind", "publish", "cloud-open", "cloud-refresh", "cloud-games", "cloud-parent", "cloud-browse", "cloud-name", "connect", "logout"]) this.el<HTMLInputElement | HTMLButtonElement>(id).disabled = active || this.selecting;
    this.el<HTMLButtonElement>("cloud-download").disabled = active || this.selecting || !this.cloudIdentity || !this.games.some(game => game.gameId === this.el<HTMLSelectElement>("cloud-games").value && game.hasSource && !game.busy);
    this.el<HTMLButtonElement>("configure").disabled ||= state.action === "download" && !state.head;
    this.el<HTMLButtonElement>("cancel").disabled = (!active && state.phase !== "scope" && !(state.serverJob && state.serverStatus === "uploading")) || this.selecting;
    this.el<HTMLButtonElement>("upload").disabled ||= !state.configured || state.conflicts.length > 0;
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
      this.el("scope-summary").textContent = scope.conflict ? "请先解决规则冲突，再检查文件的进出范围。" : `云端 ${scope.excludedPaths.length} 个文件退出同步（${state.action === "upload" ? "从上传的新版本移除" : "本轮保留云端文件"}）；${scope.addedPaths.length} 个文件重新纳入同步。`;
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
    this.el<HTMLButtonElement>("publish").disabled ||= !state.binding?.versionId;
    this.el<HTMLButtonElement>("room").disabled = !binding;
    this.el<HTMLButtonElement>("play").disabled = !state.binding?.pageUrl;
    const failed = ["failed", "cancelled"].includes(state.serverStatus ?? "");
    this.el<HTMLButtonElement>("upload").disabled ||= !!state.serverJob && !failed;
    this.el("upload").textContent = binding?.helpRequestId ? "回传源码与试玩" : failed ? "重新上传" : "一键打包上传";
    this.el("publish-section").hidden = !!binding?.helpRequestId;
    this.el("room").hidden = !!binding?.helpRequestId;
    if (binding?.helpRequestId) this.el("binding-detail").textContent = "此房间正由你协助。回传完成后，请在房间协助大厅填写说明并归还。";
    this.el<HTMLButtonElement>("resume").disabled ||= failed || !!state.recoveryRequired;
    this.el("resume").textContent = state.localApplyStatus === "pending" ? "完成本地同步" : "继续 / 重试";
    this.el("recover").hidden = !state.recoveryRequired;
    this.el<HTMLButtonElement>("recover").disabled = active || this.selecting;
    this.renderProgress();
    for (const id of ["configure", "upload", "pull", "resume", "publish", "unbind", "cloud-download"]) this.el<HTMLButtonElement>(id).disabled ||= this.localizing;
    this.localizationControls();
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
      : cloudReady ? "私有试玩已就绪" : paused ? "同步已中断 · 等待继续" : finalizing ? "云端处理中" : s.phase === "scope" ? "确认同步范围" : phases[s.phase] ?? s.phase;
    if (this.el("phase").textContent !== phaseLabel) this.el("phase").textContent = phaseLabel;
    const head = cloudReady ? s.binding?.head ?? s.head : s.head;
    this.el("version").textContent = head ? `${(busy || s.serverJob) && !cloudReady ? "上次同步版本" : "版本"} ${head.slice(0, 9)}`
      : uploaded ? "文件已上传" : "尚未上传";
    this.el("progress-card").hidden = !busy;
    this.el("open-result").hidden = !!this.state?.binding?.helpRequestId || !cloudReady;
    this.el<HTMLButtonElement>("open-result").disabled = !s.binding || this.selecting;
    this.el("cancel").hidden = pendingLocal || ["queued", "committing", "recovering", "ready"].includes(s.serverStatus ?? "")
      || (finalizing && !s.serverStatus);
    for (const id of ["upload", "pull"]) this.el(id).hidden = this.active || finalizing || pendingLocal;
    this.el("resume").hidden = this.active || ["idle", "ready"].includes(s.phase);
    this.el("changes").hidden = this.active || busy || s.phase === "scope";
    const connectionLabel = this.pollError ? "暂时无法查询本机任务状态，将自动重试。" : "";
    if (this.el("connection-error").textContent !== connectionLabel) this.el("connection-error").textContent = connectionLabel;
    this.el("upload-summary").textContent = preparingSource ? (s.phase === "scope" ? "读取云端规则后更新同步范围" : s.action === "download" ? "读取云端源码后继续下载" : "读取云端源码后继续合并") : uploaded ? `✓ 文件已上传${upload ? ` · ${upload.completedFiles}/${upload.totalFiles}` : ""}` : paused ? "已保留上传进度" : "正在上传源码与试玩文件";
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
      const project = this.project, wasActive = this.active, previousHead = this.state?.head;
      void this.call("task.poll").then(async result => {
        if (this.disposed || this.selecting || project !== this.project) return;
        this.pollError = "";
        if (typeof result.focusProject === "string" && result.focusProject !== this.project && !result.active) {
          await this.inspect(result.focusProject); return;
        }
        await this.checkCloudIdentity();
        if (this.disposed || this.selecting || project !== this.project) return;
        this.changesPending ||= wasActive || previousHead !== result.state?.head;
        if (!result.active && this.changesPending) {
          const inspected = await this.call("project.inspect");
          if (this.disposed || this.selecting || project !== this.project) return;
          this.files(inspected);
          this.changesPending = false;
        }
      }).catch(error => { if (!this.disposed && project === this.project) { this.pollError = String(error); this.renderProgress(); } }).finally(() => { if (!this.selecting) this.poll(); });
    }, 1500);
  }
  private pollAuth() {
    if (this.disposed) return;
    this.authTimer = setTimeout(() => { void this.call("auth.poll").then(data => {
      if (data.status === "pending") this.pollAuth();
      else { this.clearGames("账号已连接，请刷新游戏列表。"); this.el("account").textContent = `已连接：${data.name}`; this.el("device-code").textContent = "账号已连接，可以上传。"; }
    }).catch(error => this.notice(String(error))); }, 3000);
  }
  dispose() { this.disposed = true; ++this.directoryRequest; ++this.cloudRequest; clearTimeout(this.timer); clearTimeout(this.authTimer); clearInterval(this.clockTimer); this.bridge.dispose(); }
}
