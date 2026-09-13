import * as React from "react";
import { useEffect, useRef, useState } from "react";
import { unwrap, type Account, type Asset, type AssetPage, type Bridge, type Bytes, type ImportResult } from "./contract.js";
import { renderModel } from "./preview.js";

const types = [["", "全部资产"], ["3d_model", "3D 模型"], ["2d_image", "图片"], ["audio", "音频"], ["pbr_material", "PBR 材质"]];
const environments = [["https://zero-staging.alayalab.ai", "Staging"], ["https://zero.alayalab.ai", "Production"], ["http://127.0.0.1:8082", "本地测试"], ["preview", "PR Preview"]];
const typeName = (asset: Asset) => types.find(([id]) => id === asset.assetType)?.[1] ?? asset.assetType;
const size = (bytes: number) => bytes < 1024 * 1024 ? `${Math.ceil(bytes / 1024)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
const title = (asset: Asset) => asset.prompt?.trim() || asset.assetId;
class StaleRequest extends Error {}
type Request = <T>(method: string, params?: Record<string, unknown>) => Promise<T>;

function Preview({ asset, request, thumbnail }: { asset: Asset; request: Request; thumbnail?: string }) {
  const host = useRef<HTMLDivElement>(null);
  const [error, setError] = useState("");
  const [url, setUrl] = useState("");
  const [loading, setLoading] = useState(false);
  const [zoom, setZoom] = useState(false);
  const image = ["png", "jpg", "jpeg", "webp"].includes(asset.format);
  const model = asset.assetType === "3d_model" && ["glb", "gltf", "fbx"].includes(asset.format);
  const audio = asset.assetType === "audio" && ["mp3", "wav", "ogg", "m4a"].includes(asset.format);
  useEffect(() => {
    let alive = true, objectUrl = "", cleanup: (() => void) | undefined;
    const stage = document.createElement("div"); stage.className = "model-stage";
    const parent = host.current;
    setError(""); setUrl(""); setZoom(false);
    if (!image && !model && !audio) return;
    setLoading(true);
    if (model) parent?.replaceChildren(stage);
    void (async () => {
      try {
        const data = await request<Bytes>("assets.read", { assetId: asset.assetId });
        if (!alive) return;
        if (model) {
          const renderer = renderModel(stage, data.bytes, asset.format,
            name => request<Bytes>("host.environment", { name }), () => alive,
            message => { if (alive) setError(message); });
          cleanup = renderer.dispose;
          await renderer.ready;
          if (!alive) cleanup();
        } else {
          objectUrl = URL.createObjectURL(new Blob([data.bytes], { type: data.mime }));
          setUrl(objectUrl);
        }
      } catch (error) { if (alive && !(error instanceof StaleRequest)) setError(error instanceof Error ? error.message : "预览失败。"); }
      finally { if (alive) setLoading(false); }
    })();
    return () => {
      alive = false;
      parent?.querySelectorAll("audio").forEach(audio => { audio.pause(); audio.removeAttribute("src"); audio.load(); });
      cleanup?.(); stage.remove();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [asset.assetId, request]);
  return <section className={`preview ${zoom ? "zoom" : ""}`} aria-label="资产预览">
    <div ref={host} className="preview-content">
      {image && url ? <button className="image-zoom checkerboard" onClick={() => setZoom(!zoom)} aria-label={zoom ? "缩小图片" : "放大图片"}><img src={url} alt={title(asset)} /></button> : null}
      {audio ? <div className="audio-preview"><span aria-hidden="true">♫</span>{url ? <audio controls preload="metadata" src={url} /> : null}</div> : null}
    </div>
    {loading ? <p className="preview-state" role="status">正在加载预览…</p> : null}
    {error || (!image && !model && !audio) ? <div className="preview-fallback">{thumbnail ? <img src={thumbnail} alt="资产缩略图" /> : <span aria-hidden="true">◇</span>}<p role="status">{error || "此格式暂不支持交互预览，可导入原文件。"}</p></div> : null}
  </section>;
}

export function App({ bridge }: { bridge: Bridge }) {
  const [account, setAccount] = useState<Account>();
  const [environment, setEnvironment] = useState("");
  const [hasProject, setHasProject] = useState(false);
  const [page, setPage] = useState<AssetPage>();
  const [detail, setDetail] = useState<Asset>();
  const [selected, setSelected] = useState("");
  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState({ assetType: "", provider: "", gameRole: "", animated: "" });
  const [thumbs, setThumbs] = useState<Record<string, string>>({});
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const [importing, setImporting] = useState(false);
  const [path, setPath] = useState("");
  const [receipt, setReceipt] = useState<ImportResult>();
  const [login, setLogin] = useState<{ code: string; deadline: number }>();
  const generation = useRef(0), currentEnvironment = useRef<string>(), live = useRef(true), listTicket = useRef(0), selectionTicket = useRef(0);
  const accountId = useRef<string>();
  const access = useRef("");
  const connectionError = useRef(false), permanentFailure = useRef(false);
  const thumbnailCache = useRef(new Map<string, string>());
  const activeSearch = useRef<Record<string, unknown>>({});
  const pendingImport = useRef(false);
  const opened = useRef(false);
  const authPending = useRef(false);
  const [authBusy, setAuthBusy] = useState(false);
  function setAuthPending(value: boolean) { authPending.current = value; setAuthBusy(value); }
  const serverView = useRef(0);
  const [request, setRequest] = useState<Request>(() => makeRequest(0, 0));
  function makeRequest(epoch: number, view: number): Request {
    const server = currentEnvironment.current;
    return async <T,>(method: string, params: Record<string, unknown> = {}): Promise<T> => {
      if (!live.current || generation.current !== epoch) throw new StaleRequest();
      const response = await bridge.call(method, { ...params, ...(server ? { environment: server } : {}), viewGeneration: view });
      if (!live.current || generation.current !== epoch) throw new StaleRequest();
      if (method === "host.appearance" || method === "host.environment" || (method === "assets.read" && (response as Bytes)?.bytes instanceof ArrayBuffer && !(response as { encoding?: string }).encoding)) return response as T;
      return unwrap<T>(response);
    };
  }
  async function reset() {
    const epoch = ++generation.current;
    opened.current = false;
    connectionError.current = false; permanentFailure.current = false;
    setAuthPending(false);
    ++listTicket.current; ++selectionTicket.current;
    setPage(undefined); setSelected(""); setDetail(undefined); setReceipt(undefined); setError(""); setNotice(""); setLogin(undefined);
    setLoading(false); setImporting(false); pendingImport.current = false;
    const { viewGeneration } = await makeRequest(epoch, serverView.current)<{viewGeneration:number}>("view.open");
    serverView.current = viewGeneration;
    const next = makeRequest(epoch, viewGeneration); setRequest(() => next); opened.current = true;
    return next;
  }
  const report = (error: unknown, fromConnection = false) => {
    if (!(error instanceof StaleRequest) && live.current) {
      connectionError.current = fromConnection;
      permanentFailure.current = ["LOCAL_MAC_REQUIRED", "OWNER_REQUIRED"].includes((error as {code?:string})?.code ?? "");
      setError(error instanceof Error ? error.message : "请求失败，请重试。");
    }
  };
  async function load(request: Request, values: Record<string, unknown> = {}, append = false) {
    const ticket = ++listTicket.current;
    setLoading(true); setError("");
    if (!append) { setSelected(""); setDetail(undefined); setReceipt(undefined); activeSearch.current = values; }
    try {
      const result = await request<AssetPage>(values.q ? "assets.search" : "assets.list", values);
      if (ticket !== listTicket.current) return;
      setPage(previous => append && previous ? { ...result, assets: [...previous.assets, ...result.assets.filter(row => !previous.assets.some(old => old.assetId === row.assetId))] } : result);
    } catch (error) { if (ticket === listTicket.current) report(error); }
    finally { if (ticket === listTicket.current) setLoading(false); }
  }
  async function connect(request: Request, loadList = true, recovered = false) {
    try {
      const appearance = await request<{dark:boolean;hasProject:boolean}>("host.appearance");
      document.documentElement.classList.toggle("dark",appearance.dark); setHasProject(appearance.hasProject);
      const result = await request<Account>("status");
      if (authPending.current) return;
      if (connectionError.current) { setError(""); connectionError.current = false; }
      const nextAccess = JSON.stringify([result.server, result.accountId, result.connected, result.canBrowseGeneratedAssets, result.capabilities]);
      if (access.current && access.current !== nextAccess) {
        access.current = nextAccess;
        accountId.current = result.accountId;
        const fresh = await reset();
        await connect(fresh); return;
      }
      access.current = nextAccess;
      accountId.current = result.accountId;
      setAccount(result);
      if (!currentEnvironment.current) { currentEnvironment.current = result.server; setEnvironment(result.server); await connect(await reset()); return; }
      if (!result.connected) { setPage(undefined); return; }
      if (!result.capabilities?.generatedAssets) { setError("当前环境尚未支持资产库，请更新 Gear Zero 服务端。"); return; }
      if (!result.canBrowseGeneratedAssets) { setPage(undefined); setDetail(undefined); setSelected(""); setReceipt(undefined); setError("资产库首版仅向站点管理员开放。"); return; }
      if (loadList) await load(request, { ...activeSearch.current, cursor: undefined });
    } catch (error) {
      if (!(error instanceof StaleRequest) && !authPending.current) {
        if (!recovered && ["REQUEST_CHANGED", "PLUGIN_DISABLED"].includes((error as {code?:string})?.code ?? "")) {
          try { await connect(await reset(), true, true); } catch (resetError) { report(resetError, true); }
          return;
        }
        // Transient background polling errors leave the current preview usable.
        if (["LOGIN_REQUIRED","desktop_login_required","ADMIN_REQUIRED","ACCOUNT_CHANGED"].includes((error as {code?:string})?.code ?? "")) {
          const hadAccess = access.current !== "";
          access.current = ""; accountId.current = undefined; setAccount(undefined);
          if (hadAccess) try { await reset(); } catch (resetError) { report(resetError); }
        }
        report(error, true);
      }
    }
  }
  useEffect(() => {
    live.current = true;
    void (async () => {
      const fresh = await reset();
      await connect(fresh);
    })().catch(report);
    return () => { live.current = false; ++generation.current; void bridge.call("view.reset", { viewGeneration: serverView.current }).catch(() => undefined); };
  }, []);
  useEffect(() => {
    const timer = setInterval(() => { if (!authPending.current && !pendingImport.current && !permanentFailure.current) {
      if (opened.current) void connect(request, false);
      else void reset().then(fresh => connect(fresh)).catch(report);
    } }, 15_000);
    return () => clearInterval(timer);
  }, [request, login]);
  useEffect(() => {
    if (!login) return;
    let stopped = false, timer: ReturnType<typeof setTimeout>;
    const poll = async () => {
      if (stopped) return;
      if (Date.now() > login.deadline) { setAuthPending(false); setLogin(undefined); setError("授权码已过期，请重新连接。"); return; }
      try {
        const result = await request<{ status: string }>("auth.poll");
        if (stopped) return;
        if (result.status === "approved") { setLogin(undefined); try { await connect(await reset()); } catch (error) { report(error); } return; }
        if (["expired","denied"].includes(result.status)) { setAuthPending(false); setLogin(undefined); setError("授权已结束，请重新连接。"); return; }
        timer = setTimeout(poll, 2000);
      } catch (error) { if (!stopped) { setAuthPending(false); setLogin(undefined); report(error); } }
    };
    timer = setTimeout(poll, 2000);
    return () => { stopped = true; clearTimeout(timer); };
  }, [login, request]);
  useEffect(() => {
    const cache = thumbnailCache.current;
    return () => { cache.forEach(url => URL.revokeObjectURL(url)); cache.clear(); setThumbs({}); };
  }, [request]);
  useEffect(() => {
    let stopped = false, index = 0;
    const cache = thumbnailCache.current, rows = page?.assets ?? [];
    const ids = new Set(rows.map(asset => asset.assetId));
    cache.forEach((url, id) => { if (!ids.has(id)) { URL.revokeObjectURL(url); cache.delete(id); } });
    setThumbs(Object.fromEntries(cache));
    const assets = rows.filter(asset => asset.hasThumbnail && !cache.has(asset.assetId));
    const worker = async () => {
      while (!stopped && index < assets.length) {
        const asset = assets[index++];
        try {
          const data = await request<Bytes>("assets.read", { assetId: asset.assetId, thumbnail: true });
          if (stopped) break;
          const url = URL.createObjectURL(new Blob([data.bytes], { type: data.mime })); cache.set(asset.assetId, url);
          setThumbs(previous => ({ ...previous, [asset.assetId]: url }));
        } catch { /* A missing thumbnail keeps a labelled placeholder; detail can still open. */ }
      }
    };
    for (let i = 0; i < 4; i++) void worker();
    return () => { stopped = true; };
  }, [page?.assets, request]);
  async function select(asset: Asset) {
    const ticket = ++selectionTicket.current;
    setSelected(asset.assetId); setDetail(undefined); setReceipt(undefined); setError("");
    setPath(`assets/gear-zero/${asset.filename}`);
    try {
      const result = await request<Asset>("assets.detail", { assetId: asset.assetId });
      if (ticket === selectionTicket.current) setDetail(result);
    } catch (error) { if (ticket === selectionTicket.current) report(error); }
  }
  async function importAsset() {
    if (!detail || pendingImport.current) return;
    pendingImport.current = true; setImporting(true); setError(""); setReceipt(undefined);
    try {
      const result = await request<ImportResult>("assets.import", { assetId: detail.assetId, path: path.trim() });
      setReceipt(result); setNotice(result.alreadyImported ? "相同文件已经在项目中。" : "资产已导入项目。");
    } catch (error) { report(error); }
    finally { pendingImport.current = false; setImporting(false); }
  }
  const metadata = detail ? <><div className="tags">{detail.tags.map(tag => <span key={tag}>{tag}</span>)}</div>
    <dl><dt>资产 ID</dt><dd>{detail.assetId}</dd><dt>供应商</dt><dd>{detail.provider}</dd><dt>文件大小</dt><dd>{size(detail.sizeBytes)}</dd><dt>用途</dt><dd>{detail.gameRole || "—"}</dd><dt>生成时间</dt><dd>{new Date(detail.createdAt).toLocaleString()}</dd>{detail.rigType ? <><dt>骨骼</dt><dd>{detail.rigType}</dd></> : null}<dt>动画片段</dt><dd>{detail.clipCount ?? (detail.animated ? "包含动画" : "无")}</dd></dl></> : null;
  const prompt = detail ? <><p className="prompt">{detail.prompt || "未记录提示词"}</p>{detail.negativePrompt ? <p className="prompt">负向提示词：{detail.negativePrompt}</p> : null}</> : null;
  const enabled = account?.connected && account.canBrowseGeneratedAssets && account.capabilities?.generatedAssets;
  const search = () => { if (enabled && !loading && !importing) void load(request, { ...filters, ...(filters.animated ? { animated: filters.animated === "true" } : {}), q: query.trim() }); };
  return <main className="asset-library">
    <header className="topbar"><div className="brand"><span className="brand-mark" aria-hidden="true">◇</span><strong>Gear Zero <span>Assets</span></strong></div>
      <div className="connection"><select aria-label="环境" value={environment} disabled={importing || authBusy} onChange={event => { currentEnvironment.current = event.target.value; setEnvironment(event.target.value); access.current = ""; accountId.current = undefined; setAccount(undefined); void reset().then(fresh => connect(fresh)).catch(report); }}>
        {!environment ? <option value="">连接中…</option> : null}{environment && !environments.some(([url]) => url === environment) ? <option value={environment}>PR Preview</option> : null}{environments.map(([url, label]) => <option key={url} value={url}>{label}</option>)}</select>
        <span className="account">{account?.connected ? account.name : "尚未连接"}</span>
        <button disabled={importing || authBusy || !opened.current} onClick={() => { void (async () => { try { if (account?.connected) { await request("auth.logout"); accountId.current = undefined; setAccount(undefined); await connect(await reset()); } else { setError(""); connectionError.current = false; setAuthPending(true); const value = await request<{ userCode: string; expiresIn: number }>("auth.start"); setLogin({ code: value.userCode, deadline: Date.now() + value.expiresIn * 1000 }); } } catch (error) { setAuthPending(false); report(error); } })(); }}>{account?.connected ? "退出" : "连接账号"}</button>
      </div>
    </header>
    <div className="heading"><div><p className="eyebrow">GENERATED ASSET LIBRARY</p><h1>让好素材，再用一次。</h1><p>浏览生成资产，为下一个游戏找到模型、画面和声音。</p></div><span className="admin-badge">管理员专用</span></div>
    {login ? <div className="banner" role="status">在打开的 Gear Zero 页面输入授权码 <strong>{login.code}</strong>，完成后将自动连接。<button onClick={() => { void reset().then(fresh => connect(fresh)).catch(report); }}>取消连接</button></div> : null}
    {error ? <div className="banner error" role="alert">{error}<button disabled={authBusy || importing} onClick={() => { void reset().then(fresh => connect(fresh)).catch(report); }}>重试连接</button><button onClick={() => setError("")}>关闭提示</button></div> : null}
    {notice ? <div className="banner" role="status">{notice}</div> : null}
    {page?.reuseEnabled === false ? <div className="banner" role="status">资产复用已暂停。你仍可查看和预览，恢复后可导入项目。</div> : null}
    <section className="search" aria-label="搜索筛选">
      <div className="search-input"><span aria-hidden="true">⌕</span><input aria-label="搜索资产" placeholder="描述你想找的素材，例如：低多边形森林精灵" maxLength={500} value={query} onChange={event => setQuery(event.target.value)} onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) search(); }} /><button className="primary" disabled={!enabled || loading || importing} onClick={search}>搜索</button></div>
      <div className="filters"><label>类型<select value={filters.assetType} onChange={event => setFilters({ ...filters, assetType: event.target.value })}>{types.map(([value, label]) => <option key={value} value={value}>{label}</option>)}</select></label>
        <label>供应商<select value={filters.provider} onChange={event => setFilters({ ...filters, provider: event.target.value })}><option value="">全部</option>{["tripo", "gemini", "elevenlabs"].map(value => <option key={value}>{value}</option>)}</select></label>
        <label>用途<input value={filters.gameRole} maxLength={200} placeholder="例如 character" onChange={event => setFilters({ ...filters, gameRole: event.target.value })} /></label>
        <label>动画<select value={filters.animated} onChange={event => setFilters({ ...filters, animated: event.target.value })}><option value="">全部</option><option value="true">有动画</option><option value="false">无动画</option></select></label>
        <button type="button" disabled={!enabled || loading || importing} onClick={() => { setQuery(""); setFilters({ assetType: "", provider: "", gameRole: "", animated: "" }); void load(request); }}>重置</button>
      </div>
    </section>
    <div className={`library-body ${selected ? "inspecting" : ""}`}>
      <section className="catalogue" aria-label="资产列表"><div className="results-heading"><strong>{activeSearch.current.q ? "相关资产" : "最新入库"}</strong><span>{page ? `${page.assets.length} 个资产` : ""}{page?.searchMode ? ` · 最多 20 条相关结果 · ${page.searchMode === "semantic" ? "语义匹配" : "关键词匹配"}` : ""}</span></div>
        {!enabled && !loading ? <div className="empty"><span>◇</span><h2>{account?.connected ? "需要管理员访问权限" : "连接你的 Gear Zero 账号"}</h2><p>登录后浏览跨游戏共享的生成素材。</p></div> : null}
        {enabled && page?.assets.length === 0 ? <div className="empty"><span>⌕</span><h2>没有找到合适的素材</h2><p>试试更简短的描述，或减少筛选条件。</p></div> : null}
        <div className="cards">{page?.assets.map(asset => <button key={asset.assetId} className="asset-card" aria-pressed={selected === asset.assetId} disabled={importing} onClick={() => void select(asset)}>
          <div className={`card-art ${asset.assetType === "2d_image" ? "checkerboard" : ""}`}>{thumbs[asset.assetId] ? <img src={thumbs[asset.assetId]} alt="" /> : <span aria-hidden="true">{asset.assetType === "audio" ? "♫" : asset.assetType === "3d_model" ? "◇" : "▧"}</span>}<small>{asset.format.toUpperCase()}</small></div>
          <div className="card-info"><span className="card-kind">{typeName(asset)}{asset.animated ? " · 动画" : ""}</span><strong title={title(asset)}>{title(asset)}</strong><p>{asset.provider}<span>{size(asset.sizeBytes)}</span></p></div>
        </button>)}</div>
        {loading ? <p className="loading" role="status">正在查找素材…</p> : null}
        {page?.nextCursor ? <button className="load-more" disabled={loading || importing} onClick={() => void load(request, { ...activeSearch.current, cursor: page.nextCursor }, true)}>加载更多</button> : null}
      </section>
      {selected ? <aside className="inspector" aria-label="资产详情"><div className="inspector-heading"><strong>资产详情</strong><button aria-label="关闭详情" disabled={importing} onClick={() => { ++selectionTicket.current; setSelected(""); setDetail(undefined); }}>×</button></div>
        {detail ? <><Preview key={`${generation.current}:${detail.assetId}`} asset={detail} request={request} thumbnail={thumbs[detail.assetId]} />
          <div className={detail.assetType === "3d_model" ? "details model-details" : "details"}><p className="eyebrow">{typeName(detail)} · {detail.format.toUpperCase()}{detail.assetType === "3d_model" ? ` · ${size(detail.sizeBytes)}` : ""}</p><h2>{title(detail)}</h2>
            {detail.assetType === "3d_model" ? <details className="asset-metadata" key={detail.assetId}><summary>提示词与更多信息</summary>{metadata}{prompt}</details>
              : <>{metadata}<details><summary>生成提示词</summary>{prompt}</details></>}
          </div>
          <div className="import-panel"><label>导入到项目内<input aria-label="导入路径" value={path} disabled={importing} onChange={event => { setPath(event.target.value); setReceipt(undefined); }} /></label><button className="primary" disabled={!hasProject || importing || !path.trim() || page?.reuseEnabled === false || detail.reuseEnabled === false} onClick={() => void importAsset()}>{importing ? "正在下载并校验…" : "↓ 导入当前项目"}</button>
            {!hasProject ? <p>请从目标项目打开资产库后导入。</p> : <small>保存原文件，同名文件不会被覆盖。</small>}
            {receipt ? <div className="receipt" role="status"><strong>{receipt.alreadyImported ? "已在项目中" : "导入完成"}</strong><code>{receipt.path}</code><div><button onClick={() => { void request("host.reveal").catch(report); }}>定位文件</button><button onClick={() => { void request("host.copyPath").then(() => setNotice("已复制相对路径。")).catch(report); }}>复制相对路径</button></div></div> : null}
          </div></> : <p className="loading" role="status">正在读取资产详情…</p>}
      </aside> : null}
    </div>
  </main>;
}
