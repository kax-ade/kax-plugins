// Bounded, deterministic play program. No game-provided code is evaluated here.
export const DEFAULT_PROGRAM=Object.freeze({openingMs:15000,playMs:30000,startMs:15000,longMs:90000,settleMs:1500,sampleMs:1000,seed:7});
const DEFAULT_KEYS=['ArrowLeft','ArrowRight','ArrowUp','ArrowDown','KeyW','KeyA','KeyS','KeyD','Space','Enter'];
export function random(seed){let n=seed>>>0;return()=>{n=(Math.imul(n,1664525)+1013904223)>>>0;return n/4294967296;};}
export function touchKeys(layout){
  const keys=[];let nodes=0;
  const visit=(v,depth=0)=>{if(++nodes>256||depth>6)return;if(Array.isArray(v)){for(const item of v.slice(0,32))visit(item,depth+1);}else if(v&&typeof v==='object'){for(const [key,value]of Object.entries(v).slice(0,32)){if((key==='key'||key==='keys')&&typeof value==='string'&&/^(Arrow(Left|Right|Up|Down)|Key[A-Z]|Digit[0-9]|Space|Enter|ShiftLeft|ControlLeft)$/.test(value))keys.push(value);else visit(value,depth+1);}}};
  visit(layout);return [...new Set(keys)].slice(0,8);
}
export async function runProgram(port,program=DEFAULT_PROGRAM){
  const rng=random(program.seed),starts=(await port.starts()).slice(0,4),keys=(await port.keys()).slice(0,8);
  const inputKeys=keys.length?keys:DEFAULT_KEYS;
  const phases=[{kind:'opening',durationMs:program.openingMs,input:false},{kind:'play',durationMs:program.playMs,input:true},...starts.map(start=>({kind:'start',start,durationMs:program.startMs,input:true})),{kind:'long',start:starts[0],durationMs:program.longMs,input:true}];
  const phaseMarks=[];let actionIndex=0,lastCapture=-Infinity;
  for(const phase of phases){
    port.alive();
    let state=null;
    if(phase.kind!=='opening'){
      state=await port.begin(phase.start??null,program.seed);
      await port.wait(program.settleMs);
    }
    const at=port.now();phaseMarks.push({kind:phase.kind,startId:phase.start??null,atMs:at,requestedSeed:phase.kind==='opening'?null:program.seed,seedResult:state});
    await port.mark(phaseMarks.at(-1));
    let nextSample=at+program.sampleMs,nextAction=at;
    while(port.now()<at+phase.durationMs){
      port.alive();
      if(phase.input&&port.now()>=nextAction){
        const holdMs=Math.min(150+Math.floor(rng()*751),at+phase.durationMs-port.now());
        const tap=rng()<.25;
        const action=tap?{kind:'tap',x:.15+rng()*.7,y:.15+rng()*.7}:{kind:'key',key:inputKeys[Math.floor(rng()*inputKeys.length)],holdMs};
        await port.input(action);actionIndex++;
        nextAction=port.now()+100+Math.floor(rng()*301);
      }
      const until=Math.min(at+phase.durationMs,nextSample,phase.input?nextAction:Infinity);
      if(until>port.now())await port.wait(until-port.now());
      if(port.now()>=nextSample){await port.sample({phase:phase.kind,phaseMs:port.now()-at,actionIndex});nextSample=port.now()+program.sampleMs;if(port.now()-lastCapture>=5000){await port.capture(actionIndex);lastCapture=port.now();}}
    }
    await port.sample({phase:phase.kind,phaseMs:port.now()-at,actionIndex,final:true});
    await port.capture(actionIndex);
  }
  return {phaseMarks,inputSeed:program.seed,inputKeys,touchLayoutUsed:keys.length>0,longPlayMs:program.longMs,growthEligible:program.longMs>=60000};
}
