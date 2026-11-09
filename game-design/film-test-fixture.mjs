/** Procedural CC0 named-move Web game, no vendor/game source or assets. */
import {mkdirSync,writeFileSync}from'node:fs';import{join}from'node:path';
export function writeFilmGame(root){
 mkdirSync(join(root,'data'),{recursive:true});mkdirSync(join(root,'public'),{recursive:true});
 writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({version:1,id:'film-game',title:'Clockwork robot',engine:'web',notes:'NOTES.md',references:[]}));writeFileSync(join(root,'NOTES.md'),'# Clockwork robot\nProcedural CC0 capture fixture.\n');
 writeFileSync(join(root,'data/things.json'),JSON.stringify({robot:{name:'Clockwork robot',look:{code:'makeRobot'},moves:{Wave:{start:'wave',values:'wave',box:{left:.2,top:.1,width:.6,height:.8}},Walk:'walk',Missing:'not-declared'}}}));
 writeFileSync(join(root,'data/values.json'),' { "wave": { "height": {"value":1,"min":0.2,"max":2,"name":"Arm height"} }, "keep": "original bytes" } \n');
 writeFileSync(join(root,'public/index.html'),`<!doctype html><html><meta charset="utf-8"><title>Clockwork robot</title><style>html,body{margin:0;width:100%;height:100%;overflow:hidden;background:#132820}canvas{width:100%;height:100%;display:block}</style><canvas width="1280" height="720"></canvas><script>
 const canvas=document.querySelector('canvas'),c=canvas.getContext('2d');let move='',began=0,height=1;
 fetch('data/values.json').then(r=>r.json()).then(v=>height=v.wave.height.value);
 window.__studio={demo(name){if(!['wave','walk'].includes(name))return{ok:false,reason:'Unknown fixture start'};move=name;began=performance.now();return{ok:true};},start(){}};
 function draw(now){const t=(now-began)/1000;c.fillStyle='#132820';c.fillRect(0,0,1280,720);c.strokeStyle='#244638';c.lineWidth=2;for(let x=0;x<1280;x+=64){c.beginPath();c.moveTo(x,0);c.lineTo(x,720);c.stroke();}for(let y=0;y<720;y+=64){c.beginPath();c.moveTo(0,y);c.lineTo(1280,y);c.stroke();}
 c.save();c.translate(640+(move==='walk'?Math.sin(t*2)*100:0),390);c.fillStyle='#51cdb1';c.fillRect(-65,-90,130,160);c.fillStyle='#f2bf40';c.fillRect(-56,-190,112,100);c.fillStyle='#152e31';c.fillRect(-35,-165,16,20);c.fillRect(20,-165,16,20);c.fillStyle='#ed7049';c.fillRect(-50,70,38,115);c.fillRect(15,70,38,115);c.fillStyle='#4a78d2';c.save();c.translate(55,-70);c.rotate(move==='wave'?Math.sin(t*4)*height-.8:0);c.fillRect(0,-15,145,35);c.restore();c.restore();requestAnimationFrame(draw);}requestAnimationFrame(draw);
 </script></html>`);
}
