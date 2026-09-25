import type { CadreBridge } from "@cadre/plugin-frame-runtime";
import type { ViewerFile } from "./contract.js";
import type { SceneRef, SceneNode, ScenePreview, SceneEnvelope, AssetCategory } from "./scene-contract.js";

import { ASSET_CATEGORIES } from "./scene-contract.js";
import { sceneAssets, includesPath, isHistoryScene, type SceneAsset } from "./scene-library.js";

declare global { interface HTMLElement { _pbrSelect?: (paths: string[], isolate: boolean) => void; _pbrThumbnail?: (paths: string[]) => string } }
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
  private readonly category = element("select");
  private readonly view = element("select");
  private readonly inspector = element("details");
  private readonly request = element("section");
  private readonly groupCategory = element("select");
  private assets: SceneAsset[] = [];
  private observer?: IntersectionObserver;
  private thumbnailCache = new Map<string, string>();
  private thumbnailQueue = new Map<HTMLButtonElement, SceneAsset>();
  private thumbnailTimer?: ReturnType<typeof setTimeout>;
  private ready = false;
  private refs: SceneRef[] = [];
  private nodes: SceneNode[] = [];
  private selected = new Set<string>();
  private data?: ScenePreview;
  private ref?: SceneRef;
  private ticket = 0;
  private canWrite = false;
  private isolated = false;
  private sending = false;
  constructor(private bridge: CadreBridge, private stage: HTMLElement, private preview: (file: ViewerFile) => Promise<boolean>, private resetPreview: () => void = () => undefined) {
    this.host.className = "scene-assets";
    this.host.hidden = true;
    const title = element("strong", "Godot 场景资产");
    this.scenes.setAttribute("aria-label", "Godot 场景");
    this.scenes.addEventListener("change", () => void this.openScene());
    this.search.placeholder = "搜索宝箱、树木或节点路径";
    this.search.setAttribute("aria-label", "搜索场景资产");
    this.search.addEventListener("input", () => this.renderNodes());
    this.category.setAttribute("aria-label", "资产分类");
    this.category.addEventListener("change", () => this.renderNodes());
    this.view.setAttribute("aria-label", "资产浏览方式");
    this.view.add(new Option("缩略图资产库", "assets")); this.view.add(new Option("全部节点（高级）", "nodes"));
    this.view.addEventListener("change", () => this.renderNodes());
    this.groupCategory.setAttribute("aria-label", "资产组分类");
    for (const [key, name] of Object.entries(ASSET_CATEGORIES)) this.groupCategory.add(new Option(name, key));
    this.list.className = "scene-nodes";
    this.list.setAttribute("role", "group"); this.list.setAttribute("aria-label", "场景物体");
    this.details.className = "scene-details";
    this.status.setAttribute("role", "status");
    const actions = element("div"); actions.className = "scene-actions";
    actions.append(this.button("单独查看", () => { this.isolated = true; this.showSelection(); }), this.button("回到场景位置", () => { this.isolated = false; this.showSelection(); }), this.button("取消选择", () => { this.selected.clear(); this.showSelection(); this.renderNodes(); }));
    this.groupName.placeholder = "资产组名称，例如：庭院树木"; this.groupName.setAttribute("aria-label", "资产组名称");
    this.groups.setAttribute("aria-label", "已保存资产组");
    this.groups.addEventListener("change", () => {
      if (!this.ready) return;
      const group = this.data?.groups.find(g => g.name === this.groups.value);
      if (!group) return;
      if (group.fingerprint !== this.data?.fingerprint || group.nodes.some(p => !this.nodes.some(n => n.path === p))) { this.message("场景已变更，请重新选择节点并保存该组。"); return; }
      this.selected = new Set(group.nodes); this.groupName.value = group.name; this.groupCategory.value = group.category ?? "unorganized"; this.isolated = true; this.showSelection(); this.renderNodes();
    });
    this.prompt.placeholder = "描述希望怎样改进选中的资产…"; this.prompt.setAttribute("aria-label", "资产改进要求");
    this.improve = this.button("交给 AI 改进", () => void this.send()); this.improve.disabled = true;
    this.inspector.className = "scene-inspector";
    this.inspector.append(element("summary", "资产详情"), this.details, this.groups, this.groupName, this.groupCategory,
      this.button("保存资产组", () => void this.saveGroup()),
      this.button("打开来源场景", () => { if (this.ref) void this.bridge.call("scene.source", {projectId:this.ref.projectId,scene:this.ref.path}).catch(e => this.message(String(e))); }));
    this.request.className = "scene-request"; this.request.hidden = true;
    this.request.append(this.prompt, this.improve);
    const note = element("details"); note.className = "scene-note";
    note.append(element("summary", "预览说明"), element("small", "读取已保存的场景，不运行游戏脚本。卡片选择完整物体；Ctrl / ⌘ 点击可多选。需要零件时切换全部节点。"));
    this.host.append(title, this.scenes, this.category, this.search, this.view, this.list, actions, this.inspector, this.request, this.status, note);
    stage.addEventListener("pbr-object-select", event => {
      if (this.host.hidden || !this.data || !this.ready) return;
      const detail = (event as CustomEvent<{ path: string; additive: boolean }>).detail;
      const path = detail.path.split("#")[0]!;
      if (!this.nodes.some(n => n.path === path)) return;
      const asset = this.view.value === "assets" ? this.assets.find(a => !a.stale && a.paths.some(p => includesPath(p, path))) : undefined;
      this.selectPaths(asset?.paths ?? [path], detail.additive);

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
    this.ready = false; this.selected.clear(); this.stopThumbnails(); this.showSelection();
    this.resetPreview();
    try {
      this.message("正在查找 Godot 场景…");
      const [catalog, capabilities] = await Promise.all([
        this.call<{scenes: SceneRef[]; truncated: boolean}>("scene.list"),
        this.bridge.call("scene.capabilities") as Promise<{canWrite: boolean; preferredScene?: {projectId:string; path:string}}>,
      ]);
      if (generation !== this.ticket || this.host.hidden) return;
      this.canWrite = capabilities.canWrite;
      this.refs = catalog.scenes; this.scenes.replaceChildren();
      for (const history of [false, true]) {
        const group = element("optgroup"); group.label = history ? "历史与其他场景" : "游戏场景";
        for (const ref of this.refs.filter(r => isHistoryScene(r) === history)) group.append(new Option(`${ref.path.replace(/^res:\/\//, "")}${ref.projectId === "." ? "" : " · " + ref.projectId}`, JSON.stringify([ref.projectId, ref.path])));
        if (group.children.length) this.scenes.append(group);
      }
      const previous = this.ref && this.refs.find(r => r.path === this.ref!.path && r.projectId === this.ref!.projectId);
      const remembered = this.refs.find(r => r.projectId === capabilities.preferredScene?.projectId && r.path === capabilities.preferredScene.path);
      const preferred = previous ?? remembered ?? this.refs.find(r => r.isMain && !isHistoryScene(r)) ?? this.refs.find(r => !isHistoryScene(r)) ?? this.refs[0];
      if (preferred) { this.scenes.value = JSON.stringify([preferred.projectId, preferred.path]); await this.openScene(); }
      else this.message("没有找到 Godot 场景。");
      if (catalog.truncated) this.message("场景列表达到上限，部分场景未列出。");
    } catch (e) { this.message(String(e)); }
  }
  deactivate(): void { this.host.hidden = true; this.ticket++; this.stopThumbnails(); void this.call("scene.cancel").catch(() => undefined); }
  async activate(): Promise<void> { this.host.hidden = false; await this.reload(); }
  private async openScene(): Promise<void> {
    const current = ++this.ticket;
    this.ready = false; this.selected.clear(); this.stopThumbnails(); this.showSelection();
    this.resetPreview();
    this.groupName.value = ""; this.groupCategory.value = "unorganized";
    await this.call("scene.cancel").catch(() => undefined);
    if (current !== this.ticket || this.host.hidden) return;
    const ref = this.refs.find(r => JSON.stringify([r.projectId, r.path]) === this.scenes.value);
    if (!ref) return;
    this.stopThumbnails(); this.ready = false;
    this.ref = ref; this.data = undefined; this.nodes = []; this.assets = []; this.selected.clear(); this.search.value = ""; this.category.value = "all";
    this.renderNodes(); this.showSelection(); this.improve.disabled = true;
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
      this.rebuildAssets(); this.renderGroups();
      const loaded = await this.preview({relative: this.data.file, kind: "glb"});
      if (current !== this.ticket) return;
      if (!loaded) throw new Error("场景预览加载失败，请刷新后重试。");
      this.ready = true; this.renderNodes(); this.showSelection();
      void this.bridge.call("scene.remember", {projectId:ref.projectId,path:ref.path}).catch(() => undefined);
      this.message(`${this.assets.filter(a => a.category !== "unorganized").length} 项资产 · ${this.nodes.length} 个场景节点。${this.data.warnings.length ? " 部分自定义材质为近似预览。" : ""}`);
      this.status.title = this.data.warnings.join("\n");
    } catch (e) { if (current === this.ticket) this.message(String(e)); }
  }
  private renderGroups(): void {
    this.groups.replaceChildren(new Option("已保存的资产组…", ""));
    for (const group of this.data?.groups ?? []) this.groups.add(new Option(group.name + (group.fingerprint !== this.data?.fingerprint ? "（来源已变化）" : ""), group.name));
  }
  private rebuildAssets(): void {
    this.assets = sceneAssets(this.nodes, this.data?.groups ?? [], this.data?.fingerprint ?? "");
    const previous = this.category.value;
    this.category.replaceChildren(new Option("全部资产", "all"));
    for (const [key, name] of Object.entries(ASSET_CATEGORIES)) {
      const count = this.assets.filter(a => a.category === key).length;
      if (count) this.category.add(new Option(`${name} · ${count}`, key));
    }
    this.category.value = [...this.category.options].some(o => o.value === previous) ? previous : "all";
  }
  private selectPaths(paths: string[], additive: boolean): void {
    if (!this.ready) return;
    if (!additive) this.selected.clear();
    const group = !additive ? this.data?.groups.find(g => g.fingerprint === this.data?.fingerprint && g.nodes.length === paths.length && g.nodes.every(p => paths.includes(p))) : undefined;
    this.groupName.value = group?.name ?? "";
    this.groupCategory.value = group?.category ?? "unorganized";
    const remove = additive && paths.every(p => this.selected.has(p));
    for (const path of paths) { if (remove) this.selected.delete(path); else this.selected.add(path); }
    this.isolated = true; this.showSelection(); this.renderNodes();
  }
  private stopThumbnails(): void {
    this.observer?.disconnect(); this.thumbnailQueue.clear();
    clearTimeout(this.thumbnailTimer); this.thumbnailTimer = undefined;
  }
  private queueThumbnail(button: HTMLButtonElement, asset: SceneAsset): void {
    this.thumbnailQueue.set(button, asset);
    if (this.thumbnailTimer !== undefined) return;
    const next = () => {
      this.thumbnailTimer = undefined;
      if (!this.ready || this.host.hidden) return;
      const entry = this.thumbnailQueue.entries().next().value;
      if (!entry) return;
      const [target, item] = entry; this.thumbnailQueue.delete(target);
      if (target.isConnected) {
        const key = JSON.stringify([this.ref, this.data?.fingerprint, [...item.paths].sort()]);
        try {
          const data = this.thumbnailCache.get(key) ?? this.stage._pbrThumbnail?.(item.paths);
          if (!data) throw new Error("缩略图尚未准备好");
          if (this.thumbnailCache.size >= 128) this.thumbnailCache.delete(this.thumbnailCache.keys().next().value!);
          this.thumbnailCache.set(key, data);
          const image = element("img"); image.src = data; image.alt = item.name + "预览";
          target.replaceChildren(image); target.disabled = false; target.setAttribute("aria-label", "预览：" + item.name); target.onclick = event => this.selectPaths(item.paths, event.ctrlKey || event.metaKey || event.shiftKey);
        } catch {
          target.textContent = "重试缩略图"; target.disabled = false;
          target.setAttribute("aria-label", "重试缩略图：" + item.name);
          target.onclick = () => this.queueThumbnail(target, item);
        }
      }
      if (this.thumbnailQueue.size) this.thumbnailTimer = setTimeout(next, 24);
    };
    this.thumbnailTimer = setTimeout(next, 0);
  }
  private renderNodes(): void {
    this.stopThumbnails();
    const focused = this.list.contains(document.activeElement) ? (document.activeElement?.closest(".scene-card") as HTMLElement | null)?.dataset.assetId : undefined;
    const query = this.search.value.trim().toLocaleLowerCase(); this.list.replaceChildren();
    this.list.classList.toggle("scene-cards", this.view.value === "assets");
    this.category.hidden = this.view.value === "nodes";
    if (this.view.value === "assets") {
      if (typeof IntersectionObserver !== "undefined") this.observer = new IntersectionObserver(entries => {
        for (const entry of entries) {
          const target = entry.target as HTMLButtonElement;
          const asset = this.assets.find(a => a.id === target.dataset.assetId);
          if (entry.isIntersecting && asset) this.queueThumbnail(target, asset);
          else this.thumbnailQueue.delete(target);
        }
      }, {root:this.list, rootMargin:"0px"});
      const shown = this.assets.filter(a => (this.category.value === "all" ? a.category !== "unorganized" || !!query : a.category === this.category.value) && (!query || a.search.includes(query)));
      for (const asset of shown) {
        const card = element("article"); card.className = "scene-card"; card.dataset.assetId = asset.id;
        const thumb = element("button", asset.stale ? "需重新核对" : "正在生成预览…"); thumb.type = "button"; thumb.className = "scene-thumbnail"; thumb.dataset.assetId = asset.id; thumb.disabled = asset.stale; thumb.onclick = event => this.selectPaths(asset.paths, event.ctrlKey || event.metaKey || event.shiftKey);
        const choose = this.button(asset.name, () => undefined); choose.onclick = event => this.selectPaths(asset.paths, event.ctrlKey || event.metaKey || event.shiftKey);
        choose.className = "scene-card-select"; choose.disabled = asset.stale;
        choose.setAttribute("aria-pressed", String(asset.paths.every(p => this.selected.has(p))));
        card.append(thumb, choose, element("small", asset.stale ? "来源已变化 · 需重新核对" : `${asset.parts} 个零件`));
        this.list.append(card);
        if (this.ready && !asset.stale) {
          if (this.observer) this.observer.observe(thumb); else this.queueThumbnail(thumb, asset);
        }
      }
      if (focused) [...this.list.querySelectorAll<HTMLButtonElement>(".scene-card-select")].find(b => (b.closest(".scene-card") as HTMLElement).dataset.assetId === focused)?.focus({preventScroll:true});
      if (!shown.length) this.list.append(element("small", "没有匹配的资产。可切换“未整理”或“全部节点”查找零件。"));
      return;
    }
    for (const node of this.nodes.filter(n => !query || `${n.name} ${n.path} ${n.type} ${n.meshKind ?? ""} ${n.materials.join(" ")}`.toLocaleLowerCase().includes(query))) {
      const row = element("label"); row.className = "scene-node"; row.dataset.nodePath = node.path;
      const check = element("input"); check.type = "checkbox"; check.checked = this.selected.has(node.path); check.setAttribute("aria-label", node.path);
      check.disabled = !this.ready;
      check.addEventListener("change", () => { if (!this.ready) return; if (check.checked) this.selected.add(node.path); else this.selected.delete(node.path); this.showSelection(); });
      const name = element("span", `${node.path === "." ? "整个场景" : node.name}${node.instances ? ` × ${node.instances}（批量）` : ""}${node.visible ? "" : "（隐藏）"}`);
      name.title = `${node.path}\n${node.type} · ${node.meshes} meshes`;
      row.style.paddingLeft = `${Math.min(4, node.path.split("/").length - 1) * 10}px`;
      row.append(check, name); this.list.append(row);
    }
  }
  private showSelection(): void {
    if (this.host.hidden) return;
    if (this.ready) this.stage._pbrSelect?.([...this.selected], this.isolated);
    this.request.hidden = this.selected.size === 0;
    this.details.replaceChildren(element("div", this.ref?.path ?? ""));
    for (const path of this.selected) {
      const node = this.nodes.find(n => n.path === path);
      this.details.append(element("div", `${path} · ${node?.type ?? ""} ${node?.materials.join(", ") ?? ""} ${node?.position ? "位置 " + node.position.map(n => n.toFixed(2)).join(", ") : ""}`));
    }
    if (this.selected.size) {
      const parts = element("details"); parts.append(element("summary", "展开零件"));
      for (const node of this.nodes.filter(n => [...this.selected].some(p => includesPath(p, n.path)))) {
        const button = this.button(node.name, () => this.selectPaths([node.path], false));
        button.title = node.path; parts.append(button);
      }
      this.details.append(parts);
    }
    this.improve.disabled = this.sending || !this.canWrite || this.selected.size === 0 || !this.data || !this.ready;
  }
  private async saveGroup(): Promise<void> {
    if (!this.ready || !this.ref || !this.data || !this.selected.size) { this.message("请先选择资产零件。"); return; }
    const generation = this.ticket;
    try {
      const result = await this.call<{groups: ScenePreview["groups"]}>("scene.group.save", {projectId:this.ref.projectId, scene:this.ref.path, fingerprint:this.data.fingerprint, nodes:[...this.selected], name:this.groupName.value.trim(), category:this.groupCategory.value as AssetCategory});
      if (generation !== this.ticket || this.host.hidden || !this.data) return;
      this.data.groups = result.groups; this.rebuildAssets(); this.renderGroups(); this.renderNodes(); this.message("资产组已保存，游戏场景未改动。");
    } catch(e) { if (generation === this.ticket && !this.host.hidden) this.message(String(e)); }
  }
  private async send(): Promise<void> {
    if (this.sending || !this.ready) return;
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
