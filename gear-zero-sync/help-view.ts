import { randomId } from "@cadre/plugin-frame-runtime";
import type { HelpRequest, State } from "./contract.js";
import { createAvatar } from "@dicebear/core";
import * as adventurer from "@dicebear/adventurer";

type Bridge = { connect(): Promise<void>; call(method: string, params?: unknown): Promise<unknown>; dispose(): void };
type Message = { id: string; content: string; author?: { displayName?: string }; role: string; attachments: { id: string; fileName: string }[]; assistanceEvent?: { action: string; actorName: string; summary: string; bountyCoins: number; settlementStatus: string } };
type Reply = { id?: string; connected?: boolean; server?: string; accountId?: string; name?: string; canAssistRooms?: boolean; capabilities?: { roomAssistance?: boolean }; userCode?: string; items?: HelpRequest[]; state?: State; active?: boolean; path?: string };
const statuses: Record<string, string> = { open: "等待接管", claimed: "协助中", completed: "已完成并归还", cancelled: "已取消", revoked: "协助已结束" };
const settlements: Record<string, string> = { free: "历史免费协助", held: "悬赏待结算", paid: "已奖励协助者", refunded: "已全额退款" };
function messageText(message: Message): string {
  const event = message.assistanceEvent;
  if (!event) return `${message.author?.displayName ?? message.role}：${message.content}`;
  const text: Record<string, string> = {
    claimed: `${event.actorName}已接管房间，正在帮助修改游戏。`,
    complete: `${event.actorName}已完成修改并归还房间。`,
    release: `${event.actorName}已中止协助并归还房间。`,
    cancel: "求助已取消。", reclaim: "房主已收回房间。",
    permission_revoked: "账号或协助权限已撤销，协助结束。", archived: "房间已归档，协助结束。",
  };
  const settlement = event.bountyCoins > 0 && ["paid", "refunded"].includes(event.settlementStatus)
    ? `${event.bountyCoins} 金币${event.settlementStatus === "paid" ? "已奖励协助者" : "已全额退还求助者"}。` : "";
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
const phases: Record<string, string> = { snapshot: "准备源码", downloading: "下载源码", applying: "写入本地项目", ready: "本地项目已就绪", interrupted: "需要重试", cancelled: "已取消", building: "构建试玩", capturing: "截取试玩画面", uploading: "上传文件", finalizing: "云端正在登记版本" };

export class HelpView {
  private timer?: ReturnType<typeof setTimeout>;
  private disposed = false;
  private generation = 0;
  private refreshing = false;
  private acting = false;
  private account?: { server: string; accountId: string };
  private selected?: HelpRequest;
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
    const response = await this.bridge.call(method, { ...this.account, ...params });
    const binary = response as { encoding?: string; bytes?: ArrayBuffer };
    const envelope = (binary?.encoding === "json" && binary.bytes instanceof ArrayBuffer
      ? JSON.parse(new TextDecoder().decode(binary.bytes)) : response) as { ok: boolean; value: T; error?: { code?: string; message?: string } };
    if (!envelope.ok) throw Object.assign(new Error(errors[envelope.error?.code ?? ""] ?? envelope.error?.message ?? "协助请求失败"), { code: envelope.error?.code });
    return envelope.value;
  }
  private clearRoom() {
    this.generation++;
    this.selected = undefined; this.cursor = 0; this.messageKey = undefined;
    this.el("detail").hidden = true;
    this.el("messages").replaceChildren();
    this.el<HTMLTextAreaElement>("message").value = "";
    this.el<HTMLTextAreaElement>("summary").value = "";
  }
  private async action(run: () => Promise<void>) {
    if (this.acting) return;
    this.acting = true; this.el("notice").textContent = "";
    try { await run(); } catch (error) { if (!this.disposed) this.el("notice").textContent = error instanceof Error ? error.message : String(error); }
    finally { this.acting = false; if (!this.disposed) await this.refresh(); }
  }
  async start() {
    this.root.innerHTML = `<main>
      <header><div class="mark">↔</div><div><p class="eyebrow">GEAR ZERO · CADRE</p><h1>房间协助</h1><p class="muted">接管求助 · 本地修改 · 回传源码与试玩 · 归还房间</p></div></header>
      <section class="account"><div><strong id="environment">正在连接…</strong><p id="account" class="muted"></p></div><button id="connect">连接 Gear Zero</button><button id="logout" class="quiet">退出</button></section>
      <p id="code" role="status"></p><p id="notice" role="alert"></p><p id="connection" role="status"></p>
      <section><div class="toolbar"><button id="open-list" aria-pressed="true">待帮助</button><button id="mine-list" aria-pressed="false">我的协助</button><button id="refresh" class="quiet">刷新</button></div><p id="list-status" role="status"></p><div id="requests"></div></section>
      <section id="detail" hidden><h2 id="title"></h2><p id="requester"></p><button id="profile" class="quiet">查看公开个人信息</button><p id="status"></p><p id="bounty"></p><p id="description" style="white-space:pre-wrap"></p><p id="result"></p>
        <button id="claim" class="primary">接管房间</button><p id="claim-reason" class="muted"></p>
        <div id="work" hidden><p class="muted">房主可以随时收回房间。协助期间的消息仅用于沟通，不会启动 AI。</p>
          <details open><summary>房间对话与附件</summary><div id="messages" style="max-height:360px;overflow:auto;white-space:pre-wrap"></div></details>
          <label>给房主留言<textarea id="message" rows="3" maxlength="4000"></textarea></label><button id="send">发送留言</button>
          <div id="download-form"><h2>导入新项目</h2><label>下载到已有工作目录<select id="parent"></select></label><p id="roots-hint" class="muted"></p><label>新目录名称<input id="name" maxlength="100" /></label><button id="download" class="primary">下载并在 Cadre 打开</button></div>
          <p id="project-status" role="status"></p><p id="project-error" role="alert"></p><pre id="project-path"></pre>
          <div class="toolbar"><button id="project-open" hidden>打开本地项目</button><button id="resume" hidden>继续 / 重试下载</button><button id="recover" hidden>恢复中断的本地写回</button><button id="forget" hidden>重新下载到新目录（保留原文件）</button></div>
          <p id="upload-hint" class="muted" hidden>在本地项目修改代码，然后通过 Gear Zero Sync 回传源码与试玩。确认回传完成后，在这里填写说明并归还。</p>
          <label>修改说明<textarea id="summary" maxlength="4000" rows="3" placeholder="修改了什么、如何验证，以及需要房主注意的事项"></textarea></label>
          <div class="toolbar"><button id="complete" class="primary" disabled>完成并归还</button><button id="release" class="quiet">中止协助并归还</button></div>
        </div>
      </section><footer>macOS 本机 · 需要平台授予房间协助权限</footer></main>`;
    const on = (id: string, run: () => Promise<void>) => { this.el(id).onclick = () => { void this.action(run); }; };
    on("connect", async () => { const value = await this.call("auth.start"); this.el("code").textContent = `请在浏览器输入设备码：${value.userCode}`; this.pendingAuth = true; });
    on("logout", async () => { await this.call("auth.logout"); this.pendingAuth = false; this.clearRoom(); this.el("requests").replaceChildren(); });
    for (const [id, mine] of [["open-list", false], ["mine-list", true]] as const) on(id, async () => { this.mine = mine; this.el("open-list").setAttribute("aria-pressed", String(!mine)); this.el("mine-list").setAttribute("aria-pressed", String(mine)); this.clearRoom(); });
    on("refresh", async () => {});
    on("profile", async () => { await this.call("help.profile", { requestId: this.selected!.id }); });
    on("claim", async () => { const id = this.selected!.id; await this.call("help.claim", { requestId: id }); this.mine = true; });
    on("release", async () => { await this.call("help.release", { requestId: this.selected!.id, summary: this.el<HTMLTextAreaElement>("summary").value.trim() }); });
    on("complete", async () => { const summary = this.el<HTMLTextAreaElement>("summary").value.trim(); if (!summary) throw new Error("请填写修改说明。"); await this.call("help.complete", { requestId: this.selected!.id, summary }); });
    on("send", async () => {
      const content = this.el<HTMLTextAreaElement>("message").value.trim(); if (!content) return;
      if (this.messageKey?.content !== content) this.messageKey = { content, id: randomId() };
      await this.call("help.message", { requestId: this.selected!.id, content, clientMessageId: this.messageKey.id });
      this.messageKey = undefined; this.el<HTMLTextAreaElement>("message").value = "";
    });
    on("download", async () => {
      const name = this.el<HTMLInputElement>("name").value.trim(); const parent = this.el<HTMLSelectElement>("parent").value;
      if (!parent || !name || name === "." || name === ".." || /[\\/]/.test(name)) throw new Error("请选择工作目录，并填写单个新目录名称。");
      const id = this.selected!.id;
      await this.call("help.download", { requestId: id, parent, name }); this.autoOpen = id;
    });
    on("project-open", async () => { await this.call("help.open", { requestId: this.selected!.id }); });
    on("recover", async () => { await this.call("help.recover", { requestId: this.selected!.id }); });
    on("forget", async () => { await this.call("help.forget", { requestId: this.selected!.id }); this.autoOpen = undefined; });
    on("resume", async () => { await this.call("help.resume", { requestId: this.selected!.id }); this.autoOpen = this.selected!.id; });
    await this.bridge.connect();
    await this.refresh();
  }
  private async refresh() {
    if (this.disposed || this.refreshing || this.acting) return;
    this.refreshing = true; clearTimeout(this.timer);
    try {
      if (this.pendingAuth) {
        try { const auth = await this.call("auth.poll"); if (auth.id) { this.pendingAuth = false; this.el("code").textContent = ""; } }
        catch (error) { if ((error as { code?: string }).code !== "NETWORK") this.pendingAuth = false; throw error; }
      }
      const status = await this.call("status");
      if (this.disposed) return;
      const account = status.connected && status.server && status.accountId ? { server: status.server, accountId: status.accountId } : undefined;
      if (JSON.stringify(account) !== JSON.stringify(this.account)) { this.clearRoom(); this.el("requests").replaceChildren(); this.account = account; }
      this.el("environment").textContent = status.server ?? "Gear Zero";
      this.el("account").textContent = account ? `已连接：${status.name ?? account.accountId}` : "请先连接 Gear Zero";
      if (!account || !status.capabilities?.roomAssistance || !status.canAssistRooms) {
        this.clearRoom(); this.el("requests").replaceChildren();
        this.el("list-status").textContent = !account ? "连接后查看房间求助。" : !status.capabilities?.roomAssistance ? "此服务端尚不支持房间协助，请先升级。" : "当前账号没有房间协助权限，请联系平台管理员。";
        return;
      }
      const generation = this.generation;
      const list = await this.call("help.list", { mine: this.mine });
      if (this.disposed || generation !== this.generation) return;
      this.el("requests").replaceChildren();
      this.el("list-status").textContent = list.items?.length ? `${list.items.length} 个房间` : this.mine ? "还没有你接管的房间。" : "当前没有待帮助的房间。";
      for (const row of [...(list.items ?? [])].sort((a, b) => (b.bountyCoins ?? 0) - (a.bountyCoins ?? 0) || a.createdAt.localeCompare(b.createdAt))) {
        const button = this.root.ownerDocument.createElement("button");
        button.className = "help-card";
        const avatar = this.root.ownerDocument.createElement("img");
        avatar.alt = ""; avatar.width = 38; avatar.height = 38;
        avatar.src = createAvatar(adventurer, { seed: row.requester?.avatarSeed || row.requesterId || row.id, scale: 80, backgroundColor: ["d5eee3"] }).toDataUri();
        const text = this.root.ownerDocument.createElement("span");
        const title = this.root.ownerDocument.createElement("strong");
        title.textContent = `${row.title} / ${row.roomName} · ${(row.bountyCoins ?? 0) > 0 ? `${row.bountyCoins} 金币` : "免费协助"}`;
        const byline = this.root.ownerDocument.createElement("span");
        const date = new Date(row.createdAt);
        byline.textContent = `${row.requester?.displayName ?? "求助者"}${row.requesterId === account.accountId ? " · 你发布的" : ""} · ${statuses[row.status] ?? row.status} · ${Number.isNaN(date.getTime()) ? "" : date.toLocaleString("zh-CN")}`;
        const excerpt = this.root.ownerDocument.createElement("span"); excerpt.textContent = (row.description ?? "").slice(0, 180);
        text.append(title, byline, excerpt); button.append(avatar, text);
        button.onclick = () => { void this.action(async () => { this.clearRoom(); this.selected = row; this.el<HTMLInputElement>("name").value = `zero-help-${row.id}`; }); };
        this.el("requests").append(button);
      }
      if (this.selected) await this.refreshRoom(generation);
      this.el("connection").textContent = "";
    } catch (error) {
      if (!this.disposed) {
        // Stop exposing cached conversation on authorization loss; network failures keep the selected room retryable.
        const code = (error as { code?: string }).code;
        if (code && !["NETWORK", "HELP_NOT_DOWNLOADED"].includes(code)) this.clearRoom();
        this.el("connection").textContent = `刷新失败，正在重试：${error instanceof Error ? error.message : String(error)}`;
      }
    } finally { this.refreshing = false; if (!this.disposed) this.timer = setTimeout(() => { void this.refresh(); }, 3000); }
  }
  private async refreshRoom(generation: number) {
    const id = this.selected!.id;
    const valid = () => !this.disposed && generation === this.generation && id === this.selected?.id;
    const row = await this.call<HelpRequest>("help.detail", { requestId: id }); if (!valid()) return;
    this.selected = row;
    const claimed = row.status === "claimed" && row.helperId === this.account?.accountId;
    this.el("detail").hidden = false; this.el("title").textContent = `${row.title} / ${row.roomName}`;
    this.el("description").textContent = row.description;
    this.el("requester").textContent = `求助者：${row.requester?.displayName ?? "未知用户"}`;
    this.el<HTMLButtonElement>("profile").hidden = !row.requesterId;
    this.el("bounty").textContent = `${row.bountyCoins ?? 0} 金币 · ${settlements[row.settlementStatus ?? "free"] ?? row.settlementStatus}`;
    this.el("status").textContent = `${statuses[row.status] ?? row.status}${row.helperName ? ` · ${row.helperName}` : ""}${row.busy ? " · 等待云端任务完成" : ""}`;
    this.el("result").textContent = row.summary;
    this.el<HTMLButtonElement>("claim").hidden = row.status !== "open";
    const own = row.requesterId === this.account?.accountId;
    this.el<HTMLButtonElement>("claim").disabled = row.busy || own;
    this.el("claim-reason").textContent = row.status === "open" ? own ? "你发布的求助：不能接管自己的房间，请等待其他小帮手。" : row.busy ? errors.game_busy! : (row.bountyCoins ?? 0) > 0 ? "完成回传并归还后，悬赏全额计入你的金币余额。中止协助会全额退还求助者。" : "这是历史免费求助，完成后不发放金币奖励。" : "";
    this.el("work").hidden = !claimed;
    if (!claimed) { this.el("messages").replaceChildren(); this.cursor = 0; return; }
    const messages = await this.call<{ items: Message[]; cursor: number }>("help.messages", { requestId: id, after: this.cursor }); if (!valid()) return;
    for (const message of messages.items) {
      const item = this.root.ownerDocument.createElement("p"); item.textContent = messageText(message);
      for (const attachment of message.attachments ?? []) {
        const button = this.root.ownerDocument.createElement("button"); button.textContent = `下载附件：${attachment.fileName}`;
        button.onclick = () => { void this.action(async () => {
          const chunks: Uint8Array<ArrayBuffer>[] = [];
          for (let offset = 0; ; offset += 4 * 1024 * 1024) {
            const data = await this.call<{ base64: string }>("help.attachment", { requestId: id, attachmentId: attachment.id, offset }); if (!valid()) return;
            const chunk = Uint8Array.from(atob(data.base64), c => c.charCodeAt(0));
            if (offset + chunk.length > 128 * 1024 * 1024) throw new Error("附件超过 128 MiB 下载限制。");
            chunks.push(chunk);
            if (chunk.length < 4 * 1024 * 1024) break;
          }
          const url = URL.createObjectURL(new Blob(chunks, { type: "application/octet-stream" }));
          const link = this.root.ownerDocument.createElement("a"); link.href = url; link.download = attachment.fileName; link.click(); setTimeout(() => URL.revokeObjectURL(url), 1000);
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
    this.el("roots-hint").textContent = roots.items.length ? "将在所选目录内创建独立项目，不覆盖已有文件。" : "请先在 Cadre 添加一个本地工作目录，作为源码下载的位置。";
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
    this.el("project-open").hidden = !ready && !state?.head;
    this.el("recover").hidden = !state?.recoveryRequired || !!project.active; this.el("upload-hint").hidden = !ready;
    this.el("resume").hidden = !state || ready || !!project.active || !!state.recoveryRequired;
    this.el("project-path").textContent = project.path ?? "";
    this.el("project-error").textContent = localError || state?.error || state?.connectionError || "";
    this.el("project-status").textContent = state ? `${phases[state.phase] ?? state.phase}${state.phase === "ready" && state.helpImportId ? " · 源码与试玩已回传" : !project.active && !ready ? " · 请继续任务" : ""}` : "";
    this.el<HTMLButtonElement>("complete").disabled = !ready || !state?.helpImportId;
    if (ready && this.autoOpen === id) { this.autoOpen = undefined; await this.call("help.open", { requestId: id }); }
  }
  dispose() { this.disposed = true; this.generation++; clearTimeout(this.timer); this.bridge.dispose(); }
}
