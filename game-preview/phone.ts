type Bridge = {call(method:string,params:unknown):Promise<unknown>};
type Phone = {state:"running"|"stopped";url:string;qrSvg:string;expiresAt:number;measurement:string;phones:unknown[]};
/** Explicit controls; construction, rendering and restoring never start LAN exposure. */
export class PhonePlaytest {
  readonly root:HTMLElement;
  private runId?:string;
  private phone?:Phone;
  private savedReportId?:string;
  private timer?:ReturnType<typeof setTimeout>;
  private busy=false;
  private disposed=false;
  private generation=0;
  private readonly bridge:Bridge;
  constructor(host:HTMLElement,bridge:Bridge){
    this.bridge=bridge;
    this.root=host.ownerDocument.createElement("section");this.root.className="phone-playtest";this.root.setAttribute("aria-label","Real phone playtest");
    this.root.innerHTML=`<h2>Play on your phone</h2><p>Serve this captured public build over LAN HTTP. Start opens a private-interface listener for up to 30 minutes; Stop or closing this preview ends access.</p><label>This machine's LAN IPv4 address <input name="phone-address" placeholder="192.168.1.10" inputmode="decimal" spellcheck="false"></label><div class="phone-actions"><button data-phone="start">Start LAN playtest</button><button data-phone="stop" disabled>Stop phone link</button><button data-phone="save" disabled>Save report</button><button data-phone="last">Open last report</button><button data-phone="prepare" disabled>Ask agent to fix</button></div><p class="phone-status" role="status">No LAN listener opened.</p><p class="phone-error" role="alert" hidden></p><div class="phone-link" hidden><img alt="Scan this QR code on a phone on the same LAN" width="240" height="240"><label>Phone link <input name="phone-url" readonly></label><p>Keep this link private. It is an expiring bearer link; device identity and reported metrics are unverified.</p></div><pre class="phone-report" aria-label="Phone browser report">No phone report yet.</pre><pre class="phone-saved-report" aria-label="Saved phone report">No saved phone report opened.</pre><p>Measures callbacks after load and reported errors. No heat, battery, presented-frame or secure-context certification. Backgrounding or network loss is “lost”, not a proven crash.</p>`;
    host.append(this.root);
    for(const action of ["start","stop","save","last","prepare"]){this.button(action).addEventListener("click",()=>{void this.perform(action)});}
    this.render();
  }
  private button(action:string):HTMLButtonElement{return this.root.querySelector(`[data-phone=${action}]`)!;}
  private status(text:string):void{this.root.querySelector<HTMLElement>(".phone-status")!.textContent=text;}
  update(runId:string|undefined):void{
    if(this.runId===runId)return;this.generation++;this.runId=runId;this.phone=undefined;if(this.timer)clearTimeout(this.timer);this.timer=undefined;this.status("No LAN listener opened for this preview.");this.render();
  }
  private async call(method:string,params:unknown):Promise<Record<string,unknown>>{
    const answer=await this.bridge.call(method,params) as {ok?:boolean;value?:Record<string,unknown>;error?:{message?:string}};
    if(!answer?.ok||!answer.value)throw new Error(answer?.error?.message??"Phone playtest request failed");return answer.value;
  }
  private showPhone(value:unknown):void{
    const phone=value as Phone|undefined;
    if(!phone)return;
    if(!["running","stopped"].includes(phone.state)||typeof phone.url!=="string"||phone.url.length>512||!/^http:\/\/\d+\.\d+\.\d+\.\d+:\d+\/[a-f0-9]{32}\/__cadre_phone\/$/.test(phone.url)
      ||typeof phone.qrSvg!=="string"||phone.qrSvg.length>100_000||!phone.qrSvg.includes("<svg")||!Array.isArray(phone.phones)||phone.phones.length>4)throw new Error("Invalid phone playtest result");
    this.phone=phone;
    this.status(phone.state==="running"?`LAN link open until ${new Date(phone.expiresAt*1000).toLocaleTimeString()}`:"Phone link stopped.");
    this.root.querySelector<HTMLElement>(".phone-report")!.textContent=JSON.stringify({measurement:phone.measurement,state:phone.state,phones:phone.phones},null,2);
    this.render();
    if(this.timer)clearTimeout(this.timer);
    if(phone.state==="running")this.timer=setTimeout(()=>{void this.poll()},2000);
  }
  private async poll():Promise<void>{
    if(this.disposed||!this.runId||this.phone?.state!=="running")return;
    if(this.busy){this.timer=setTimeout(()=>{void this.poll()},2000);return;}
    const id=this.runId,generation=this.generation;
    try{const result=await this.call("phone.poll",{runId:id});if(!this.disposed&&this.runId===id&&this.generation===generation)this.showPhone(result.phone);}
    catch(error){if(this.generation===generation){this.fail(error);this.phone=undefined;this.render();}}
  }
  private async perform(action:string):Promise<void>{
    if(this.disposed||this.busy)return;
    if(["start","stop"].includes(action)){this.generation++;if(this.timer)clearTimeout(this.timer);this.timer=undefined;}
    const runId=this.runId,generation=this.generation;
    if(["start","stop","save"].includes(action)&&!runId)return;
    this.busy=true;this.root.querySelector<HTMLElement>(".phone-error")!.hidden=true;this.render();
    try{
      const params=action==="start"?{runId,address:this.root.querySelector<HTMLInputElement>("[name=phone-address]")!.value.trim()}: action==="prepare"?{reportId:this.savedReportId}:action==="last"?{}:{runId};
      const result=await this.call(`phone.${action}`,params);
      if(this.disposed||this.generation!==generation)return;
      if(result.phone)this.showPhone(result.phone);
      if(action==="save"||action==="last"){
        this.root.querySelector<HTMLElement>(".phone-saved-report")!.textContent=result.report?JSON.stringify(result.report,null,2):"No saved phone report.";
        const saved=result.report as {id?:unknown}|undefined;this.savedReportId=typeof saved?.id==="string"?saved.id:undefined;this.status(action==="save"?"Report saved in this local profile.":"Opened last saved report; this does not restart a listener.");
      }
      if(action==="prepare")this.status(result.status==="inserted"?"Prepared an unsent draft in the selected chat. Review it, then use ordinary Send.":result.status==="pending-inspection"?"The operation was retained for inspection. Open Pending drafts in Evidence before retrying.":"Preparation cancelled.");
      if(action==="start"&&result.cancelled)this.status("Start cancelled. No new LAN listener opened.");
    }catch(error){if(this.generation===generation)this.fail(error)}
    finally{this.busy=false;if(!this.disposed){this.render();if(!this.timer&&this.phone?.state==="running")this.timer=setTimeout(()=>{void this.poll()},2000);}}
  }
  private fail(error:unknown):void{const element=this.root.querySelector<HTMLElement>(".phone-error")!;element.textContent=error instanceof Error?error.message.slice(0,512):"Phone playtest unavailable";element.hidden=false;}
  private render():void{
    this.button("start").disabled=this.busy||!this.runId||this.phone?.state==="running";
    this.button("stop").disabled=this.busy||this.phone?.state!=="running";
    this.button("save").disabled=this.busy||!this.phone;
    this.button("last").disabled=this.busy;
    this.button("prepare").disabled=this.busy||!this.savedReportId;
    const box=this.root.querySelector<HTMLElement>(".phone-link")!;box.hidden=this.phone?.state!=="running";
    const url=this.root.querySelector<HTMLInputElement>("[name=phone-url]")!;url.value=this.phone?.state==="running"?this.phone.url:"";
    const image=box.querySelector("img")!;if(this.phone?.state==="running")image.src=`data:image/svg+xml,${encodeURIComponent(this.phone.qrSvg)}`;else image.removeAttribute("src");
  }
  dispose():void{this.disposed=true;this.generation++;if(this.timer)clearTimeout(this.timer);this.root.remove();}
}
