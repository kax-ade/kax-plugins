import { translator, viewLocale, type Translate } from "../gear-zero-shared/i18n.js";
import { randomId } from "@cadre/plugin-frame-runtime";
import type { HelpRequest, State } from "./contract.js";
import { createAvatar } from "@dicebear/core";
import * as adventurer from "@dicebear/adventurer";

type Bridge = { readonly locale?: string; connect(): Promise<void>; call(method: string, params?: unknown, options?: { timeoutMs?: number }): Promise<unknown>; dispose(): void };
type Message = { id: string; content: string; author?: { displayName?: string }; role: string; attachments: { id: string; fileName: string; sizeBytes: number }[]; assistanceEvent?: { action: string; actorName: string; summary: string; bountyCoins: number; settlementStatus: string } };
type Reply = { id?: string; connected?: boolean; server?: string; accountId?: string; name?: string; canAssistRooms?: boolean; capabilities?: { roomAssistance?: boolean }; userCode?: string; items?: HelpRequest[]; state?: State; active?: boolean; path?: string };
const statuses: Record<string, string> = { open: "等待接管", claimed: "协助中", completed: "已完成并归还", cancelled: "已取消", revoked: "协助已结束" };
const settlements: Record<string, string> = { free: "历史免费协助", held: "悬赏待结算", paid: "已奖励协助者", refunded: "已全额退款" };
function messageText(message: Message, t: Translate): string {
  const event = message.assistanceEvent;
  if (!event) return `${message.author?.displayName ?? message.role}：${message.content}`;
  const text: Record<string, string> = {
    claimed: t("{0}已接管房间，正在帮助修改游戏。", event.actorName),
    complete: t("{0}已完成修改并归还房间。", event.actorName),
    release: t("{0}已中止协助并归还房间。", event.actorName),
    cancel: t("求助已取消。"), reclaim: t("房主已收回房间。"),
    permission_revoked: t("账号或协助权限已撤销，协助结束。"), archived: t("房间已归档，协助结束。"),
  };
  const settlement = event.bountyCoins > 0 && ["paid", "refunded"].includes(event.settlementStatus)
    ? t("{0} 金币{1}。", event.bountyCoins, event.settlementStatus === "paid" ? t("已奖励协助者") : t("已全额退还求助者")) : "";
  return [text[event.action] ?? message.content, event.summary, settlement].filter(Boolean).join("\n");
}
const errors: Record<string, string> = {
  help_self_claim: "不能接管自己发布的求助，请使用另一个有协助权限的账号。",
  help_already_claimed: "这个求助已被接管或结束，请刷新列表。",
  room_assistance_required: "当前账号没有房间协助权限，请联系平台管理员。",
  site_admin_required: "接单需要管理员身份和房间协助权限。",
  room_assistance_revoked: "房间已被收回或协助权限已撤销，请刷新查看。",
  help_delivery_required: "请先成功回传源码与私有试玩，并填写修改说明。",
  help_request_not_found: "求助已结束或当前账号无权查看，请刷新列表。",
  game_busy: "房间还有云端任务或上传，请等待完成后再接管。",
};
const phases: Record<string, string> = { scope: "请在交付面板确认源码范围", conflicts: "请在交付面板解决冲突", merging: "正在合并源码", snapshot: "准备源码", downloading: "下载源码", applying: "写入本地项目", ready: "本地项目已就绪", interrupted: "需要重试", cancelled: "已取消", building: "构建试玩", capturing: "截取试玩画面", uploading: "上传文件", finalizing: "云端正在登记版本" };

