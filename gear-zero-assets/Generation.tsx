import * as React from "react";
import { useEffect, useMemo, useRef, useState } from "react";
type Receipt = {requestId:string;cost:number;phase:string;status:string;jobId?:string;assetId?:string};
type Build = {id:string;title:string;phase:string;admitting:boolean};
type State = {messageId?:string|null;build?:{id:string;title:string;project:string}|null;accountId:string;sessionId:string;server:string;authorizationCurrent:boolean;allowance:{active:boolean;limit:number;spent:number;held:number;remaining:number;requests:Receipt[]}};
type Quote = {cost:number;operation:string;coins:number};
type Request = <T>(method:string,params?:Record<string,unknown>)=>Promise<T>;
export function Generation({request,onChange,hasSession=true}:{request:Request;onChange:()=>void;hasSession?:boolean}) {
  const [builds,setBuilds] = useState<Build[]>([]), [selected,setSelected] = useState("");
  const [error,setError] = useState(""), [locked,setLocked] = useState(false);
  useEffect(()=>{
    let current=true;
    void request<{builds:Build[]}>("generation.builds").then(answer=>{
      if(current)setBuilds(answer.builds);
    }).catch(error=>{if(current)setError(error instanceof Error?error.message:"Build allowances are unavailable.");});
    return()=>{current=false;};
  },[request]);
  const scoped = useMemo<Request>(() => (method,params) => request(method,{...params,...(selected?{buildId:selected}:{})}),[request,selected]);
  return <section aria-label="Generation allowance target">
    <label>Generation budget<select aria-label="Generation budget" disabled={locked} value={selected} onChange={e=>setSelected(e.target.value)}>
      <option value="">{hasSession?"This chat or its native build":"Choose a native build"}</option>
      {builds.map(build=><option key={build.id} value={build.id}>{build.title} · {build.phase}</option>)}
    </select></label>
    {error?<p role="status">{error}</p>:null}
    {hasSession||selected?<GenerationPurse key={selected} request={scoped} onChange={onChange} onBusy={setLocked}/>:<p>Select a build to review its separate generation allowance. New builds start with zero coins.</p>}
  </section>;
}
function GenerationPurse({request,onChange,onBusy}:{request:Request;onChange:()=>void;onBusy:(busy:boolean)=>void}) {
  const [state,setState] = useState<State>();
  const [quote,setQuote] = useState<Quote>();
  const [limit,setLimit] = useState("0");
  const [prompt,setPrompt] = useState("");
  const [error,setError] = useState("");
  const [busy,setBusy] = useState(false);
  const live = useRef(true), running = useRef(false);
  useEffect(()=>{live.current=true;void refresh().catch(report);return()=>{live.current=false;};},[request]);
  function report(error:unknown) {if(live.current)setError(error instanceof Error?error.message:"Generation request failed.");}
  async function refresh() {
    const next = await request<State>("generation.allowance");
    if(!live.current)return;
    setState(next);setLimit(String(next.allowance.limit));
    const price = await request<Quote>("generation.capabilities");
    if(live.current)setQuote(price);
  }
  async function action(work:()=>Promise<unknown>) {
    if(running.current)return;running.current=true;setBusy(true);onBusy(true);setError("");
    try {await work();await refresh();onChange();}
    catch(error){report(error);try{await refresh();}catch{/* Keep the original error and last read. */}}
    finally {running.current=false;onBusy(false);if(live.current)setBusy(false);}
  }
  const a=state?.allowance;
  const permitted=!!a?.active&&state?.authorizationCurrent===true;
  const build=state?.build;
  return <details className="coins-panel generation-panel"><summary>{build?"Build":"Chat"} generation allowance · {a ? `${a.remaining} coins remaining` : "0 coins by default"}</summary>
    <p>{state?.messageId?"This allowance belongs to the accepted native message. A new input pauses it. Review spoken grants in the chat’s Message coins control. ":""}A finite total for this {build?"native build":"chat"} and account. Spending and pending reservations survive restarts, lower limits, and regrants. Agent tool approvals still apply.</p>
    {state ? <p>Last read · {build?"Build":"Chat"}: <code>{build?build.title:state.sessionId}</code>{build?<><br/>Build ID: <code>{build.id}</code> · Project: <code>{build.project}</code></>:null} · Account: <code>{state.accountId}</code><br/>Limit {a!.limit} · Spent {a!.spent} · Held {a!.held} · Remaining {a!.remaining}{!permitted ? " · Grant required" : ""}</p> : null}
    <label>Total {build?"build":"chat"} allowance (0–200 coins)<input aria-label={build?"Total build allowance":"Total chat allowance"} type="number" min={0} max={200} step={1} value={limit} disabled={busy} onChange={e=>setLimit(e.target.value)}/></label>
    <div className="filters"><button disabled={busy||!state||!/^\d+$/.test(limit)||Number(limit)>200} onClick={()=>void action(()=>request("generation.grant",{limit:Number(limit)}))}>Review allowance</button>
    <button disabled={busy||!a||a.limit>=200} onClick={()=>void action(()=>request("generation.grant",{limit:Math.min(200,a!.limit+50)}))}>Review +50 coins</button>
    <button disabled={busy||!state} onClick={()=>void action(()=>request("generation.revoke",{accountId:state!.accountId}))}>Revoke allowance</button>
    <button disabled={busy} onClick={()=>void action(async()=>undefined)}>Refresh allowance and jobs</button></div>
    <p>Revoking prevents new admission. Already admitted requests may still charge. Interrupted submissions retain their reservation; Cadre never submits them again automatically. Only a matching server-confirmed refund restores it.</p>
    <label>Text-only image prompt<textarea aria-label="Image generation prompt" value={prompt} disabled={busy} maxLength={4000} onChange={e=>setPrompt(e.target.value)}/></label>
    <button className="primary" disabled={busy||!permitted||!quote||a!.remaining<quote.cost||!prompt.trim()} onClick={()=>{const id=crypto.randomUUID().replaceAll("-","");void action(()=>request("generation.submit",{requestId:id,prompt,expectedCoinCost:quote!.cost}));}}>{busy ? "Working…" : quote ? `Generate image · ${quote.cost} coins` : "Generation price unavailable"}</button>
    <small>One text-only image. Prices are checked again before submission. Each click starts different work. Read an existing request below to check progress.</small>
    {error ? <p role="alert">{error}</p> : null}
    {a?.requests.length ? <ol aria-label={build?"Build generation requests":"Chat generation requests"}>{[...a.requests].reverse().map(r=><li key={r.requestId}><code>{r.requestId}</code> · {r.cost} coins · {r.status} ({r.phase}) {r.assetId?<code>{r.assetId}</code>:null}<button disabled={busy} onClick={()=>void action(()=>request("generation.job",{requestId:r.requestId,...(state?.messageId?{messageId:state.messageId}:{})}))}>Read request</button></li>)}</ol> : null}
  </details>;
}
