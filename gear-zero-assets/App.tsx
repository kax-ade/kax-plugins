import * as React from "react";
import { useEffect, useRef, useState } from "react";
import { unwrap, type Account, type Asset, type AssetPage, type Bridge, type Bytes, type ImportResult } from "./contract.js";
import { renderModel } from "./preview.js";
import { Generation } from "./Generation.js";
import { Coins } from "./Coins.js";

const types = [["", "All assets"], ["3d_model", "3D model"], ["2d_image", "Image"], ["audio", "Audio"], ["pbr_material", "PBR material"]];
const environments = [["https://zero-staging.alayalab.ai", "Staging"], ["https://gearzero.ai", "Production"], ["https://zero.alayalab.ai", "Legacy production"], ["http://127.0.0.1:8082", "Local development"], ["preview", "PR Preview"]];
const typeName = (asset: Asset) => types.find(([id]) => id === asset.assetType)?.[1] ?? asset.assetType;
const size = (bytes: number) => bytes < 1024 * 1024 ? `${Math.ceil(bytes / 1024)} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`;
const title = (asset: Asset) => asset.prompt?.trim() || asset.assetId;
const isModel = (asset: Asset) => asset.assetType === "3d_model" && ["glb", "gltf", "fbx"].includes(asset.format);
class StaleRequest extends Error {}
type Request = <T>(method: string, params?: Record<string, unknown>) => Promise<T>;

function Preview({ asset, request, thumbnail }: { asset: Asset; request: Request; thumbnail?: string }) {
  const host = useRef<HTMLDivElement>(null);
  const [error, setError] = useState("");
  const [url, setUrl] = useState("");
  const [loading, setLoading] = useState(false);
  const [zoom, setZoom] = useState(false);
  const image = ["png", "jpg", "jpeg", "webp"].includes(asset.format);
  const model = isModel(asset);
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
      } catch (error) { if (alive && !(error instanceof StaleRequest)) setError(error instanceof Error ? error.message : "Preview failed."); }
      finally { if (alive) setLoading(false); }
    })();
    return () => {
      alive = false;
      parent?.querySelectorAll("audio").forEach(audio => { audio.pause(); audio.removeAttribute("src"); audio.load(); });
      cleanup?.(); stage.remove();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [asset.assetId, request]);
  return <section className={`preview ${zoom ? "zoom" : ""}`} aria-label="Asset preview">
    <div ref={host} className="preview-content">
      {image && url ? <button className="image-zoom checkerboard" onClick={() => setZoom(!zoom)} aria-label={zoom ? "Zoom out" : "Zoom in"}><img src={url} alt={title(asset)} /></button> : null}
      {audio ? <div className="audio-preview"><span aria-hidden="true">♫</span>{url ? <audio controls preload="metadata" src={url} /> : null}</div> : null}
    </div>
    {loading ? <p className="preview-state" role="status">Loading preview…</p> : null}
    {error || (!image && !model && !audio) ? <div className="preview-fallback">{thumbnail ? <img src={thumbnail} alt="Asset thumbnail" /> : <span aria-hidden="true">◇</span>}<p role="status">{error || "Interactive preview is unavailable for this format. You can import the original file."}</p></div> : null}
  </section>;
}

