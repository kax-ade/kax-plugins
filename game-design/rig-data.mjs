/** Clean implementation of the documented assembled-picture rig data contract. No executable code from game files is evaluated. */
const rec = x => x !== null && typeof x === 'object' && !Array.isArray(x);
const fail = why => { throw new Error(`Unsupported 2D rig: ${why}.`); };
const ident = x => typeof x === 'string' && /^[A-Za-z0-9][A-Za-z0-9_-]{0,79}$/.test(x);
const valueId = x => typeof x === 'string' && /^[a-z][a-z0-9_]{0,63}$/.test(x);
const num = (x, min, max) => typeof x === 'number' && Number.isFinite(x) && x >= min && x <= max;
const pair = (x, min, max) => Array.isArray(x) && x.length === 2 && x.every(v => num(v,min,max));
const color = x => x === undefined || typeof x === 'string' && /^#(?:[a-f0-9]{3}|[a-f0-9]{6})$/i.test(x);
export function rigAssetPath(file) {
  if (typeof file !== 'string' || file.length > 512 || /[\\:\0]/.test(file) || file.startsWith('/') || file.split('/').some(p => !p || p === '.' || p === '..') || !/\.(png|jpe?g|webp)$/i.test(file)) fail('use relative PNG, JPEG or static WebP part files');
  return file;
}
export function parseRig(raw) {
  if (!rec(raw) || !rec(raw.parts) || !Array.isArray(raw.pose)) fail('parts and pose are required');
  const parts = Object.entries(raw.parts), pieces = raw.pose;
  if (!parts.length || parts.length > 96 || !pieces.length || pieces.length > 96) fail('use 1–96 parts and pieces');
  for (const [id,p] of parts) {
    if (!ident(id) || !rec(p)) fail('invalid part'); rigAssetPath(p.file);
    if (p.over !== undefined) rigAssetPath(p.over);
    if (p.name !== undefined && (typeof p.name !== 'string' || p.name.length > 160)) fail('invalid part name');
    if (p.region !== undefined && (!Array.isArray(p.region) || p.region.length !== 4 || !p.region.every(v => Number.isInteger(v) && v >= 0 && v <= 16384) || !p.region[2] || !p.region[3])) fail('invalid part region');
    if (!num(p.scale ?? 1,0.0001,1000) || !pair(p.pivot ?? [0.5,0.5],-4,5) || !color(p.tint)) fail('invalid part transform');
  }
  const ids = new Set();
  for (const p of pieces) {
    if (!rec(p) || !ident(p.id) || ids.has(p.id) || !Object.hasOwn(raw.parts,p.part)) fail('piece IDs must be unique and name known parts');
    ids.add(p.id);
    if (p.parent !== undefined && p.parent !== null && !ident(p.parent) || !pair(p.at ?? [0,0],-100000,100000) || !num(p.scale ?? 1,0.0001,1000) || !color(p.tint) || p.hidden !== undefined && typeof p.hidden !== 'boolean') fail('invalid piece transform');
  }
  const byId = new Map(pieces.map(p => [p.id,p]));
  for (const p of pieces) {
    let at = p, depth = 0; const visited = new Set();
    while (at) { if (visited.has(at.id) || ++depth > 16) fail('cyclic or deeper than 16-level hierarchy'); visited.add(at.id); if (at.parent && !byId.has(at.parent)) fail('unknown parent'); at = at.parent ? byId.get(at.parent) : null; }
  }
  if (raw.moves !== undefined && !rec(raw.moves)) fail('moves must be an object');
  const moves = Object.entries(raw.moves ?? {}); if (moves.length > 48) fail('at most 48 moves');
  let keyCount = 0;
  for (const [start,m] of moves) {
    if (!start || start.length > 200 || !rec(m) || !num(m.length,0.001,120) || !rec(m.keys) || m.loop !== undefined && typeof m.loop !== 'boolean') fail('invalid move');
    if (m.values !== undefined && !valueId(m.values)) fail('invalid values group');
    if (m.dials !== undefined && (!m.values || !rec(m.dials) || Object.keys(m.dials).length > 24)) fail('invalid move dials');
    for (const [key,d] of Object.entries(m.dials ?? {})) if (!valueId(key) || !rec(d) || !['time','turn','move','stretch'].includes(d.what) || d.pieces !== undefined && (!Array.isArray(d.pieces) || d.pieces.length > 96 || d.pieces.some(id => !ids.has(id)))) fail('invalid dial');
    if (!Object.keys(m.keys).length || Object.keys(m.keys).length > 96) fail('move needs keyed pieces');
    for (const [id,tracks] of Object.entries(m.keys)) {
      if (!ids.has(id) || !rec(tracks)) fail('unknown keyed piece');
      for (const [track,keys] of Object.entries(tracks)) {
        if (!['turn','move','stretch','show','part'].includes(track) || !Array.isArray(keys) || !keys.length || keys.length > 480) fail('invalid track');
        let last = -1;
        for (const key of keys) {
          if (++keyCount > 8000 || !Array.isArray(key) || key.length !== 2 || !num(key[0],0,m.length) || key[0] <= last) fail('track keys must have unique increasing times within finite budgets');
          last = key[0]; const v = key[1];
          if (!(track === 'turn' ? num(v,-7200,7200) : track === 'move' ? pair(v,-100000,100000) : track === 'stretch' ? pair(v,-1000,1000) : track === 'show' ? typeof v === 'boolean' : typeof v === 'string' && Object.hasOwn(raw.parts,v))) fail('invalid track value');
        }
      }
    }
  }
  return raw;
}
/** Stable interpolation across a loop seam; held tracks select the preceding key. */
function sample(keys,t,length,loop,held,rest) {
  if (!keys?.length) return rest;
  const right = keys.findIndex(k => k[0] > t); let a, b, f;
  if (right > 0) { a = keys[right-1]; b = keys[right]; f = (t-a[0])/(b[0]-a[0]); }
  else if (!loop) return (right === 0 ? keys[0] : keys.at(-1))[1];
  else { a = keys.at(-1); b = keys[0]; const span = length-a[0]+b[0]; f = span > 0 ? (t-a[0]+(right === 0 ? length : 0))/span : 0; }
  if (held) return a[1];
  const mix = (x,y) => x+(y-x)*f;
  return Array.isArray(a[1]) ? a[1].map((x,i) => mix(x,b[1][i])) : mix(a[1],b[1]);
}
function factor(move,values,what,piece) { return Object.entries(move.dials ?? {}).filter(([,d]) => d.what === what && (what === 'time' || !d.pieces || d.pieces.includes(piece))).reduce((v,[key]) => v*(Number.isFinite(values[key]) ? values[key] : 1),1); }
export function rigRate(move,values={}) { return factor(move,values,'time'); }
/** A terminal seek denotes the held one-shot endpoint, or the loop's first pose. */
export function rigFrameSeconds(move,frame) { const seconds=Math.min(move.length,Math.max(0,frame/30));return move.loop===false?seconds:seconds%move.length; }
export function assertRigDials(move,values={}) {
  for(const what of ['time','turn','move','stretch'])for(const piece of Object.keys(move.keys)){
    const n=factor(move,values,what,piece);if(!Number.isFinite(n)||Math.abs(n)>16)fail('combined dial factors exceed the ±16 rendering budget');
  }
}
/** Conservative discs cover every key, interpolation interval, rotation and held-part swap.
 * Part stretch never scales children. Work is bounded by the parsed pieces/keys, not clip duration. */
