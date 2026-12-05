import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {runInNewContext} from 'node:vm';
const script=readFileSync(new URL('./phone-runtime.js',import.meta.url),'utf8');
function clock({coarse=true,studio=false,hidden=false,path='/index.html',origin='https://game.example'}={}) {
  let next=0,at=0;const queue=new Map(),listeners=[],styles=[];
  const media={matches:coarse};
  const win={matchMedia:()=>media,requestAnimationFrame:callback=>{queue.set(++next,callback);return next;},cancelAnimationFrame:id=>queue.delete(id)};
  if(studio)win.__studio={};if(hidden)win.__cadreHiddenRead=()=>({});
  const native=win.requestAnimationFrame;
  const location={hostname:new URL(origin).hostname,pathname:path,origin};
  const document={addEventListener:(...args)=>listeners.push(args),createElement:()=>({}),head:{append:value=>styles.push(value)}};
  const install=()=>runInNewContext(script,{window:win,location,document});install();
  function step(ms){at+=ms;for(const [id,callback] of [...queue]){if(queue.delete(id))callback(at);}}
  return{win,native,queue,listeners,styles,media,install,step,run:(count,ms)=>{for(let i=0;i<count;i++)step(ms);}};
}
for(const hz of [60,90,100,120,144])test(`coarse ${hz}Hz calibrates to ${hz>=120?hz/2:hz} callbacks per second`,()=>{
  const c=clock(),seen=[];let id;function loop(t){seen.push(t);id=c.win.requestAnimationFrame(loop);}id=c.win.requestAnimationFrame(loop);
  c.run(60,1000/hz);seen.length=0;c.run(120,1000/hz);
  assert.equal(seen.length,hz>=120?60:120);c.win.cancelAnimationFrame(id);assert.equal(c.queue.size,0);
});
test('fine pointers keep their original clock and compatibility is idempotent',()=>{
  const c=clock({coarse:false});assert.equal(c.win.requestAnimationFrame,c.native);
  c.install();assert.equal(c.listeners.length,1);assert.equal(c.listeners[0][0],'click');
  assert.equal(c.styles.length,1);assert.equal(c.styles[0].textContent,':where(html){touch-action:manipulation}');
});
test('same native timestamp cohorts agree, cancellations survive skipped frames, and recalibration restores60Hz',()=>{
  const c=clock(),a=[],b=[];let idA,idB;
  function first(t){a.push(t);idA=c.win.requestAnimationFrame(first);}function second(t){b.push(t);idB=c.win.requestAnimationFrame(second);}
  idA=c.win.requestAnimationFrame(first);idB=c.win.requestAnimationFrame(second);c.run(120,1000/120);assert.deepEqual(a,b);
  let cancelled=false;const id=c.win.requestAnimationFrame(()=>{cancelled=true;});c.step(1000/120);c.win.cancelAnimationFrame(String(id));c.step(1000/120);assert.equal(cancelled,false);
  c.run(60,1000/60);a.length=0;b.length=0;c.run(60,1000/60);assert.equal(a.length,60);assert.deepEqual(a,b);
  c.media.matches=false;a.length=0;c.run(60,1000/120);assert.equal(a.length,60);
  c.win.cancelAnimationFrame(idA);c.win.cancelAnimationFrame(idB);assert.equal(c.queue.size,0);
});
for(const options of [{studio:true},{hidden:true},{origin:'https://cadre-hidden-playtest.invalid'},{origin:'http://127.0.0.1:7878',path:'/0123456789abcdef0123456789abcdef/index.html'}])test(`native clocks stand down: ${JSON.stringify(options)}`,()=>{
  const c=clock(options);assert.equal(c.win.requestAnimationFrame,c.native);assert.equal(c.styles.length,0);assert.equal(c.listeners.length,0);
});

test('cancellation uses native unsigned integer coercion exactly once',()=>{
  const c=clock();let called=false,coerced=0;const id=c.win.requestAnimationFrame(()=>{called=true;});
  c.win.cancelAnimationFrame({valueOf(){coerced++;return id+2**32;}});c.step(1000/60);
  assert.equal(coerced,1);assert.equal(called,false);
  assert.throws(()=>c.win.cancelAnimationFrame(1n),{name:'TypeError'});
});
