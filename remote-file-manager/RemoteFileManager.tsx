import { useEffect, useMemo, useState, type KeyboardEvent } from "react";
import { ArrowUp, File, Folder, Grid2X2, List, RefreshCw, Search } from "lucide-react";
import "./style.css";

export interface RemoteEntry {
  name: string;
  path: string;
  isDir: boolean;
  size?: number;
  mtime?: number;
}

export interface RemoteFileProvider {
  list(path: string, signal?: AbortSignal): Promise<{ path: string; parent: string | null; entries: RemoteEntry[]; truncated?: boolean }>;
}

export type RemoteSelectionMode = "browse" | "file" | "directory" | "both";

export interface RemoteFileManagerProps {
  provider: RemoteFileProvider;
  initialPath: string;
  mode?: RemoteSelectionMode;
  title?: string;
  places?: readonly RemoteEntry[];
  rootPath?: string;
  onCancel?: () => void;
  onSelect?: (entry: RemoteEntry) => void;
  onOpen?: (entry: RemoteEntry) => void;
}

function allowed(entry: RemoteEntry, mode: RemoteSelectionMode): boolean {
  return mode === "browse" || mode === "both" || (mode === "file" && !entry.isDir) || (mode === "directory" && entry.isDir);
}

function formatSize(size: number | undefined): string {
  if (size === undefined) return "";
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${Math.round(size / 1024)} KB`;
  if (size < 1024 * 1024 * 1024) return `${(size / 1024 / 1024).toFixed(1)} MB`;
  return `${(size / 1024 / 1024 / 1024).toFixed(1)} GB`;
}

function labelForPath(path: string): string {
  const clean = path.replace(/[\\/]$/, "");
  return clean.split(/[\\/]/).at(-1) || path || "Files";
}

export function RemoteFileManager({ provider, initialPath, mode = "browse", title = "Files", places = [], rootPath, onSelect, onOpen, onCancel }: RemoteFileManagerProps) {
  const [request, setRequest] = useState({ path: initialPath });
  const [listing, setListing] = useState<Awaited<ReturnType<RemoteFileProvider["list"]>>>();
  const [selected, setSelected] = useState<string>();
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<"name" | "size" | "modified">("name");
  const [view, setView] = useState<"list" | "grid">("list");
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState<string>();
  const path = listing?.path ?? initialPath;
  const load = (nextPath: string, resetFilter = true) => {
    setBusy(true);
    setSelected(undefined);
    if (resetFilter) setQuery("");
    setRequest({ path: nextPath });
  };

  useEffect(() => {
    const abort = new AbortController();
    setError(undefined);
    void provider.list(request.path, abort.signal).then(result => {
      if (!abort.signal.aborted) setListing(result);
    }, (cause: unknown) => {
      if (!abort.signal.aborted) setError(cause instanceof Error ? cause.message : String(cause));
    }).finally(() => { if (!abort.signal.aborted) setBusy(false); });
    return () => abort.abort();
  }, [provider, request]);

  const visible = useMemo(() => (error ? [] : listing?.entries ?? []).filter(entry => entry.name.toLowerCase().includes(query.toLowerCase())).sort((a, b) => {
    const folderOrder = Number(b.isDir) - Number(a.isDir); if (folderOrder) return folderOrder;
    if (sort === "size") return (b.size ?? -1) - (a.size ?? -1);
    if (sort === "modified") return (b.mtime ?? -1) - (a.mtime ?? -1);
    return a.name.localeCompare(b.name, undefined, { sensitivity: "base" });
  }), [error, listing, query, sort]);
  const chosen = visible.find(entry => entry.path === selected)
    ?? (!error && !selected && !query && listing?.path && mode !== "file" ? { path, name: labelForPath(path), isDir: true } : undefined);
  const [address, setAddress] = useState<string>();
  const tabStop = visible.some(entry => entry.path === selected) ? selected : visible[0]?.path;

  const activate = (entry: RemoteEntry) => {
    if (busy) return;
    if (entry.isDir) load(entry.path);
    else if (mode === "browse") onOpen?.(entry);
    else if (allowed(entry, mode)) onSelect?.(entry);
  };
  const confirm = () => { if (!busy && chosen && allowed(chosen, mode)) onSelect?.(chosen); };
  const moveFocus = (event: KeyboardEvent<HTMLDivElement>) => {
    if (!["ArrowDown", "ArrowUp", "ArrowRight", "ArrowLeft", "Home", "End"].includes(event.key)) return;
    const rows = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button")];
    const at = rows.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1
      : Math.max(0, Math.min(rows.length - 1, at + (["ArrowUp", "ArrowLeft"].includes(event.key) ? -1 : 1)));
    event.preventDefault();
    rows[next]?.focus();
    setSelected(rows[next]?.dataset.path);
  };

  return <section className="remote-file-manager" aria-label={title}>
    <header className="rfm-header">
      <div className="rfm-title"><Folder size={16} aria-hidden="true" /><strong>{title}</strong><span className="rfm-count">{visible.length}{listing?.truncated ? "+" : ""} items</span></div>
      <div className="rfm-actions">
        <button type="button" title="Refresh" aria-label="Refresh" onClick={() => load(path, false)} disabled={busy}><RefreshCw size={15} className={busy ? "rfm-spin" : ""} /></button>
      </div>
    </header>
    <div className="rfm-toolbar">
      <button type="button" title="Parent folder" aria-label="Parent folder" disabled={busy || !listing?.parent} onClick={() => { if (listing?.parent) load(listing.parent); }}><ArrowUp size={16} /></button>
      {rootPath && path !== rootPath && <button type="button" title="Working directory" aria-label="Working directory" onClick={() => load(rootPath)}><Folder size={15} /></button>}
      {mode === "browse" ? <div className="rfm-address" title={path}>{path}</div> : <form className="rfm-address" onSubmit={event => {
        event.preventDefault();
        if (!busy && address) { load(address); setAddress(undefined); }
      }}><input aria-label="Folder path" value={address ?? path} placeholder="Folder path" onChange={event => setAddress(event.target.value)} /></form>}
      <label className="rfm-search"><Search size={14} aria-hidden="true" /><input aria-label="Search files" placeholder="Search this folder" value={query} onChange={event => setQuery(event.target.value)} /></label>
      <select aria-label="Sort files" value={sort} onChange={event => setSort(event.target.value as typeof sort)}><option value="name">Name</option><option value="modified">Modified</option><option value="size">Size</option></select>
      <div className="rfm-view" role="group" aria-label="View"><button type="button" aria-label="List view" aria-pressed={view === "list"} onClick={() => setView("list")}><List size={15} /></button><button type="button" aria-label="Grid view" aria-pressed={view === "grid"} onClick={() => setView("grid")}><Grid2X2 size={15} /></button></div>
    </div>
    {places.length > 0 && <nav className="rfm-places" aria-label="Locations">{places.map(entry => <button type="button" key={entry.path} title={entry.path} aria-current={path === entry.path ? "location" : undefined} onClick={() => load(entry.path)}><Folder size={14} aria-hidden />{entry.name}</button>)}</nav>}
    {error && <div className="rfm-error" role="alert">{error}<button type="button" onClick={() => load(request.path, false)}>Retry</button></div>}
    {busy ? <div className="rfm-empty" role="status">Loading files…</div> : visible.length === 0 ? <div className="rfm-empty">{error ? "" : query ? "No matching files" : "This folder is empty"}</div> : <div className={`rfm-content ${view}`} role="listbox" aria-label="Remote files" onKeyDown={moveFocus}>
      {visible.map(entry => <button type="button" key={entry.path} data-path={entry.path} role="option" tabIndex={tabStop === entry.path ? 0 : -1} aria-selected={selected === entry.path} className={`rfm-entry ${selected === entry.path ? "selected" : ""}`} onClick={() => setSelected(entry.path)} onDoubleClick={() => activate(entry)} onKeyDown={event => { if (event.key === "Enter") { event.preventDefault(); activate(entry); } }}>
        <span className="rfm-icon">{entry.isDir ? <Folder size={view === "grid" ? 28 : 17} /> : <File size={view === "grid" ? 28 : 17} />}</span><span className="rfm-name" title={entry.path}>{entry.name}</span><span className="rfm-meta">{entry.isDir ? "Folder" : formatSize(entry.size)}</span><span className="rfm-date">{entry.mtime !== undefined ? new Date(entry.mtime).toLocaleDateString() : ""}</span>
      </button>)}
    </div>}
    {mode !== "browse" && <footer className="rfm-footer"><span className="rfm-selection" title={chosen?.path}>{chosen ? chosen.path : "Nothing selected"}</span>{onCancel && <button type="button" className="rfm-cancel" onClick={onCancel}>Cancel</button>}<button type="button" onClick={confirm} disabled={busy || !chosen || !allowed(chosen, mode)}>Select</button></footer>}
  </section>;
}