export function App({ bridge }: { bridge: Bridge }) {
  const [account, setAccount] = useState<Account>();
  const [environment, setEnvironment] = useState("");
  const [hasProject, setHasProject] = useState(false);
  const [hasSession, setHasSession] = useState(false);
  const [page, setPage] = useState<AssetPage>();
  const [detail, setDetail] = useState<Asset>();
  const [selected, setSelected] = useState("");
  const [query, setQuery] = useState("");
  const [assetId, setAssetId] = useState("");
  const [filters, setFilters] = useState({ assetType: "", provider: "", gameRole: "", animated: "" });
  const [thumbs, setThumbs] = useState<Record<string, string>>({});
  const [thumbnailErrors, setThumbnailErrors] = useState<Record<string, string>>({});
  const [generatingThumbnail, setGeneratingThumbnail] = useState("");
  const [notice, setNotice] = useState("");
  const [error, setError] = useState("");
  const [loading, setLoading] = useState(false);
  const [importing, setImporting] = useState(false);
  const [purchasing,setPurchasing] = useState(false);
  const [walletRevision,setWalletRevision] = useState(0);
  const [path, setPath] = useState("");
  const [receipt, setReceipt] = useState<ImportResult>();
  const [login, setLogin] = useState<{ code: string; deadline: number }>();
  const generation = useRef(0), currentEnvironment = useRef<string>(), live = useRef(true), listTicket = useRef(0), selectionTicket = useRef(0);
  const accountId = useRef<string>();
  const access = useRef("");
  const connectionError = useRef(false), permanentFailure = useRef(false);
  const thumbnailCache = useRef(new Map<string, string>());
  const thumbnailFailures = useRef(new Map<string, string>());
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
      return unwrap<T>(response, method.startsWith("generation."));
    };
  }
  async function reset() {
    const epoch = ++generation.current;
    opened.current = false;
    connectionError.current = false; permanentFailure.current = false;
    setAuthPending(false);
    ++listTicket.current; ++selectionTicket.current;
    setPage(undefined); setSelected(""); setDetail(undefined); setReceipt(undefined); setError(""); setNotice(""); setLogin(undefined);
    setLoading(false); setImporting(false); setPurchasing(false); pendingImport.current = false;
    const { viewGeneration } = await makeRequest(epoch, serverView.current)<{viewGeneration:number}>("view.open");
    serverView.current = viewGeneration;
    const next = makeRequest(epoch, viewGeneration); setRequest(() => next); opened.current = true;
    return next;
  }
  const report = (error: unknown, fromConnection = false) => {
    if (!(error instanceof StaleRequest) && live.current) {
      connectionError.current = fromConnection;
      permanentFailure.current = ["LOCAL_MAC_REQUIRED", "OWNER_REQUIRED"].includes((error as {code?:string})?.code ?? "");
      setError(error instanceof Error ? error.message : "Request failed. Please try again.");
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
      const appearance = await request<{dark:boolean;hasProject:boolean;hasSession?:boolean}>("host.appearance");
      document.documentElement.classList.toggle("dark",appearance.dark); setHasProject(appearance.hasProject); setHasSession(appearance.hasSession===true);
      const result = await request<Account>("status");
      if (authPending.current) return;
      if (connectionError.current) { setError(""); connectionError.current = false; }
      const nextAccess = JSON.stringify([result.server, result.accountId, result.connected, result.canBrowseGeneratedAssets, result.canGenerateAssets, result.capabilities]);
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
      if (!result.capabilities?.generatedAssets) { setError("This environment does not support the asset library yet. Update the Gear Zero server."); return; }
      if (!result.canBrowseGeneratedAssets && !result.canGenerateAssets) { setPage(undefined); setDetail(undefined); setSelected(""); setReceipt(undefined); setError("This account does not have access to generated assets."); return; }
      if (loadList && result.canBrowseGeneratedAssets) await load(request, { ...activeSearch.current, cursor: undefined });
    } catch (error) {
      if (!(error instanceof StaleRequest) && !authPending.current) {
        if (!recovered && ["REQUEST_CHANGED", "PLUGIN_DISABLED"].includes((error as {code?:string})?.code ?? "")) {
          try { await connect(await reset(), true, true); } catch (resetError) { report(resetError, true); }
          return;
        }
        // Transient background polling errors leave the current preview usable.
        if (["LOGIN_REQUIRED","desktop_login_required","ADMIN_REQUIRED","ASSET_ACCESS_REQUIRED","ACCOUNT_CHANGED"].includes((error as {code?:string})?.code ?? "")) {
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
      if (Date.now() > login.deadline) { setAuthPending(false); setLogin(undefined); setError("The authorization code expired. Connect again."); return; }
      try {
        const result = await request<{ status: string }>("auth.poll");
        if (stopped) return;
        if (result.status === "approved") { setLogin(undefined); try { await connect(await reset()); } catch (error) { report(error); } return; }
        if (["expired","denied"].includes(result.status)) { setAuthPending(false); setLogin(undefined); setError("Authorization ended. Connect again."); return; }
        timer = setTimeout(poll, 2000);
      } catch (error) { if (!stopped) { setAuthPending(false); setLogin(undefined); report(error); } }
    };
    timer = setTimeout(poll, 2000);
    return () => { stopped = true; clearTimeout(timer); };
  }, [login, request]);
  useEffect(() => {
    const cache = thumbnailCache.current;
    return () => { cache.forEach(url => URL.revokeObjectURL(url)); cache.clear(); thumbnailFailures.current.clear(); setThumbs({}); setThumbnailErrors({}); };
  }, [request]);
  useEffect(() => {
    let stopped = false, index = 0;
    const cache = thumbnailCache.current, rows = page?.assets ?? [];
    const ids = new Set(rows.map(asset => asset.assetId));
    cache.forEach((url, id) => { if (!ids.has(id)) { URL.revokeObjectURL(url); cache.delete(id); } });
    thumbnailFailures.current.forEach((_, id) => { if (!ids.has(id)) thumbnailFailures.current.delete(id); });
    setThumbs(Object.fromEntries(cache));
    setThumbnailErrors(Object.fromEntries(thumbnailFailures.current));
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
  useEffect(() => {
    // ponytail: one model at a time, paused for the inspector's shared renderer/fetch bridge.
    // Add viewport scheduling if catalogue pages grow beyond the current 40-asset batches.
    if (selected) return;
    let stopped = false, dispose: (() => void) | undefined, activeStage: HTMLElement | undefined;
    const cache = thumbnailCache.current;
    const assets = (page?.assets ?? []).filter(asset => !asset.hasThumbnail && isModel(asset) && !cache.has(asset.assetId) && !thumbnailFailures.current.has(asset.assetId));
    void (async () => {
      for (const asset of assets) {
        if (stopped) break;
        const stage = document.createElement("div");
        activeStage = stage;
        stage.className = "thumbnail-stage"; stage.inert = true; stage.setAttribute("aria-hidden", "true");
        stage.style.cssText = "position:fixed;left:-10000px;top:0;width:320px;height:260px;";
        setGeneratingThumbnail(asset.assetId);
        setThumbnailErrors(previous => { const next = { ...previous }; delete next[asset.assetId]; return next; });
        let rendering = true, cacheFailure = true, timer: ReturnType<typeof setTimeout> | undefined;
        try {
          if (asset.sizeBytes > 32 * 1024 * 1024) throw new Error("Asset exceeds the 32 MiB preview limit.");
          cacheFailure = false;
          const data = await request<Bytes>("assets.read", { assetId: asset.assetId });
          if (stopped) break;
          cacheFailure = true;
          document.body.append(stage);
          let failure = "";
          const renderer = renderModel(stage, data.bytes, asset.format,
            name => request<Bytes>("host.environment", { name }), () => !stopped && rendering,
            message => { failure = message; }, true);
          dispose = renderer.dispose;
          await Promise.race([renderer.ready, new Promise<never>((_, reject) => {
            timer = setTimeout(() => { cacheFailure = false; reject(new Error("Model preview timed out.")); }, 30_000);
          })]);
          if (stopped) break;
          if (failure) throw new Error(failure);
          const url = stage._pbrSnapshot?.();
          if (!url) throw new Error("Unable to render this model.");
          cache.set(asset.assetId, url);
          setThumbs(previous => ({ ...previous, [asset.assetId]: url }));
        } catch (error) {
          if (!stopped && !(error instanceof StaleRequest)) {
            const message = error instanceof Error ? error.message : "Unable to render this model.";
            if (cacheFailure) thumbnailFailures.current.set(asset.assetId, message);
            setThumbnailErrors(previous => ({ ...previous, [asset.assetId]: message }));
          }
        } finally { rendering = false; clearTimeout(timer); dispose?.(); dispose = undefined; stage.remove(); activeStage = undefined; }
      }
      if (!stopped) setGeneratingThumbnail("");
    })();
    return () => { stopped = true; dispose?.(); activeStage?.remove(); setGeneratingThumbnail(""); };
  }, [page?.assets, request, selected]);
  async function select(asset: Pick<Asset, "assetId">) {
    const ticket = ++selectionTicket.current;
    setSelected(asset.assetId); setDetail(undefined); setReceipt(undefined); setError("");
    try {
      const result = await request<Asset>("assets.detail", { assetId: asset.assetId });
      if (result.assetId !== asset.assetId) throw new Error("Gear Zero returned a different asset. Please retry.");
      if (ticket === selectionTicket.current) { setDetail(result); setPath(`assets/gear-zero/${result.filename}`); }
    } catch (error) { if (ticket === selectionTicket.current) { setSelected(""); report(error); } }
  }
  async function importAsset() {
    if (!detail || detail.downloadCoinCost !== 0 || detail.reuseEnabled !== true || page?.reuseEnabled === false || pendingImport.current) return;
    pendingImport.current = true; setImporting(true); setError(""); setReceipt(undefined);
    try {
      const result = await request<ImportResult>("assets.import", { assetId: detail.assetId, path: path.trim() });
      setReceipt(result); setNotice(result.alreadyImported ? "The same file is already in this project." : "Asset imported into the project.");
    } catch (error) { report(error); }
    finally { pendingImport.current = false; setImporting(false); }
  }
  async function purchaseAsset() {
    if (!detail || pendingImport.current) return;
    const id=detail.assetId;
    pendingImport.current=true; setImporting(true); setPurchasing(true); setError(""); setReceipt(undefined);
    try {
      const result=await request<{charged:number;reconciled:boolean}>("assets.purchase",{assetId:id});
      setNotice(result.reconciled ? "Current ownership confirmed. Import is a separate step." : `Purchase confirmed: ${result.charged} coins charged. Import is a separate step.`);
      setWalletRevision(value => value+1);
      const latest=await request<Asset>("assets.detail",{assetId:id});
      setDetail(latest);
      setPage(previous => previous ? {...previous,assets:previous.assets.map(asset => asset.assetId===id ? latest : asset)} : previous);
    } catch (error) { report(error); setWalletRevision(value => value+1); }
    finally { pendingImport.current=false; setImporting(false); setPurchasing(false); }
  }
  const metadata = detail ? <><div className="tags">{detail.tags.map(tag => <span key={tag}>{tag}</span>)}</div>
    <dl><dt>Asset ID</dt><dd>{detail.assetId}</dd><dt>Provider</dt><dd>{detail.provider}</dd><dt>Download cost</dt><dd>{Number.isSafeInteger(detail.downloadCoinCost) && detail.downloadCoinCost! >= 0 ? `${detail.downloadCoinCost} coins` : "Unavailable"}</dd><dt>Ownership</dt><dd>{detail.ownedAs === "made" ? "Generated by you" : detail.ownedAs === "bought" ? "Purchased" : "—"}</dd><dt>File size</dt><dd>{size(detail.sizeBytes)}</dd><dt>Role</dt><dd>{detail.gameRole || "—"}</dd><dt>Created</dt><dd>{new Date(detail.createdAt).toLocaleString("en-US")}</dd>{detail.rigType ? <><dt>Rig</dt><dd>{detail.rigType}</dd></> : null}<dt>Animation clips</dt><dd>{detail.clipCount ?? (detail.animated ? "Animated" : "None")}</dd></dl></> : null;
  const prompt = detail ? <><p className="prompt">{detail.prompt || "No prompt recorded"}</p>{detail.negativePrompt ? <p className="prompt">Negative prompt: {detail.negativePrompt}</p> : null}</> : null;
  const available = !!(account?.connected && (account.capabilities?.generatedAssets ?? 0) >= 1);
  const enabled = available && account?.canBrowseGeneratedAssets;
  const canOpen = available && (account?.canBrowseGeneratedAssets || account?.canGenerateAssets);
  const search = () => { if (enabled && !loading && !importing) void load(request, { ...filters, ...(filters.animated ? { animated: filters.animated === "true" } : {}), q: query.trim() }); };
  return <main className="asset-library">
    <header className="topbar"><div className="brand"><span className="brand-mark" aria-hidden="true">◇</span><strong>Gear Zero <span>Assets</span></strong></div>
      <div className="connection"><select aria-label="Environment" value={environment} disabled={importing || authBusy} onChange={event => { currentEnvironment.current = event.target.value; setEnvironment(event.target.value); access.current = ""; accountId.current = undefined; setAccount(undefined); void reset().then(fresh => connect(fresh)).catch(report); }}>
        {!environment ? <option value="">Connecting…</option> : null}{environment && !environments.some(([url]) => url === environment) ? <option value={environment}>PR Preview</option> : null}{environments.map(([url, label]) => <option key={url} value={url}>{label}</option>)}</select>
        <span className="account">{account?.connected ? account.name : "Not connected"}</span>
        <button disabled={importing || authBusy || !opened.current} onClick={() => { void (async () => { try { if (account?.connected) { await request("auth.logout"); accountId.current = undefined; setAccount(undefined); await connect(await reset()); } else { setError(""); connectionError.current = false; setAuthPending(true); const value = await request<{ userCode: string; expiresIn: number }>("auth.start"); setLogin({ code: value.userCode, deadline: Date.now() + value.expiresIn * 1000 }); } } catch (error) { setAuthPending(false); report(error); } })(); }}>{account?.connected ? "Sign out" : "Connect account"}</button>
      </div>
    </header>
    <div className="heading"><div><p className="eyebrow">GENERATED ASSET LIBRARY</p><h1>Give great assets a new life.</h1><p>Find models, images, and sounds for your next game.</p></div><span className="admin-badge">{enabled ? "Library access" : "Account access"}</span></div>
    {account?.connected && (account.capabilities?.coinBilling ?? 0)>=1 ? <Coins key={`${generation.current}:${account.accountId}`} request={request} revision={walletRevision} /> : null}
    {(hasProject || hasSession) && account?.connected && (account.capabilities?.coinBilling ?? 0)>=1 ? <Generation key={`${generation.current}:${account.accountId}`} hasSession={hasSession} request={request} onChange={()=>setWalletRevision(value=>value+1)} /> : null}
    {login ? <div className="banner" role="status">Enter this code on the Gear Zero page that opened: <strong>{login.code}</strong>. You will connect automatically after authorization.<button onClick={() => { void reset().then(fresh => connect(fresh)).catch(report); }}>Cancel connection</button></div> : null}
    {error ? <div className="banner error" role="alert">{error}<button disabled={authBusy || importing} onClick={() => { void reset().then(fresh => connect(fresh)).catch(report); }}>Retry connection</button><button onClick={() => setError("")}>Dismiss</button></div> : null}
    {notice ? <div className="banner" role="status">{notice}</div> : null}
    {page?.reuseEnabled === false ? <div className="banner" role="status">Asset reuse is paused. You can still browse and preview. Imports will resume when reuse is enabled.</div> : null}
    <section className="search" aria-label="Open an asset">
      <div className="search-input"><input aria-label="Asset ID" placeholder="genasset_…" maxLength={4096} value={assetId} onChange={event => setAssetId(event.target.value)} /><button disabled={!canOpen || importing || !/^genasset_[a-zA-Z0-9_]+$/.test(assetId.trim())} onClick={() => void select({ assetId: assetId.trim() })}>Open asset</button></div>
      {canOpen && !enabled ? <p>This account can open its own generated assets by ID. Library browsing is not enabled by this server.</p> : null}
    </section>
    <section className="search" aria-label="Search filters">
      <div className="search-input"><span aria-hidden="true">⌕</span><input aria-label="Search assets" placeholder="Describe an asset, e.g. a low-poly forest sprite" maxLength={500} value={query} onChange={event => setQuery(event.target.value)} onKeyDown={event => { if (event.key === "Enter" && !event.nativeEvent.isComposing) search(); }} /><button className="primary" disabled={!enabled || loading || importing} onClick={search}>Search</button></div>
      <div className="filters"><label>Type<select value={filters.assetType} onChange={event => setFilters({ ...filters, assetType: event.target.value })}>{types.map(([value, label]) => <option key={value} value={value}>{label}</option>)}</select></label>
        <label>Provider<select value={filters.provider} onChange={event => setFilters({ ...filters, provider: event.target.value })}><option value="">All</option>{["tripo", "gemini", "elevenlabs"].map(value => <option key={value}>{value}</option>)}</select></label>
        <label>Role<input value={filters.gameRole} maxLength={200} placeholder="e.g. character" onChange={event => setFilters({ ...filters, gameRole: event.target.value })} /></label>
        <label>Animation<select value={filters.animated} onChange={event => setFilters({ ...filters, animated: event.target.value })}><option value="">All</option><option value="true">Animated</option><option value="false">Static</option></select></label>
        <button type="button" disabled={!enabled || loading || importing} onClick={() => { setQuery(""); setFilters({ assetType: "", provider: "", gameRole: "", animated: "" }); void load(request); }}>Reset</button>
      </div>
    </section>
    <div className={`library-body ${selected ? "inspecting" : ""}`}>
      <section className="catalogue" aria-label="Asset list"><div className="results-heading"><strong>{activeSearch.current.q ? "Related assets" : "Latest assets"}</strong><span>{page ? `${page.assets.length} ${page.assets.length === 1 ? "asset" : "assets"}` : ""}{page?.searchMode ? ` · Up to 20 matches · ${page.searchMode === "semantic" ? "Semantic search" : "Keyword search"}` : ""}</span></div>
        {!enabled && !loading ? <div className="empty"><span>◇</span><h2>{account?.connected ? "Library browsing unavailable" : "Connect your Gear Zero account"}</h2><p>Library browsing depends on the permissions granted by Gear Zero.</p></div> : null}
        {enabled && page?.assets.length === 0 ? <div className="empty"><span>⌕</span><h2>No matching assets</h2><p>Try a shorter description or fewer filters.</p></div> : null}
        <div className="cards">{page?.assets.map(asset => <button key={asset.assetId} className="asset-card" aria-pressed={selected === asset.assetId} disabled={importing} onClick={() => void select(asset)}>
          <div className={`card-art ${asset.assetType === "2d_image" ? "checkerboard" : ""}`}>{thumbs[asset.assetId] ? <img src={thumbs[asset.assetId]} alt="" /> : <><span aria-hidden="true">{asset.assetType === "audio" ? "♫" : asset.assetType === "3d_model" ? "◇" : "▧"}</span>{!asset.hasThumbnail && isModel(asset) ? <em className="thumbnail-state" title={thumbnailErrors[asset.assetId]}>{thumbnailErrors[asset.assetId] ? "Preview unavailable" : generatingThumbnail === asset.assetId ? "Generating preview…" : "Preview queued"}</em> : null}</>}<small>{asset.format.toUpperCase()}</small></div>
          <div className="card-info"><span className="card-kind">{typeName(asset)}{asset.animated ? " · Animated" : ""}</span><strong title={title(asset)}>{title(asset)}</strong><p>{asset.provider}<span>{size(asset.sizeBytes)}</span></p></div>
        </button>)}</div>
        {loading ? <p className="loading" role="status">Finding assets…</p> : null}
        {page?.nextCursor ? <button className="load-more" disabled={loading || importing} onClick={() => void load(request, { ...activeSearch.current, cursor: page.nextCursor }, true)}>Load more</button> : null}
      </section>
      {selected ? <aside className="inspector" aria-label="Asset details"><div className="inspector-heading"><strong>Asset details</strong><button aria-label="Close details" disabled={importing} onClick={() => { ++selectionTicket.current; setSelected(""); setDetail(undefined); }}>×</button></div>
        {detail ? <><Preview key={`${generation.current}:${detail.assetId}`} asset={detail} request={request} thumbnail={thumbs[detail.assetId]} />
          <div className={detail.assetType === "3d_model" ? "details model-details" : "details"}><p className="eyebrow">{typeName(detail)} · {detail.format.toUpperCase()}{detail.assetType === "3d_model" ? ` · ${size(detail.sizeBytes)}` : ""}</p><h2>{title(detail)}</h2>
            {detail.assetType === "3d_model" ? <details className="asset-metadata" key={detail.assetId}><summary>Prompt and details</summary>{metadata}{prompt}</details>
              : <>{metadata}<details><summary>Generation prompt</summary>{prompt}</details></>}
          </div>
          <div className="import-panel">{detail.reuseEnabled !== true ? <p role="status">Asset reuse permission is unavailable or paused. Import is disabled.</p> : null}{detail.downloadCoinCost !== 0 ? <p role="status">{Number.isSafeInteger(detail.downloadCoinCost) && detail.downloadCoinCost! > 0 ? `Download costs ${detail.downloadCoinCost} coins. Buy account ownership before importing.` : "Download price unavailable. Import is disabled."}</p> : null}
            {Number.isSafeInteger(detail.downloadCoinCost) && detail.downloadCoinCost!>0 ? <><button className="primary" disabled={importing || detail.reuseEnabled!==true || page?.reuseEnabled===false || (account?.capabilities?.coinBilling ?? 0)<1} onClick={() => void purchaseAsset()}>{purchasing ? "Checking purchase…" : `Review purchase · ${detail.downloadCoinCost} coins`}</button><small>Purchases belong to your account. A download failure does not refund them.</small><button disabled={importing} onClick={() => { void select(detail); setWalletRevision(value => value+1); }}>Refresh ownership</button></> : null}<label>Destination in project<input aria-label="Import path" value={path} disabled={importing} onChange={event => { setPath(event.target.value); setReceipt(undefined); }} /></label><button className="primary" disabled={!hasProject || importing || detail.downloadCoinCost !== 0 || !path.trim() || page?.reuseEnabled === false || detail.reuseEnabled !== true} onClick={() => void importAsset()}>{purchasing ? "Purchase in progress…" : importing ? "Downloading and verifying…" : "↓ Import into project"}</button>
            {!hasProject ? <p>Open the asset library from your target project to import.</p> : <small>Saves the original file. Existing files will not be overwritten.</small>}
            {receipt ? <div className="receipt" role="status"><strong>{receipt.alreadyImported ? "Already in project" : "Import complete"}</strong><code>{receipt.path}</code><div><button onClick={() => { void request("host.reveal").catch(report); }}>Reveal file</button><button onClick={() => { void request("host.copyPath").then(() => setNotice("Relative path copied.")).catch(report); }}>Copy relative path</button></div></div> : null}
          </div></> : <p className="loading" role="status">Loading asset details…</p>}
      </aside> : null}
    </div>
  </main>;
}
