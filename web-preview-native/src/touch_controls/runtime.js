/* global layout */
// layout is serialized by the bounded native parser before this runtime is embedded.
// Host-owned, self-contained keyboard-to-touch adapter. Runs with the game's page privileges.
if (window.cadreTouch || !document.body) return;
const host = document.createElement('div');
host.setAttribute('data-cadre-touch-pad', '');
const shadow = host.attachShadow({mode: 'open'});
const style = document.createElement('style');
style.textContent = `:host{all:initial;position:fixed;inset:0;z-index:2147483646;pointer-events:none;font:600 16px system-ui;color:white}button{pointer-events:auto;touch-action:none;user-select:none;-webkit-user-select:none;border:2px solid #ffffffa0;background:#15263bba;color:white;box-shadow:0 2px 8px #0006}button:active{background:#42658bcc}.buttons{position:absolute;bottom:max(18px,env(safe-area-inset-bottom));right:max(18px,env(safe-area-inset-right));display:grid;grid-template-columns:repeat(3,minmax(48px,64px));gap:10px}button.action{border-radius:50%;min-width:48px;min-height:56px;max-width:64px;overflow:hidden;overflow-wrap:anywhere;font:inherit}.stick{position:absolute;bottom:max(22px,env(safe-area-inset-bottom));left:max(22px,env(safe-area-inset-left));width:116px;height:116px;border-radius:50%;font-size:24px}.knob{display:block;pointer-events:none}button[hidden]{display:none}`;
shadow.append(style);
const media = window.matchMedia('(pointer: coarse)');
const keys = new Map();
const fingers = new Map();
const hidden = new Set(layout.buttons.filter(b => b.hidden).map(b => b.id));
const elements = new Map();
const namedKeys = {Space: [' ',32], Enter:['Enter',13], Escape:['Escape',27], Tab:['Tab',9], Backspace:['Backspace',8], ArrowLeft:['ArrowLeft',37], ArrowUp:['ArrowUp',38], ArrowRight:['ArrowRight',39], ArrowDown:['ArrowDown',40], ShiftLeft:['Shift',16], ShiftRight:['Shift',16], ControlLeft:['Control',17], ControlRight:['Control',17], AltLeft:['Alt',18], AltRight:['Alt',18]};
const keyboard = code => namedKeys[code] ?? (code.startsWith('Key') ? [code.slice(3).toLowerCase(),code.charCodeAt(3)] : code.startsWith('Digit') ? [code.slice(5),code.charCodeAt(5)] : [code,111 + Number(code.slice(1))]);
const target = () => [...document.querySelectorAll('canvas')].slice(0,64).reduce((best, canvas) => {
  const rect = canvas.getBoundingClientRect();
  return rect.width * rect.height > best.area ? {node:canvas, area:rect.width*rect.height} : best;
}, {node:document.body,area:0}).node;
const send = (node, code, down) => {
  const [key, keyCode] = keyboard(code);
  (node.isConnected ? node : window).dispatchEvent(new KeyboardEvent(down ? 'keydown' : 'keyup', {code,key,keyCode,which:keyCode,bubbles:true,cancelable:true,shiftKey:[...keys.keys()].some(k=>k.startsWith('Shift')),ctrlKey:[...keys.keys()].some(k=>k.startsWith('Control')),altKey:[...keys.keys()].some(k=>k.startsWith('Alt'))}));
};
let reconciling=false, settling=false;
// Publish ownership before dispatch: game listeners can synchronously hide controls
// or release every finger during a key event. Re-read live ownership after each send.
const reconcile = () => {
  if(reconciling)return;
  reconciling=true;
  try {
    for(let transition=0;transition<64;transition++) {
      const desired=new Set([...fingers.values()].flatMap(f=>f.keys));
      const old=[...keys.keys()].find(code=>!desired.has(code));
      if(old){const held=keys.get(old);keys.delete(old);send(held.node,old,false);continue;}
      const next=[...desired].find(code=>!keys.has(code));
      if(next){const node=target();keys.set(next,{node});send(node,next,true);continue;}
      return;
    }
    // Refuse an event-feedback loop instead of spinning in game callbacks.
    settling=true;
    const held=[...keys];keys.clear();
    const captured=[...fingers];fingers.clear();
    for(const [id,f]of captured){try{f.element.releasePointerCapture(id);}catch{/* already gone */}}
    for(const [code,value]of held)send(value.node,code,false);
  } finally {settling=false;reconciling=false;}
};
const end = id => {
  const finger=fingers.get(id);
  if (!finger) return;
  fingers.delete(id);
  try { finger.element.releasePointerCapture(id); } catch { /* capture may already be gone */ }
  reconcile();
};
const releaseAll = () => { for (const id of [...fingers.keys()]) end(id); };
const steer = (event, element) => {
  const box=element.getBoundingClientRect(), x=event.clientX-box.left-box.width/2, y=event.clientY-box.top-box.height/2;
  if (Math.hypot(x,y) < box.width * .15) return [];
  const sectors=[[1],[1,2],[2],[2,3],[3],[3,0],[0],[0,1]];
  return [...new Set(sectors[(Math.round(Math.atan2(y,x)/(Math.PI/4))+8)%8].map(i=>layout.stick[i]))];
};
const add = (id, element, codes) => {
  elements.set(id,element);
  element.type='button'; element.dataset.touchId=id;
  element.hidden=hidden.has(id);
  element.addEventListener('pointerdown', event => {
    if (settling || event.pointerType !== 'touch' || !media.matches || hidden.has(id) || document.hidden || fingers.has(event.pointerId)) return;
    // One finger steers. Separate action fingers may share keys, with one final release.
    if (id==='stick' && [...fingers.values()].some(f=>f.id==='stick')) return;
    event.preventDefault(); event.stopPropagation();
    const held=codes(event);
    fingers.set(event.pointerId,{id,element,keys:held});
    try { element.setPointerCapture(event.pointerId); } catch { end(event.pointerId); return; }
    reconcile();
  });
  element.addEventListener('pointermove', event => {
    const finger=fingers.get(event.pointerId);
    if (!finger || finger.element!==element || id!=='stick') return;
    event.preventDefault();
    const next=codes(event);
    finger.keys=next;
    reconcile();
  });
  for (const name of ['pointerup','pointercancel','lostpointercapture']) element.addEventListener(name,event=>{ if(fingers.get(event.pointerId)?.element===element) {event.preventDefault(); end(event.pointerId);} });
  return element;
};
if (layout.stick) {
  const stick=document.createElement('button'); stick.className='stick'; stick.textContent='\u2725'; stick.setAttribute('aria-label','Movement stick');
  shadow.append(add('stick',stick,event=>steer(event,stick)));
}
const buttons=document.createElement('div'); buttons.className='buttons';
const language = () => {
  let stored; try {stored=localStorage.getItem('game.language');} catch { /* optional game preference */ }
  const lang=(new URLSearchParams(location.search).get('lang') || stored || navigator.language || 'en').toLowerCase().split(/[-_]/)[0];
  return lang==='zh'?1:lang==='ja'?2:0;
};
const updateLabels=()=>{for(const b of layout.buttons) {const element=elements.get(b.id);element.textContent=b.labels[language()];element.setAttribute('aria-label',element.textContent);}};
for (const button of layout.buttons) {
  const element=document.createElement('button'); element.className='action';
  buttons.append(add(button.id,element,()=>[button.key]));
}
shadow.append(buttons); updateLabels();
const sync=()=>{releaseAll();host.style.display=media.matches&&!document.hidden?'block':'none';};
for(const event of ['pointerup','pointercancel','lostpointercapture']) document.addEventListener(event,e=>end(e.pointerId),true);
window.addEventListener('blur',releaseAll); window.addEventListener('pagehide',releaseAll); window.addEventListener('resize',releaseAll);
document.addEventListener('visibilitychange',sync); media.addEventListener('change',sync);
window.addEventListener('storage',updateLabels);
window.cadreTouch=Object.freeze({show(id,visible=true){
  if(typeof id!=='string'||typeof visible!=='boolean'||!elements.has(id)) return false;
  if(visible)hidden.delete(id);else {hidden.add(id);for(const [finger,f] of fingers)if(f.id===id)end(finger);}
  elements.get(id).hidden=!visible; return true;
},releaseAll});
document.body.append(host);sync();