export function rigEnvelope(rig,dimensions,move,values={}) {
  if(move)assertRigDials(move,values);
  const pieces=new Map(rig.pose.map(p=>[p.id,p])),joints=new Map();
  const check=n=>{if(!Number.isFinite(n)||Math.abs(n)>1e8)fail('posed rig exceeds the rendering coordinate budget');return n;};
  function joint(id){
    if(joints.has(id))return joints.get(id);
    const p=pieces.get(id),k=move?.keys[id],mul=move?factor(move,values,'move',id):1,at=p.at??[0,0],shifts=(k?.move??[[0,[0,0]]]).map(([,v])=>v.map(n=>n*mul));
    let center,radius,scale;
    if(p.parent){const parent=joint(p.parent);center=parent.center;radius=parent.radius+parent.scale*Math.max(...shifts.map(v=>Math.hypot(at[0]+v[0],at[1]+v[1])));scale=parent.scale*(p.scale??1);}
    else{center=at;radius=Math.max(...shifts.map(v=>Math.hypot(...v)));scale=p.scale??1;}
    const result={center,radius:check(radius),scale:check(scale)};joints.set(id,result);return result;
  }
  let x0=Infinity,y0=Infinity,x1=-Infinity,y1=-Infinity;
  for(const p of rig.pose){
    const j=joint(p.id),k=move?.keys[p.id],mul=move?factor(move,values,'stretch',p.id):1,stretches=k?.stretch??[[0,[1,1]]],sx=Math.max(...stretches.map(([,v])=>Math.abs(1+(v[0]-1)*mul))),sy=Math.max(...stretches.map(([,v])=>Math.abs(1+(v[1]-1)*mul)));
    for(const partId of new Set([p.part,...(k?.part??[]).map(([,v])=>v)])){
      const part=rig.parts[partId],size=dimensions[partId],pivot=part.pivot??[0.5,0.5];if(!size||!size.every(n=>Number.isFinite(n)&&n>0))fail('missing part dimensions');
      const dx=Math.max(Math.abs(pivot[0]),Math.abs(1-pivot[0]))*size[0]*sx,dy=Math.max(Math.abs(pivot[1]),Math.abs(1-pivot[1]))*size[1]*sy,radius=check(j.radius+j.scale*(part.scale??1)*Math.hypot(dx,dy));
      x0=Math.min(x0,check(j.center[0]-radius));y0=Math.min(y0,check(j.center[1]-radius));x1=Math.max(x1,check(j.center[0]+radius));y1=Math.max(y1,check(j.center[1]+radius));
    }
  }
  return [x0,y0,Math.max(1,x1-x0),Math.max(1,y1-y0)];
}
export function rigMoment(move,seconds,values={}) {
  const loop = move.loop !== false, t = loop ? ((seconds%move.length)+move.length)%move.length : Math.max(0,Math.min(move.length,seconds));
  const out = new Map();
  for (const [id,k] of Object.entries(move.keys)) {
    const turns = (k.turn ?? []).map(v => v[1]), center = turns.length ? (Math.min(...turns)+Math.max(...turns))/2 : 0;
    const turn = sample(k.turn,t,move.length,loop,false,0), shift = sample(k.move,t,move.length,loop,false,[0,0]), stretch = sample(k.stretch,t,move.length,loop,false,[1,1]);
    out.set(id,{turn:center+(turn-center)*factor(move,values,'turn',id),move:shift.map(v => v*factor(move,values,'move',id)),stretch:stretch.map(v => 1+(v-1)*factor(move,values,'stretch',id)),show:sample(k.show,t,move.length,loop,true,null),part:sample(k.part,t,move.length,loop,true,null)});
  }
  return out;
}
