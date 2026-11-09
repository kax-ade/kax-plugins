/** Disposable browser worker. Rust owns Chrome, this process group, frozen input and timeout. */
import { createServer } from 'node:http';
import { readFile, realpath, stat, writeFile } from 'node:fs/promises';
import { resolve, sep, extname } from 'node:path';
import { createHash } from 'node:crypto';
import { performance } from 'node:perf_hooks';
import { setTimeout as delay } from 'node:timers/promises';
import { chromium } from 'playwright-core';
import { PNG } from 'pngjs';

export function resizeFrame(bytes) {
  const source=PNG.sync.read(bytes,{skipRescale:true});
  if(!source.width||!source.height||source.width>1280||source.height>720)throw new Error('Invalid captured dimensions.');
  const scale=Math.min(1,480/source.width,480/source.height),width=Math.max(1,Math.round(source.width*scale)),height=Math.max(1,Math.round(source.height*scale)),out=new PNG({width,height});
  for(let y=0;y<height;y++)for(let x=0;x<width;x++){
    const at=(y*width+x)*4,from=(Math.min(source.height-1,Math.floor(y/scale))*source.width+Math.min(source.width-1,Math.floor(x/scale)))*4;
    source.data.copy(out.data,at,from,from+4);
  }
  return PNG.sync.write(out,{colorType:6,bitDepth:8});
}
export async function film(dir,endpoint) {
  const root=await realpath(resolve(dir,'playable')),input=JSON.parse(await readFile(resolve(dir,'input.json'),'utf8'));
  if(typeof input.start!=='string'||!input.start.trim()||input.start.length>200)throw new Error('Missing declared move.');
  const {left,top,width,height}=input.box??{};
  if(![left,top,width,height].every(Number.isFinite)||left<0||top<0||width<0.05||height<0.05||left+width>1||top+height>1)throw new Error('Invalid normalized crop.');
  const mime={'.html':'text/html','.js':'text/javascript','.mjs':'text/javascript','.css':'text/css','.json':'application/json','.wasm':'application/wasm','.png':'image/png','.jpg':'image/jpeg','.webp':'image/webp','.svg':'image/svg+xml','.woff2':'font/woff2'};
  const server=createServer(async(req,res)=>{
    try {
      const name=decodeURIComponent(new URL(req.url,'http://localhost').pathname),path=await realpath(resolve(root,'.'+(name==='/'?'/index.html':name)));
      const info=await stat(path);if(!path.startsWith(root+sep)||!info.isFile()||info.size>64*1024*1024)throw new Error('Outside frozen build.');
      res.writeHead(200,{'Content-Type':mime[extname(path)]??'application/octet-stream','Cache-Control':'no-store','Cross-Origin-Opener-Policy':'same-origin','Cross-Origin-Embedder-Policy':'require-corp'});res.end(await readFile(path));
    }catch{res.writeHead(404);res.end();}
  });
  let browser,context;
  try {
    await new Promise((ok,no)=>{server.once('error',no);server.listen(0,'127.0.0.1',ok);});
    const origin=`http://127.0.0.1:${server.address().port}`;
    browser=await chromium.connectOverCDP(endpoint,{timeout:15000});
    context=await browser.newContext({viewport:{width:1280,height:720},deviceScaleFactor:1,serviceWorkers:'block'});
    await context.route('**/*',route=>{const url=new URL(route.request().url());return url.origin===origin||['data:','blob:'].includes(url.protocol)?route.continue():route.abort('blockedbyclient');});
    await context.routeWebSocket('**/*',socket=>socket.close());
    const page=await context.newPage();await page.goto(origin,{waitUntil:'domcontentloaded',timeout:20000});
    await page.waitForFunction(()=>{const s=window.__studio;return !!s&&(typeof s.demo==='function'||s.__shim===true&&typeof s.fromStudio?.demo==='function');},null,{timeout:25000});
    const answer=await page.evaluate(async name=>{
      const s=window.__studio,shim=s.__shim===true&&typeof s.fromStudio?.demo==='function';
      const answer=await(shim?s.fromStudio.demo(name):s.demo(name));
      if(answer?.ok===true&&!shim&&typeof s.start==='function')s.start();
      return {ok:answer?.ok===true,reason:typeof answer?.reason==='string'?answer.reason.slice(0,300):null};
    },input.start);
    if(!answer.ok)throw new Error(`Named move refused: ${answer.reason??'runtime did not confirm the start'}`);
    await delay(1200);
    const clip={x:Math.round(left*1280),y:Math.round(top*720),width:Math.max(1,Math.floor(width*1280)),height:Math.max(1,Math.floor(height*720))};
    clip.width=Math.min(clip.width,1280-clip.x);clip.height=Math.min(clip.height,720-clip.y);
    const began=performance.now(),frames=[];let total=0;
    for(let index=0;index<30;index++){
      await delay(Math.max(0,began+index*100-performance.now()));
      const seconds=(performance.now()-began)/1000;
      const bytes=resizeFrame(await page.screenshot({type:'png',clip,animations:'allow',timeout:10000}));total+=bytes.length;
      if(total>12*1024*1024)throw new Error('Film exceeds the 12 MiB frame budget.');
      await writeFile(resolve(dir,`frame-${String(index).padStart(2,'0')}.png`),bytes,{flag:'wx'});
      frames.push({index,seconds,sha256:createHash('sha256').update(bytes).digest('hex'),size:bytes.length});
    }
    await writeFile(resolve(dir,'frames.json'),JSON.stringify(frames),{flag:'wx'});
  } finally {
    try{await context?.close();await browser?.close();}finally{server.closeAllConnections();await new Promise(ok=>server.close(ok));}
  }
}