export class HelpView {
  private locale: "en" | "zh-CN" = "en";
  private t: Translate = translator("en");
  private environment?: string;
  private environmentGeneration = 0;
  private rows: HelpRequest[] = [];
  private listSignature = "";
  private timer?: ReturnType<typeof setTimeout>;
  private disposed = false;
  private sidebarCleanup?: () => void;
  private generation = 0;
  private refreshing = false;
  private acting = false;
  private account?: { server: string; accountId: string };
  private selected?: HelpRequest;
  private focusDetailId?: string;
  private mine = false;
  private cursor = 0;
  private messageKey?: { content: string; id: string };
  private pendingAuth = false;
  private autoOpen?: string;
  private root: HTMLElement;
  private bridge: Bridge;
  constructor(root: HTMLElement, bridge: Bridge) { this.root = root; this.bridge = bridge; }
  private el<T extends HTMLElement>(id: string): T { return this.root.querySelector(`#${id}`)!; }
  private async call<T = Reply>(method: string, params: Record<string, unknown> = {}): Promise<T> {
    const generation = this.environmentGeneration;
    const response = await this.bridge.call(method, { ...this.account, ...params, ...(this.environment ? { environment: this.environment } : {}) }, method === "help.attachment.save" ? { timeoutMs: 600_000 } : undefined);
    if (this.disposed || generation !== this.environmentGeneration) throw Object.assign(new Error(this.t("环境已切换，已忽略旧响应。")), { code: "STALE_ENVIRONMENT" });
    const binary = response as { encoding?: string; bytes?: ArrayBuffer };
    const envelope = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer
      ? JSON.parse(new TextDecoder().decode(binary.bytes)) : response) as { ok: boolean; value: T; error?: { code?: string; message?: string } };
    if (!envelope.ok) throw Object.assign(new Error(this.t(errors[envelope.error?.code ?? ""] ?? envelope.error?.message ?? "协助请求失败")), { code: envelope.error?.code });
    return envelope.value;
  }
  private setText(id: string, value: string) { if (this.el(id).textContent !== value) this.el(id).textContent = value; }
  private clearRoom() {
    this.generation++;
    this.listSignature = "";
    this.selected = undefined; this.focusDetailId = undefined; this.cursor = 0; this.messageKey = undefined;
    this.el("detail").hidden = true; this.el("detail-empty").hidden = false; this.root.querySelector(".orders-shell")?.classList.remove("detail-selected");
    this.el("messages").replaceChildren();
    this.el<HTMLTextAreaElement>("message").value = "";
    this.el<HTMLTextAreaElement>("summary").value = "";
  }
  private async action(run: () => Promise<void>) {
    if (this.acting) return;
    this.acting = true; const generation = this.environmentGeneration;
    const controls = ["environment-select", "search", "status-filter"];
    controls.forEach(id => this.el(id).setAttribute("disabled", "")); this.el("notice").textContent = "";
    try { await run(); } catch (error) { if (!this.disposed && generation === this.environmentGeneration) this.el("notice").textContent = this.t(error instanceof Error ? error.message : String(error)); }
    finally { this.acting = false; if (!this.disposed) { controls.forEach(id => this.el(id).removeAttribute("disabled")); await this.refresh(); } }
  }
  async start() {
    this.root.innerHTML = `<p role="status">${this.t("正在连接…")}</p>`;
    await this.bridge.connect();
    if (this.disposed) return;
    this.locale = viewLocale(this.root, this.bridge.locale);
    this.t = translator(this.locale);
    this.root.ownerDocument.documentElement.lang = this.locale;
    this.root.innerHTML = `<div class="orders-shell app-shell"><aside class="sidebar orders-sidebar"><div class="brand"><span class="brand-mark">G</span><div><strong>Gear Zero</strong><small>Assistant</small></div><button class="icon-button sidebar-close" id="menu-close" aria-label="${this.t("关闭菜单")}">×</button></div><nav class="side-nav" aria-label="${this.t("接单导航")}"><p class="nav-label">${this.t("工作台")}</p><button id="open-list" class="nav-item active" aria-pressed="true">▣ <span>${this.t("任务市场")}</span></button><button id="mine-list" class="nav-item" aria-pressed="false">☑ <span>${this.t("我的任务")}</span></button></nav><div class="side-project"><span class="project-icon">↔</span><div><small>${this.t("开发协助")}</small><strong>${this.t("本地修改 · 交付归还")}</strong></div></div><div class="side-footer"><span class="status-dot"></span><span id="environment">${this.t("正在连接…")}</span></div></aside><button class="sidebar-scrim" id="menu-scrim" aria-label="${this.t("关闭菜单")}" hidden></button>
      <main class="main-panel orders-main"><header class="topbar"><div class="topbar-title"><button class="icon-button menu-button" id="menu-open" aria-label="${this.t("打开菜单")}">☰</button><strong id="breadcrumb">${this.t("任务市场")}</strong></div><div class="account-actions"><select id="environment-select" aria-label="${this.t("接单环境")}"><option value="https://zero-staging.alayalab.ai">Staging</option><option value="https://gearzero.ai">Prod</option><option value="https://zero.alayalab.ai">Legacy production</option><option value="http://127.0.0.1:8082">${this.t("本地测试")}</option></select><span id="account">${this.t("尚未连接账号")}</span><button id="connect">${this.t("连接账号")}</button><button id="logout" class="quiet">${this.t("退出")}</button></div></header>
      <div class="orders-content"><section class="orders-overview"><div><p class="eyebrow">DEVELOPMENT MARKETPLACE</p><h1 id="page-title">${this.t("发现需要你帮助的游戏")}</h1><p id="page-description">${this.t("用你的开发经验，帮创作者解决问题。")}</p></div><button id="refresh">${this.t("↻ 刷新任务")}</button></section><p id="code" role="status"></p><p id="notice" role="alert"></p><p id="connection" role="status"></p>
      <div class="market-toolbar"><div class="order-search"><span>⌕</span><input id="search" type="search" aria-label="${this.t("搜索任务")}" placeholder="${this.t("搜索游戏、房间、需求或求助人")}" /></div><select id="status-filter" aria-label="${this.t("任务状态")}"><option value="">${this.t("全部状态")}</option><option value="open">${this.t("等待接管")}</option><option value="claimed">${this.t("协助中")}</option><option value="completed">${this.t("已完成")}</option><option value="cancelled">${this.t("已取消")}</option><option value="revoked">${this.t("已结束")}</option></select></div>
      <div class="market-layout"><section class="order-list"><div class="list-heading"><span id="list-status" role="status">${this.t("正在加载任务…")}</span><span>${this.t("悬赏优先 · 同额按发布时间")}</span></div><div id="requests"></div></section><section id="detail-empty" class="order-detail"><span class="section-icon">↖</span><h2>${this.t("选择一个任务")}</h2><p class="muted">${this.t("查看需求、悬赏与交付状态。")}</p></section>
      <section id="detail" class="order-detail" hidden><button id="detail-back" class="quiet">${this.t("← 返回任务列表")}</button><h2 id="title"></h2><p id="requester"></p><button id="profile" class="quiet">${this.t("查看公开个人信息")}</button><p id="status"></p><p id="bounty"></p><p id="description" style="white-space:pre-wrap"></p><p id="result"></p>
        <button id="claim" class="primary">${this.t("接管房间")}</button><p id="claim-reason" class="muted"></p>
        <div id="work" hidden><p class="muted">${this.t("房主可以随时收回房间。协助期间的消息仅用于沟通，不会启动 AI。")}</p>
          <details open><summary>${this.t("房间对话与附件")}</summary><div id="messages" style="max-height:360px;overflow:auto;white-space:pre-wrap"></div></details>
          <label>${this.t("给房主留言")}<textarea id="message" rows="3" maxlength="4000"></textarea></label><button id="send">${this.t("发送留言")}</button>
          <div id="download-form"><h2>${this.t("导入新项目")}</h2><label>${this.t("下载到已有工作目录")}<select id="parent"></select></label><p id="roots-hint" class="muted"></p><label>${this.t("新目录名称")}<input id="name" maxlength="100" /></label><button id="download" class="primary">${this.t("下载并在 Cadre 打开")}</button></div>
          <p id="project-status" role="status"></p><p id="project-error" role="alert"></p><pre id="project-path"></pre>
          <div class="toolbar"><button id="project-open" hidden>${this.t("打开本地项目")}</button><button id="resume" hidden>${this.t("继续 / 重试任务")}</button><button id="recover" hidden>${this.t("恢复中断的本地写回")}</button><button id="forget" hidden>${this.t("重新下载到新目录（保留原文件）")}</button></div>
          <p id="upload-hint" class="muted" hidden>${this.t("在本地项目修改代码，然后通过本插件的交付面板回传源码与试玩。确认回传完成后，在这里填写说明并归还。")}</p>
          <label>${this.t("修改说明")}<textarea id="summary" maxlength="4000" rows="3" placeholder="${this.t("修改了什么、如何验证，以及需要房主注意的事项")}"></textarea></label>
          <div class="toolbar"><button id="complete" class="primary" disabled>${this.t("完成并归还")}</button><button id="release" class="quiet">${this.t("中止协助并归还")}</button></div>
        </div>
      </section></div><footer>${this.t("Gear Zero Assistant · macOS 本机")}</footer></div></main></div>`;
    const on = (id: string, run: () => Promise<void>) => { this.el(id).onclick = () => { void this.action(run); }; };
    this.sidebarCleanup = bindSidebar(this.root);
    this.el("detail-back").onclick = () => {
      if (this.acting) return;
      this.clearRoom(); this.renderRequests(); this.el("notice").textContent = "";
      this.el("search").focus(); void this.refresh();
    };
    for (const id of ["search", "status-filter"]) this.el(id).addEventListener(id === "search" ? "input" : "change", () => { this.clearRoom(); this.renderRequests(); });
    this.el<HTMLSelectElement>("environment-select").onchange = () => {
      if (this.acting) { this.el<HTMLSelectElement>("environment-select").value = this.environment ?? ""; return; }
      this.environment = this.el<HTMLSelectElement>("environment-select").value; ++this.environmentGeneration;
      this.account = undefined; this.pendingAuth = false; this.autoOpen = undefined; this.clearRoom(); this.rows = []; this.renderRequests(); this.el("list-status").textContent = this.t("正在加载任务…");
      this.el("account").textContent = this.t("正在连接…"); this.el("code").textContent = ""; this.el("connection").textContent = "";
      void this.refresh();
    };
    on("connect", async () => { const value = await this.call("auth.start"); this.el("code").textContent = this.t("请在浏览器输入设备码：{0}", value.userCode); this.pendingAuth = true; });
    on("logout", async () => { await this.call("auth.logout"); this.pendingAuth = false; this.clearRoom(); this.rows = []; this.el("requests").replaceChildren(); });
    for (const [id, mine] of [["open-list", false], ["mine-list", true]] as const) on(id, async () => { this.mine = mine; this.el("open-list").setAttribute("aria-pressed", String(!mine)); this.el("mine-list").setAttribute("aria-pressed", String(mine)); this.clearRoom(); });
    on("refresh", async () => {});
    on("profile", async () => { await this.call("help.profile", { requestId: this.selected!.id }); });
    on("claim", async () => { const id = this.selected!.id; await this.call("help.claim", { requestId: id }); this.mine = true; });
    on("release", async () => { await this.call("help.release", { requestId: this.selected!.id, summary: this.el<HTMLTextAreaElement>("summary").value.trim() }); });
    on("complete", async () => { const summary = this.el<HTMLTextAreaElement>("summary").value.trim(); if (!summary) throw new Error(this.t("请填写修改说明。")); await this.call("help.complete", { requestId: this.selected!.id, summary }); });
    on("send", async () => {
      const content = this.el<HTMLTextAreaElement>("message").value.trim(); if (!content) return;
      if (this.messageKey?.content !== content) this.messageKey = { content, id: randomId() };
      await this.call("help.message", { requestId: this.selected!.id, content, clientMessageId: this.messageKey.id });
      this.messageKey = undefined; this.el<HTMLTextAreaElement>("message").value = "";
    });
    on("download", async () => {
      const name = this.el<HTMLInputElement>("name").value.trim(); const parent = this.el<HTMLSelectElement>("parent").value;
      if (!parent || !name || name === "." || name === ".." || /[\\/]/.test(name)) throw new Error(this.t("请选择工作目录，并填写单个新目录名称。"));
      const id = this.selected!.id;
      await this.call("help.download", { requestId: id, parent, name }); this.autoOpen = id;
    });
    on("project-open", async () => { await this.call("help.open", { requestId: this.selected!.id }); });
    on("recover", async () => { await this.call("help.recover", { requestId: this.selected!.id }); });
    on("forget", async () => { await this.call("help.forget", { requestId: this.selected!.id }); this.autoOpen = undefined; });
    on("resume", async () => { await this.call("help.resume", { requestId: this.selected!.id }); this.autoOpen = this.selected!.id; });
    await this.refresh();
  }
  private async refresh() {
    if (this.disposed || this.refreshing || this.acting) return;
    this.refreshing = true; this.el("refresh").textContent = this.t("刷新中…"); clearTimeout(this.timer); const environmentGeneration = this.environmentGeneration;
    try {
      if (this.pendingAuth) {
        try { const auth = await this.call("auth.poll"); if (auth.id) { this.pendingAuth = false; this.el("code").textContent = ""; } }
        catch (error) { if ((error as { code?: string }).code !== "NETWORK") this.pendingAuth = false; throw error; }
      }
      const status = await this.call("status");
      if (this.disposed) return;
      if (environmentGeneration !== this.environmentGeneration) return;
      if (!this.environment) this.environment = status.server;
      const environmentSelect = this.el<HTMLSelectElement>("environment-select");
      if (status.server && ![...environmentSelect.options].some(o => o.value === status.server)) { const o = this.root.ownerDocument.createElement("option"); o.value = status.server; o.textContent = "PR Preview"; environmentSelect.append(o); }
      environmentSelect.value = this.environment ?? "";
      const account = status.connected && status.server && status.accountId ? { server: status.server, accountId: status.accountId } : undefined;
      if (JSON.stringify(account) !== JSON.stringify(this.account)) { this.clearRoom(); this.rows = []; this.el("requests").replaceChildren(); this.account = account; }
      this.el("environment").textContent = status.server ?? "Gear Zero";
      this.el("account").textContent = account ? this.t("已连接：{0}", status.name ?? account.accountId) : this.t("请先连接 Gear Zero");
      if (!account || !status.capabilities?.roomAssistance || !status.canAssistRooms) {
        this.clearRoom(); this.rows = []; this.el("requests").replaceChildren(); this.setText("connection", "");
        this.setText("list-status", !account ? this.t("连接后查看房间求助。") : !status.capabilities?.roomAssistance ? this.t("此服务端尚不支持房间协助，请先升级。") : this.t("当前账号没有房间协助权限，请联系平台管理员。"));
        return;
      }
      const generation = this.generation;
      const list = await this.call("help.list", { mine: this.mine });
      if (this.disposed || generation !== this.generation) return;
      this.rows = list.items ?? [];
      this.renderRequests();
      if (this.selected) await this.refreshRoom(generation);
      this.setText("connection", "");
    } catch (error) {
      if (!this.disposed && environmentGeneration === this.environmentGeneration) {
        // Stop exposing cached conversation on authorization loss; network failures keep the selected room retryable.
        const code = (error as { code?: string }).code;
        if (code && !["NETWORK", "HELP_NOT_DOWNLOADED"].includes(code)) this.clearRoom();
        this.setText("connection", this.t("刷新失败，正在重试：{0}", this.t(error instanceof Error ? error.message : String(error))));
      }
    } finally { this.refreshing = false; if (!this.disposed) this.el("refresh").textContent = this.t("↻ 刷新任务"); if (!this.disposed) this.timer = setTimeout(() => { void this.refresh(); }, environmentGeneration === this.environmentGeneration ? 3000 : 0); }
  }
  private renderRequests() {
    const query = this.el<HTMLInputElement>("search").value.trim().toLocaleLowerCase();
    const filter = this.el<HTMLSelectElement>("status-filter").value;
    const rows = this.rows.filter(row => (!filter || row.status === filter) && (!query || [row.title,row.roomName,row.description,row.requester?.displayName].join(" ").toLocaleLowerCase().includes(query)))
      .sort((a,b) => (b.bountyCoins ?? 0) - (a.bountyCoins ?? 0) || a.createdAt.localeCompare(b.createdAt));
    const signature = JSON.stringify([rows, this.selected?.id, this.account?.accountId, this.mine]);
    this.el("page-title").textContent = this.mine ? this.t("我的任务") : this.t("发现需要你帮助的游戏");
    this.el("breadcrumb").textContent = this.mine ? this.t("我的任务") : this.t("任务市场");
    this.el("page-description").textContent = this.mine ? this.t("跟进正在协助的项目，完成交付与归还。") : this.t("用你的开发经验，帮创作者解决问题。");
    for (const [id, mine] of [["open-list",false],["mine-list",true]] as const) { this.el(id).classList.toggle("active", this.mine === mine); this.el(id).setAttribute("aria-pressed", String(this.mine === mine)); }
    if (signature === this.listSignature) return;
    this.listSignature = signature;
    this.el("requests").replaceChildren();
    this.el("list-status").textContent = rows.length ? this.t("已加载 {0} 个任务{1}", rows.length, this.rows.length >= 100 ? this.t("（最多显示 100 个）") : "") : query || filter ? this.t("没有匹配的任务。") : this.mine ? this.t("还没有你接管的任务。") : this.t("当前没有待帮助的任务。");
    for (const row of rows) {
      const button = this.root.ownerDocument.createElement("button"); button.className = `help-card${row.id === this.selected?.id ? " selected" : ""}`;
      button.setAttribute("aria-pressed", String(row.id === this.selected?.id));
      const avatar = this.root.ownerDocument.createElement("img"); avatar.alt = ""; avatar.width = 38; avatar.height = 38;
      avatar.src = createAvatar(adventurer, { seed: row.requester?.avatarSeed || row.requesterId || row.id, scale: 80, backgroundColor: ["d5eee3"] }).toDataUri();
      const content = this.root.ownerDocument.createElement("span");
      const title = this.root.ownerDocument.createElement("strong"); title.textContent = `${row.title} / ${row.roomName}`;
      const byline = this.root.ownerDocument.createElement("span"); const date = new Date(row.createdAt);
      byline.textContent = `${row.requester?.displayName ?? this.t("求助者")}${row.requesterId === this.account?.accountId ? this.t(" · 你发布的") : ""} · ${this.t(statuses[row.status] ?? row.status)} · ${Number.isNaN(date.getTime()) ? "" : date.toLocaleString(this.locale)}`;
      const excerpt = this.root.ownerDocument.createElement("span"); excerpt.textContent = (row.description ?? "").slice(0,180);
      const price = this.root.ownerDocument.createElement("span"); price.className = "order-price"; price.textContent = this.t("{0} 金币 · {1}", row.bountyCoins ?? 0, this.t(settlements[row.settlementStatus ?? "free"] ?? row.settlementStatus ?? ""));
      content.append(title,byline,excerpt,price); button.append(avatar,content);
      button.onclick = () => { void this.action(async () => { this.clearRoom(); this.selected = row; this.focusDetailId = row.id; this.el<HTMLInputElement>("name").value = `zero-help-${row.id}`; }); };
      this.el("requests").append(button);
    }
  }
  private async refreshRoom(generation: number) {
    const id = this.selected!.id;
    const valid = () => !this.disposed && generation === this.generation && id === this.selected?.id;
    const row = await this.call<HelpRequest>("help.detail", { requestId: id }); if (!valid()) return;
    this.selected = row;
    const claimed = row.status === "claimed" && row.helperId === this.account?.accountId;
    this.el("detail").hidden = false; this.el("detail-empty").hidden = true; this.root.querySelector(".orders-shell")!.classList.add("detail-selected"); this.el("title").textContent = `${row.title} / ${row.roomName}`;
    if (this.focusDetailId === id) { this.focusDetailId = undefined; this.el("detail-back").focus(); }
    this.el("description").textContent = row.description;
    this.el("requester").textContent = this.t("求助者：{0}", row.requester?.displayName ?? this.t("未知用户"));
    this.el<HTMLButtonElement>("profile").hidden = !row.requesterId;
    this.el("bounty").textContent = this.t("{0} 金币 · {1}", row.bountyCoins ?? 0, this.t(settlements[row.settlementStatus ?? "free"] ?? row.settlementStatus ?? ""));
    this.el("status").textContent = `${this.t(statuses[row.status] ?? row.status)}${row.helperName ? ` · ${row.helperName}` : ""}${row.busy ? this.t(" · 等待云端任务完成") : ""}`;
    this.el("result").textContent = row.summary;
    this.el<HTMLButtonElement>("claim").hidden = row.status !== "open";
    const own = row.requesterId === this.account?.accountId;
    this.el<HTMLButtonElement>("claim").disabled = row.busy || own;
    this.el("claim-reason").textContent = row.status === "open" ? own ? this.t("你发布的求助：不能接管自己的房间，请等待其他小帮手。") : row.busy ? this.t(errors.game_busy!) : (row.bountyCoins ?? 0) > 0 ? this.t("完成回传并归还后，悬赏全额计入你的金币余额。中止协助会全额退还求助者。") : this.t("这是历史免费求助，完成后不发放金币奖励。") : "";
    this.el("work").hidden = !claimed;
    if (!claimed) { this.el("messages").replaceChildren(); this.cursor = 0; return; }
    const messages = await this.call<{ items: Message[]; cursor: number }>("help.messages", { requestId: id, after: this.cursor }); if (!valid()) return;
    for (const message of messages.items) {
      const item = this.root.ownerDocument.createElement("p"); item.textContent = messageText(message, this.t);
      for (const attachment of message.attachments ?? []) {
        const button = this.root.ownerDocument.createElement("button"); button.textContent = this.t("下载附件：{0}", attachment.fileName);
        button.onclick = () => { void this.action(async () => {
          this.el("notice").textContent = this.t("正在下载附件，请稍候并选择保存位置。");
          const result = await this.call<{ saved: boolean; confirmed: boolean }>("help.attachment.save", { requestId: id, attachmentId: attachment.id, fileName: attachment.fileName, sizeBytes: attachment.sizeBytes });
          if (!valid()) return;
          this.el("notice").textContent = this.t(!result.saved ? "已取消附件保存。" : result.confirmed ? "附件已保存。" : "已请求下载，请检查浏览器下载列表。");
        }); }; item.append(button);
      }
      this.el("messages").append(item);
    }
    this.cursor = messages.cursor;
    const roots = await this.call<{ items: string[] }>("help.roots"); if (!valid()) return;
    const select = this.el<HTMLSelectElement>("parent");
    if (JSON.stringify([...select.options].map(o => o.value)) !== JSON.stringify(roots.items)) {
      const previous = select.value; select.replaceChildren();
      for (const path of roots.items) { const option = this.root.ownerDocument.createElement("option"); option.value = path; option.textContent = path; select.append(option); }
      if (roots.items.includes(previous)) select.value = previous;
    }
    this.el("roots-hint").textContent = roots.items.length ? this.t("将在所选目录内创建独立项目，不覆盖已有文件。") : this.t("请先在 Cadre 添加一个本地工作目录，作为源码下载的位置。");
    this.el<HTMLButtonElement>("download").disabled = !roots.items.length;
    this.el<HTMLButtonElement>("complete").disabled = true;
    let project: Reply;
    let localError = "";
    try { project = await this.call("help.project", { requestId: id }); }
    catch (error) {
      const code = (error as { code?: string }).code;
      if (code === "HELP_LOCAL_UNAVAILABLE") localError = (error as Error).message;
      else if (code !== "HELP_NOT_DOWNLOADED") throw error;
      project = {};
    }
    if (!valid()) return;
    const state = project.state;
    const ready = !!state && state.phase === "ready" && !project.active && !state.recoveryRequired;
    this.el("download-form").hidden = !!state || !!localError;
    this.el("forget").hidden = !localError;
    this.el("project-open").hidden = !ready && !state?.head && (!!project.active || !["scope", "conflicts"].includes(state?.phase ?? ""));
    this.el("recover").hidden = !state?.recoveryRequired || !!project.active; this.el("upload-hint").hidden = !ready;
    this.el("resume").hidden = !state || ready || !!project.active || !!state.recoveryRequired || ["scope", "conflicts", "idle"].includes(state.phase) || ["failed", "cancelled"].includes(state.serverStatus ?? "") || state.phase === "cancelled" && state.action !== "download";
    this.el("project-path").textContent = project.path ?? "";
    this.setText("project-error", this.t(localError || state?.error || state?.connectionError || ""));
    this.setText("project-status", state ? `${this.t(phases[state.phase] ?? state.phase)}${state.recoveryRequired ? this.t(" · 请恢复本地写回") : state.phase === "ready" && state.helpImportId ? this.t(" · 源码与试玩已回传") : ["scope", "conflicts"].includes(state.phase) && !project.active ? this.t(" · 打开本地项目继续") : !this.el("resume").hidden ? this.t(" · 请继续任务") : ""}` : "");
    this.el<HTMLButtonElement>("complete").disabled = !ready || !state?.helpImportId;
    if (ready && this.autoOpen === id) { this.autoOpen = undefined; await this.call("help.open", { requestId: id }); }
  }
  dispose() { this.sidebarCleanup?.(); this.disposed = true; this.generation++; clearTimeout(this.timer); this.bridge.dispose(); }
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
  opener.onclick = () => toggle(true);
  root.querySelector<HTMLElement>("#menu-close")!.onclick = scrim.onclick = () => toggle(false);
  root.addEventListener("keydown", event => { if (event.key === "Escape" && sidebar.classList.contains("sidebar-open")) { event.preventDefault(); toggle(false); } });
  sidebar.querySelectorAll<HTMLElement>(".nav-item").forEach(item => item.addEventListener("click", () => { if (main.inert) toggle(false); }));
  const window = root.ownerDocument.defaultView;
  const resize = () => { if (window && window.innerWidth > 900 && main.inert) toggle(false, false); };
  window?.addEventListener("resize", resize);
  return () => window?.removeEventListener("resize", resize);
}
