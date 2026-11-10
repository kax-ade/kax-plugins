import * as React from "react";
import { useEffect, useState } from "react";
type Wallet = { coins: number; policyRevision: number; prices: Record<string, number> };
type Entry = { id: number; amount: number; occurredAt: string; reason: string; castleTitle: string | null };
export function Coins({ request, revision }: { request: <T>(method: string) => Promise<T>; revision: number }) {
  const [wallet,setWallet] = useState<Wallet>();
  const [entries,setEntries] = useState<Entry[]>();
  const [error,setError] = useState("");
  const [tick,setTick] = useState(0);
  useEffect(() => {
    let alive = true;
    setError("");
    void Promise.all([request<Wallet>("wallet.read"),request<{entries:Entry[]}>("wallet.ledger")]).then(([balance,ledger]) => {
      if (alive) { setWallet(balance); setEntries(ledger.entries); }
    }, error => { if (alive) setError(error instanceof Error ? error.message : "Wallet refresh failed."); });
    const focus = () => setTick(value => value+1);
    window.addEventListener("focus",focus);
    return () => { alive=false; window.removeEventListener("focus",focus); };
  },[request,revision,tick]);
  return <details className="coins-panel"><summary>{wallet ? `${error ? "Last read: " : ""}${wallet.coins} Gear Zero coins` : "Gear Zero wallet"}</summary>
    <p>Gear Zero owns this balance and its charges. Purchases always ask before spending.</p>
    <button onClick={() => setTick(value => value+1)}>Refresh wallet</button>
    {error ? <p role="status">Wallet refresh failed. {error}</p> : !wallet ? <p role="status">Reading wallet…</p> : null}
    {wallet ? <small>Price policy {wallet.policyRevision}. Balance may change before a purchase.</small> : null}
    {entries ? <ol aria-label="Latest coin movements">{entries.map(entry => <li key={entry.id}><strong>{entry.amount > 0 ? "+" : ""}{entry.amount}</strong> · {entry.reason} · {entry.castleTitle || new Date(entry.occurredAt).toLocaleString("en-US")}</li>)}</ol> : null}
    {entries?.length === 0 ? <p>No recent coin movements.</p> : null}
  </details>;
}
