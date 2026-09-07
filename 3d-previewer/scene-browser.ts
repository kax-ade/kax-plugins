import type { CadreBridge } from "@cadre/plugin-frame-runtime";
import type { ViewerFile } from "./contract.js";
import type { SceneRef, SceneNode, ScenePreview, SceneEnvelope } from "./scene-contract.js";

declare global { interface HTMLElement { _pbrSelect?: (paths: string[], isolate: boolean) => void } }
const element = <K extends keyof HTMLElementTagNameMap>(tag: K, text?: string): HTMLElementTagNameMap[K] => {
  const item = document.createElement(tag); if (text) item.textContent = text; return item;
};
export class SceneBrowser {
  readonly host = element("section");
  private readonly scenes = element("select");
  private readonly search = element("input");
  private readonly list = element("div");
  private readonly details = element("div");
  private readonly status = element("div");
  private readonly groupName = element("input");
  private readonly prompt = element("textarea");
  private readonly groups = element("select");
  private readonly improve: HTMLButtonElement;
  private refs: SceneRef[] = [];
  private nodes: SceneNode[] = [];
  private selected = new Set<string>();
  private data?: ScenePreview;
  private ref?: SceneRef;
  private ticket = 0;
  private canWrite = false;
  private isolated = false;
  private sending = false;
  constructor(private bridge: CadreBridge, private stage: HTMLElement, private preview: (file: ViewerFile) => Promise<void>) {
    this.host.className = "scene-assets";
    this.host.hidden = true;
    const title = element("strong", "Godot 场景资产");
    this.scenes.setAttribute("aria-label", "Godot 场景");
    this.scenes.addEventListener("change", () => void this.openScene());
    this.search.placeholder = "搜索宝箱、树木或节点路径";
    this.search.setAttribute("aria-label", "搜索场景资产");
    this.search.addEventListener("input", () => this.renderNodes());
    this.list.className = "scene-nodes";
    this.list.setAttribute("role", "group"); this.list.setAttribute("aria-label", "场景物体");
    this.details.className = "scene-details";
    this.status.setAttribute("role", "status");
    const actions = element("div"); actions.className = "scene-actions";
    actions.append(this.button("单独查看", () => { this.isolated = true; this.showSelection(); }), this.button("场景位置", () => { this.isolated = false; this.showSelection(); }), this.button("取消选择", () => { this.selected.clear(); this.showSelection(); this.renderNodes(); }));
    this.groupName.placeholder = "资产组名称，例如：庭院树木"; this.groupName.setAttribute("aria-label", "资产组名称");
    this.groups.setAttribute("aria-label", "已保存资产组");
    this.groups.addEventListener("change", () => {
      const group = this.data?.groups.find(g => g.name === this.groups.value);
      if (!group) return;
      if (group.fingerprint !== this.data?.fingerprint) { this.message("场景已变更，请重新选择节点并保存该组。"); return; }
      this.selected = new Set(group.nodes); this.groupName.value = group.name; this.isolated = true; this.showSelection(); this.renderNodes();
    });
    this.prompt.placeholder = "描述希望怎样改进选中的资产…"; this.prompt.setAttribute("aria-label", "资产改进要求");
    this.improve = this.button("交给 AI 改进", () => void this.send()); this.improve.disabled = true;
    const note = element("small", "读取已保存的场景，不运行游戏脚本。按住 Ctrl / ⌘ 点击预览可多选，或勾选零件保存为资产组。");
    this.host.append(title, this.button("打开来源场景", () => { if (this.ref) void this.bridge.call("scene.source", {projectId:this.ref.projectId,scene:this.ref.path}).catch(e => this.message(String(e))); }), this.scenes, this.button("刷新场景", () => void this.reload()), this.search, this.groups, this.list, actions, this.details, this.groupName, this.button("保存资产组", () => void this.saveGroup()), this.prompt, this.improve, this.status, note);
    stage.addEventListener("pbr-object-select", event => {
      if (this.host.hidden || !this.data) return;
      const detail = (event as CustomEvent<{ path: string; additive: boolean }>).detail;
      let path = detail.path.split("#")[0]!;
      if (!this.nodes.some(n => n.path === path)) return;
      if (!detail.additive) this.selected.clear();
      if (this.selected.has(path)) this.selected.delete(path); else this.selected.add(path);
      this.showSelection(); this.renderNodes();
    });
  }
  private button(label: string, action: () => void): HTMLButtonElement { const b = element("button", label); b.type = "button"; b.addEventListener("click", action); return b; }
  private message(message: string): void { this.status.textContent = message; }
  private async call<T>(method: string, params: unknown = {}): Promise<T> {
    const answer = await this.bridge.call(method, params) as SceneEnvelope<T>;
    if (!answer.ok) throw new Error(answer.error.message); return answer.value;
  }
  async reload(): Promise<void> {
    const generation = ++this.ticket;
    try {
      this.message("正在查找 Godot 场景…");
      const [catalog, capabilities] = await Promise.all([
        this.call<{scenes: SceneRef[]; truncated: boolean}>("scene.list"),
        this.bridge.call("scene.capabilities") as Promise<{canWrite: boolean}>,
      ]);
      if (generation !== this.ticket || this.host.hidden) return;
      this.canWrite = capabilities.canWrite;
      this.refs = catalog.scenes; this.scenes.replaceChildren();
      for (const ref of this.refs) this.scenes.add(new Option(`${ref.projectId} · ${ref.path}`, JSON.stringify([ref.projectId, ref.path])));
      const previous = this.ref && this.refs.find(r => r.path === this.ref!.path && r.projectId === this.ref!.projectId);
      const preferred = previous ?? this.refs.find(r => /garden\.tscn$/.test(r.path)) ?? this.refs.find(r => r.isMain) ?? this.refs[0];
      if (preferred) { this.scenes.value = JSON.stringify([preferred.projectId, preferred.path]); await this.openScene(); }
      else this.message("没有找到 Godot 场景。");
      if (catalog.truncated) this.message("场景列表达到上限，部分场景未列出。");
    } catch (e) { this.message(String(e)); }
  }
  deactivate(): void { this.host.hidden = true; this.ticket++; void this.call("scene.cancel").catch(() => undefined); }
  async activate(): Promise<void> { this.host.hidden = false; await this.reload(); }
  private async openScene(): Promise<void> {
    const current = ++this.ticket;
    await this.call("scene.cancel").catch(() => undefined);
    if (current !== this.ticket || this.host.hidden) return;
    const ref = this.refs.find(r => JSON.stringify([r.projectId, r.path]) === this.scenes.value);
    if (!ref) return;
    this.ref = ref; this.data = undefined; this.nodes = []; this.selected.clear(); this.renderNodes(); this.improve.disabled = true;
    this.message("Godot 正在提取场景中的几何体和材质…");
    try {
      const params = { projectId: ref.projectId, scene: ref.path };
      let answer = await this.call<ScenePreview>("scene.preview", params);
      if (current !== this.ticket) return;
      this.data = answer;
      this.nodes = [...answer.nodes];
      while (answer.next !== null) {
        answer = await this.call<ScenePreview>("scene.preview", {...params, fingerprint: this.data.fingerprint, offset: answer.next});
        if (current !== this.ticket) return;
        this.nodes.push(...answer.nodes);
      }
      this.renderNodes(); this.renderGroups();
      await this.preview({relative: this.data.file, kind: "glb"});
      if (current !== this.ticket) return;
      this.showSelection();
      this.message(`${this.nodes.length} 个场景节点。${this.data.warnings.join("；")}`);
    } catch (e) { if (current === this.ticket) this.message(String(e)); }
  }
  private renderGroups(): void {
    this.groups.replaceChildren(new Option("已保存的资产组…", ""));
    for (const group of this.data?.groups ?? []) this.groups.add(new Option(group.name + (group.fingerprint !== this.data?.fingerprint ? "（来源已变化）" : ""), group.name));
  }
  private renderNodes(): void {
    const query = this.search.value.toLocaleLowerCase(); this.list.replaceChildren();
    for (const node of this.nodes.filter(n => !query || `${n.name} ${n.path} ${n.type} ${n.meshKind ?? ""} ${n.materials.join(" ")}`.toLocaleLowerCase().includes(query))) {
      const row = element("label"); row.className = "scene-node"; row.dataset.nodePath = node.path;
      const check = element("input"); check.type = "checkbox"; check.checked = this.selected.has(node.path); check.setAttribute("aria-label", node.path);
      check.addEventListener("change", () => { if (check.checked) this.selected.add(node.path); else this.selected.delete(node.path); this.showSelection(); });
      const name = element("span", `${node.path === "." ? "整个场景" : (node.name.startsWith("@") ? `${node.meshKind ?? node.type} · ${node.name}` : node.name)}${node.instances ? ` × ${node.instances}` : ""}${node.visible ? "" : "（隐藏）"}`);
      name.title = `${node.path}\n${node.type} · ${node.meshes} meshes`;
      row.style.paddingLeft = `${Math.min(4, node.path.split("/").length - 1) * 10}px`;
      row.append(check, name); this.list.append(row);
    }
  }
  private showSelection(): void {
    if (this.host.hidden) return;
    this.stage._pbrSelect?.([...this.selected], this.isolated);
    this.details.replaceChildren(element("div", this.ref?.path ?? ""));
    for (const path of this.selected) {
      const node = this.nodes.find(n => n.path === path);
      this.details.append(element("div", `${path} · ${node?.type ?? ""} ${node?.materials.join(", ") ?? ""} ${node?.position ? "位置 " + node.position.map(n => n.toFixed(2)).join(", ") : ""}`));
    }
    this.improve.disabled = this.sending || !this.canWrite || this.selected.size === 0 || !this.data;
  }
  private async saveGroup(): Promise<void> {
    if (!this.ref || !this.data || !this.selected.size) { this.message("请先选择资产零件。"); return; }
    try {
      const result = await this.call<{groups: ScenePreview["groups"]}>("scene.group.save", {projectId:this.ref.projectId, scene:this.ref.path, fingerprint:this.data.fingerprint, nodes:[...this.selected], name:this.groupName.value.trim()});
      this.data.groups = result.groups; this.renderGroups(); this.message("资产组已保存，游戏场景未改动。");
    } catch(e) { this.message(String(e)); }
  }
  private async send(): Promise<void> {
    if (this.sending) return;
    if (!this.data || !this.ref || !this.selected.size || !this.prompt.value.trim()) { this.message("请选中资产并填写改进要求。"); return; }
    const generation = this.ticket;
    this.sending = true;
    const prompt = this.prompt.value.trim();
    this.improve.disabled = true;
    try {
      this.message("正在准备选中资产的独立模型…");
      const context = {projectId:this.ref.projectId, scene:this.ref.path, fingerprint:this.data.fingerprint, nodes:[...this.selected]};
      const snapshot = await this.call<ScenePreview>("scene.preview", context);
      if (generation !== this.ticket || this.host.hidden) return;
      const result = await this.bridge.call("scene.improve", {...context, prompt, file:snapshot.file, scripts:snapshot.scripts}) as {sent:boolean};
      this.message(result.sent ? "已将资产、来源节点和改进要求交给当前 AI 会话。" : "请先打开此项目的可写 AI 会话，再发送改进要求。");
    } catch(e) { this.message(String(e)); } finally { this.sending = false; this.showSelection(); }
  }
}
