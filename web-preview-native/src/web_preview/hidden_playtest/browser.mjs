import {createRequire} from 'node:module';
import {readFile,rm} from 'node:fs/promises';
import {extname,dirname} from 'node:path';
import {runProgram,touchKeys} from './program.mjs';
import {installProbe} from './probe.mjs';
import {browserCustody} from './lifecycle.mjs';
const config=JSON.parse(await readFile(process.argv[2],'utf8'));
const {chromium}=createRequire(config.packageEntry)('playwright-core');
const emit=value=>process.stdout.write(JSON.stringify(value)+'\n');
const files=new Map(config.files.map(file=>[file.name,file]));
const MIME={'.html':'text/html','.htm':'text/html','.js':'text/javascript','.mjs':'text/javascript','.css':'text/css','.json':'application/json','.wasm':'application/wasm','.svg':'image/svg+xml','.png':'image/png','.jpg':'image/jpeg','.webp':'image/webp','.woff2':'font/woff2','.mp3':'audio/mpeg','.ogg':'audio/ogg','.mp4':'video/mp4'};
let browser,context,crashed=false,closing=false;
const custody=browserCustody(()=>chromium.launch({channel:'chrome',headless:true,timeout:15000,args:['--disable-background-timer-throttling','--disable-renderer-backgrounding','--disable-backgrounding-occluded-windows','--force-webrtc-ip-handling-policy=disable_non_proxied_udp']}),()=>rm(dirname(process.argv[2]),{recursive:true,force:true}).catch(()=>{}));
const cleanup=()=>{closing=true;return custody.close();};
process.stdin.resume();process.stdin.on('end',()=>{void cleanup().finally(()=>process.exit(2));});
process.on('SIGTERM',()=>{void cleanup().finally(()=>process.exit(2));});
const errors=[];const samples=[];const started=performance.now();
try{
 browser=await custody.ready;
 if(closing){await cleanup();process.exit(2);}
 context=await browser.newContext({viewport:{width:844,height:390},deviceScaleFactor:1,isMobile:true,hasTouch:true,serviceWorkers:'block',acceptDownloads:false});
 const origin='https://cadre-hidden-playtest.invalid';
 await context.route('**/*',async route=>{
  let url,path;try{url=new URL(route.request().url());path=decodeURIComponent(url.pathname).slice(1);}catch{return route.abort();}
  if(url.origin!==origin||!['GET','HEAD'].includes(route.request().method()))return route.abort();
  const file=files.get(path);if(!file)return route.fulfill({status:404,body:''});
  return route.fulfill({status:200,body:await readFile(file.slot),contentType:MIME[extname(path)]??'application/octet-stream',headers:{'Content-Security-Policy':"default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; style-src 'self' 'unsafe-inline'; connect-src 'self'; frame-src 'none'; worker-src 'self' blob:; object-src 'none'; base-uri 'self'; form-action 'none'",'Cross-Origin-Opener-Policy':'same-origin','Cross-Origin-Embedder-Policy':'require-corp','Cache-Control':'no-store'}});
 });
 await context.routeWebSocket('**/*',socket=>socket.close());
 const page=await context.newPage();
 page.on('pageerror',e=>{if(errors.length<20)errors.push(String(e.message).slice(0,500));});
 page.on('console',m=>{if(m.type()==='error'&&errors.length<20)errors.push(m.text().slice(0,500));});
 page.on('crash',()=>{crashed=true;});page.on('popup',p=>void p.close());
 await page.addInitScript(installProbe);
 const cdp=await context.newCDPSession(page);await cdp.send('Performance.enable');await cdp.send('Emulation.setCPUThrottlingRate',{rate:4});
 await page.goto(`${origin}/${config.entry}`,{waitUntil:'load',timeout:25000});
 // Normalize before the first untouched phase, so captures never change zoom mid-program.
 await cdp.send('Emulation.setPageScaleFactor',{pageScaleFactor:1});
 const boundedState=()=>{try{const game=window.cadreGame;const text=JSON.stringify({source:'game-reported',controls:(()=>{const d=game?.controls?.describe?.();return d?{capabilities:d.capabilities,starts:d.starts,simulation:d.simulation,schemaRevision:d.schemaRevision,lastSequence:d.lastSequence}:null})(),state:typeof game?.getState==='function'?game.getState():typeof game?.state==='function'?game.state():null});return text.length<=1024?JSON.parse(text):{source:'game-reported',unavailable:'state too large'};}catch{return {source:'game-reported',unavailable:'state read failed'};}};
 const state=()=>page.evaluate(boundedState);
 const capture=async actionIndex=>{const png=await page.screenshot({type:'png',timeout:10000,animations:'allow',clip:{x:0,y:0,width:844,height:390},scale:'css'});if(png.length>2*1024*1024)throw Error('Game PNG exceeds 2 MiB');emit({kind:'frame',actionIndex,png:png.toString('base64')});};
 let previousWork=null,previousAt=performance.now();
 const result=await runProgram({
  now:()=>performance.now()-started,
  alive:()=>{if(crashed||closing)throw Error('Browser stopped or crashed');},
  wait:ms=>page.waitForTimeout(ms),
  starts:async()=>{const s=await state();return s.controls?.capabilities?.starts===true&&Array.isArray(s.controls?.starts)?s.controls.starts.slice(0,4).map(s=>s.id).filter(s=>typeof s==='string'&&/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(s)):[];},
  keys:async()=>{const file=files.get('data/touch.json');if(!file||file.bytes>65536)return[];try{return touchKeys(JSON.parse(await readFile(file.slot,'utf8')));}catch{return[];}},
  begin:async(startId,seed)=>{
   const before=await state();const d=before.controls;
   if(!d||!(startId?d.capabilities?.starts:d.capabilities?.reset))return{source:'game-reported',supported:false,appliedSeed:null,reason:'No cooperative reset/start contract'};
   const command={kind:startId?'start':'reset',commandId:`check-${Date.now()}`,sequence:d.lastSequence+1,schemaRevision:d.schemaRevision,...(startId?{startId,seed}:{seed,clearRuntimeSaves:false})};
   const answer=await page.evaluate(command=>{const c=window.cadreGame?.controls;if(!c)return null;return c.apply(command);},command);
   const after=await state();const accepted=answer?.accepted===true&&after.controls?.simulation?.seed===seed&&(startId?after.controls?.simulation?.startId===startId:after.controls?.simulation?.startId===null);
   const observation={source:'game-reported',supported:true,accepted,requestedSeed:seed,appliedSeed:accepted?after.controls.simulation.seed:null,startId,before,after};emit({kind:'observation',value:observation});
   if(!accepted)throw Error('Game refused the requested seeded reset/start or readback disagreed');
   return observation;
  },
  mark:async value=>{emit({kind:'phase',value});},
  input:async action=>{const before=await state();if(action.kind==='tap'){await page.touchscreen.tap(Math.round(action.x*844),Math.round(action.y*390));}else{const key=action.key.startsWith('Key')?action.key.slice(3).toLowerCase():action.key.startsWith('Digit')?action.key.slice(5):action.key==='Space'?' ':action.key;await page.keyboard.down(key);await page.waitForTimeout(action.holdMs);await page.keyboard.up(key);}emit({kind:'action',value:{...action,atMs:performance.now()-started,before,after:await state(),source:'browser-input-dispatch'}});},
  sample:async phase=>{const [instrumented,perf,heap]=await Promise.all([page.evaluate(()=>window.__cadreHiddenRead()),cdp.send('Performance.getMetrics'),cdp.send('Runtime.getHeapUsage').catch(()=>null)]);const work=perf.metrics.find(m=>m.name==='TaskDuration')?.value??null;const now=performance.now(),spanMs=now-previousAt;const sample={...phase,atMs:now-started,spanMs,...instrumented,heapBytes:heap?.usedSize??null,busy:work!==null&&previousWork!==null?Math.min(1,Math.max(0,(work-previousWork)*1000/spanMs)):null};previousWork=work;previousAt=now;samples.push(sample);emit({kind:'sample',value:sample});},
  capture,
 },config.program);
 const median=values=>{const a=values.filter(v=>typeof v==='number'&&Number.isFinite(v)).sort((a,b)=>a-b);return a.length?a[Math.floor(a.length/2)]:null;};
 const fps=median(samples.map(s=>s.frames===null?null:s.frames*1000/s.spanMs));const hitches=samples.map(s=>s.longestMs).filter(Number.isFinite);const busy=median(samples.map(s=>s.busy));const heaps=samples.map(s=>s.heapBytes).filter(Number.isFinite);
 const long=samples.filter(s=>s.phase==='long'&&Number.isFinite(s.heapBytes));const growth=result.growthEligible&&long.length>=2&&long.at(-1).phaseMs-long[0].phaseMs>=60000?long.at(-1).heapBytes-long[0].heapBytes:null;
 emit({kind:'report',value:{version:2,evidence:'desktop-chromium-simulation',complete:true,chrome:browser.version(),viewport:{width:844,height:390},slowdown:4,program:config.program,...result,samples,actualDurationMs:performance.now()-started,errors,crashed,contextLost:samples.at(-1)?.contextLost??0,cadence:{fps,hitchMs:hitches.length?Math.max(...hitches):null,level:fps===null?'unknown':fps<25?'poor':fps<45?'fair':'good'},workload:{busyShare:busy,level:busy===null?'unknown':busy>=.8?'poor':busy>=.5?'fair':'good'},heap:{peakBytes:heaps.length?Math.max(...heaps):null,longPlayGrowthBytes:growth,growthMeaning:'JS heap trend only; no leak verdict'},limitations:['Desktop Chrome simulation; no physical-phone, temperature, battery or crash-safety certification.','Callback cadence is page instrumentation, not GPU presentation rate.','Browser JS heap and main-thread workload are separate native CDP metrics.','Tracked WASM/audio and canvas bytes are partial instrumented estimates; GPU/process memory is unavailable.','Controls, game state, starts and seed readback are self-reported by the game.','No model inference or automatic paid remediation is performed.']}});
}catch(error){emit({kind:'failure',error:String(error?.message??error).slice(0,1000),crashed});process.exitCode=1;}finally{await cleanup();process.stdin.destroy();}
