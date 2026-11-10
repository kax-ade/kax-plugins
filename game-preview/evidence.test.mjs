import assert from 'node:assert/strict';
import {test} from 'node:test';
import {JSDOM} from 'jsdom';
import {SpotEvidenceView,spotCoordinate} from './evidence.ts';
const tick=()=>new Promise(done=>setImmediate(done));
const deferred=()=>{let resolve;const promise=new Promise(done=>{resolve=done});return {promise,resolve}};
const receipt=id=>({id,capturedAt:2000,elapsedMs:1000,representation:'original',image:{width:200,height:100,mime:'image/png',sha256:'a'.repeat(64)},source:{kind:'native-game',runId:'run-a',revision:'b'.repeat(64),entry:'index.html'}});
const pixels=(id,extra={})=>({receipt:receipt(id),bytes:Uint8Array.from([137,80,78,71,13,10,26,10]).buffer,...extra});
function setup(t,overrides={}){
  const dom=new JSDOM('<body></body>',{pretendToBeVisual:true});dom.window.URL.createObjectURL=()=>`blob:test-${Math.random()}`;dom.window.URL.revokeObjectURL=()=>{};
  let draft;const calls=[];
  const handlers={
    'evidence.comment':()=>pixels('still-a',{stopped:true}),'evidence.capture':()=>pixels('still-a'),'evidence.retryStop':()=>pixels('still-a',{stopped:true}),
    'evidence.history':p=>({ok:true,value:{recording:p.enabled??false,receipts:[]}}),'evidence.state':()=>({ok:true,value:{draft}}),
    'evidence.begin':p=>{draft={document:{id:'draft-a',kind:p.kind,text:p.text,mark:p.mark,attachments:p.ids.map(receipt)},revision:0,saved:false};return {ok:true,value:{draft}}},
    'evidence.edit':p=>{draft={...draft,document:{...draft.document,text:p.text,mark:p.mark},saved:false};return {ok:true,value:{draft}}},
    'evidence.save':()=>{draft={...draft,revision:draft.revision+1,saved:true};return {ok:true,value:{status:'saved',draft}}},
    'evidence.discard':()=>{draft=undefined;return {ok:true,value:{}}},'evidence.release':()=>({ok:true,value:{}}),
    'evidence.prepare':()=>({ok:true,value:{status:'inserted',sessionId:'chat-a'}}),
    'evidence.list':()=>({ok:true,value:['before','after'].map(id=>({document:{id,kind:'frame',text:`<script>${id}</script>`,attachments:[receipt(id)]},revision:1}))}),
    'evidence.retainSaved':p=>({ok:true,value:[receipt(p.id)]}),'evidence.select':p=>pixels(p.id),...overrides,
  };
  const view=new SpotEvidenceView(dom.window.document.body,{async call(method,params){calls.push({method,params});assert.ok(handlers[method],method);return handlers[method](params)}});view.setAvailable(true,true);
  const get=name=>dom.window.document.querySelector(`[data-spot="${name}"]`),section=name=>dom.window.document.querySelector(`.spot-${name}`);
  const click=async name=>{get(name).click();await tick()};t.after(()=>{view.dispose();dom.window.close()});return {view,dom,get,section,click,calls,handlers};
}
test('coordinates reject letterboxing and normalize scaled/scrolled actual image bounds',()=>{
  assert.deepEqual(spotCoordinate({left:-50,top:100,width:400,height:200},150,150),{x:.5,y:.25});
  assert.equal(spotCoordinate({left:10,top:20,width:400,height:200},9,50),undefined);
  assert.equal(spotCoordinate({left:10,top:20,width:0,height:200},10,50),undefined);
});
test('unconfirmed stop offers retained still and retry; annotation opens only after confirmed stop',async t=>{
  const {click,section,calls}=setup(t,{'evidence.comment':()=>pixels('still-a',{stopped:false,problem:'offline'})});
  await click('comment');assert.equal(section('stop').hidden,false);assert.equal(section('editor').hidden,true);assert.match(section('problem').textContent,/offline/);
  await click('retry');assert.equal(section('stop').hidden,true);assert.equal(section('editor').hidden,false);assert.equal(calls.some(c=>/send|spawn|queue|steer/i.test(c.method)),false);
});
test('point/rectangle marks normalize exact content; prepare calls only unsent host draft action',async t=>{
  const {click,section,dom,get,calls}=setup(t);await click('comment');const image=section('images').querySelector('img'),content=image.parentElement;
  image.getBoundingClientRect=()=>({left:100,top:200,width:400,height:200});const pointer=(type,x,y)=>new dom.window.MouseEvent(type,{bubbles:true,clientX:x,clientY:y});
  content.dispatchEvent(pointer('pointerdown',200,250));content.dispatchEvent(pointer('pointerup',200,250));assert.equal(section('images').querySelector('circle').getAttribute('cx'),'250');
  get('mode').value='rectangle';get('mode').dispatchEvent(new dom.window.Event('change'));content.dispatchEvent(pointer('pointerdown',180,220));content.dispatchEvent(pointer('pointerup',420,360));
  assert.ok(Math.abs(Number(section('images').querySelector('rect').getAttribute('width'))-600)<1e-9);get('text').value='<script>fix this</script>';get('text').dispatchEvent(new dom.window.Event('input'));
  await click('prepare');assert.match(section('status').textContent,/Unsent draft prepared in chat-a/);assert.equal(calls.find(c=>c.method==='evidence.begin').params.mark.kind,'rectangle');
  assert.equal(section('editor').querySelector('script'),null);assert.equal(calls.some(c=>/send|spawn|queue|steer/i.test(c.method)),false);
});
test('Saved waits for durable save result; newer typing remains unsaved',async t=>{
  const pending=deferred(),{click,get,section,dom,handlers}=setup(t);await click('comment');const save=handlers['evidence.save'];handlers['evidence.save']=async()=>{await pending.promise;return save()};
  get('text').value='first';get('text').dispatchEvent(new dom.window.Event('input'));await click('save-comment');assert.equal(section('saved').textContent,'Unsaved');assert.equal(get('save-comment').disabled,true);
  get('text').value='newer';get('text').dispatchEvent(new dom.window.Event('input'));pending.resolve();await tick();assert.equal(section('saved').textContent,'Newer edits are unsaved');
  await click('save-comment');assert.equal(section('saved').textContent,'Saved');
});
test('Escape keeps unsaved edits until explicit Save/Discard/Keep editing',async t=>{
  const {click,get,section,dom,calls}=setup(t);await click('comment');get('text').value='keep me';get('text').dispatchEvent(new dom.window.Event('input'));
  section('editor').dispatchEvent(new dom.window.KeyboardEvent('keydown',{key:'Escape',bubbles:true}));assert.equal(section('close-review').hidden,false);assert.equal(calls.some(c=>c.method==='evidence.discard'),false);
  await click('close-keep');assert.equal(get('text').value,'keep me');await click('close');await click('close-discard');assert.equal(section('editor').hidden,true);assert.equal(calls.filter(c=>c.method==='evidence.discard').length,1);
});
test('comparison requires actual retained Before and After; labels do not invent missing side',async t=>{
  const {click,section,calls,get}=setup(t);await click('shelf');assert.equal(section('shelf').querySelector('script'),null);
  const rows=section('shelf').querySelectorAll('li');Array.from(rows[1].querySelectorAll('button')).find(b=>b.textContent==='Use as After').click();await tick();assert.match(section('status').textContent,/After selected/);assert.equal(get('prepare').disabled,true);
  Array.from(rows[0].querySelectorAll('button')).find(b=>b.textContent==='Use as Before').click();await tick();assert.equal(section('images').querySelectorAll('img').length,2);assert.match(section('images').querySelector('figcaption').textContent,/^Before/);
  await click('save-comparison');assert.deepEqual(calls.find(c=>c.method==='evidence.begin').params.ids,['before','after']);
});
test('save-frame shows unmarked pixels without paused-game claim',async t=>{
  const {click,section,get}=setup(t);await click('frame');assert.equal(section('editor').hidden,false);assert.equal(section('mark-tools').hidden,true);assert.equal(get('prepare').hidden,true);
  await click('save-frame');assert.equal(section('saved').textContent,'Saved');
});
test('access loss refuses delayed captures before allocating their object URLs',async t=>{
  const pending=deferred(),s=setup(t,{'evidence.comment':()=>pending.promise});let created=0;
  s.dom.window.URL.createObjectURL=()=>{created++;return 'blob:late'};
  await s.click('comment');s.view.setAvailable(false,false);pending.resolve(pixels('late',{stopped:true}));await tick();
  assert.equal(created,0);assert.equal(s.section('editor').hidden,true);assert.equal(s.section('images').children.length,0);
});
test('button states recompute after edits and stop retry',async t=>{
  const s=setup(t,{'evidence.comment':()=>pixels('uncertain',{stopped:false}), 'evidence.retryStop':()=>pixels('uncertain',{stopped:true})});
  await s.click('comment');assert.equal(s.get('prepare').disabled,true);await s.click('retry');assert.equal(s.get('prepare').disabled,false);
  s.get('text').value='draft';s.get('text').dispatchEvent(new s.dom.window.Event('input'));assert.equal(s.get('save-frame').disabled,true);
  s.get('text').value='';s.get('text').dispatchEvent(new s.dom.window.Event('input'));assert.equal(s.get('save-frame').disabled,false);
});
test('reset releases retained captures and clears the evidence context',async t=>{
  const s=setup(t);await s.click('comment');s.view.reset();assert.equal(s.section('editor').hidden,true);assert.equal(s.calls.some(c=>c.method==='evidence.release'&&c.params.id==='still-a'),true);
});
for(const action of ['shelf','outbox'])test(`late ${action} replies cannot reopen evidence after access loss`,async t=>{
    const pending=deferred(),method=action==='shelf'?'evidence.list':'evidence.outbox',s=setup(t,{[method]:()=>pending.promise});
    await s.click(action);s.view.setAvailable(false,false);
    pending.resolve({ok:true,value:action==='shelf'?[{document:{id:'saved',kind:'frame',text:'private saved text',attachments:[receipt('saved')]},revision:1}]:[{id:'operation',status:'pending',sessionId:'chat',text:'private draft text'}]});await tick();
    assert.equal(s.section(action).hidden,true);assert.equal(s.section(action).querySelectorAll('li').length,0);
});
test('revocation clears retained shelf and outbox text from the DOM',async t=>{
  const s=setup(t,{'evidence.outbox':()=>({ok:true,value:[{id:'operation',status:'pending',sessionId:'chat',text:'private draft text'}]})});
  await s.click('shelf');await s.click('outbox');assert.ok(s.section('shelf').querySelector('li'));assert.equal(s.section('outbox').querySelector('textarea').value,'private draft text');
  s.view.setAvailable(false,false);assert.equal(s.section('shelf').querySelectorAll('li').length,0);assert.equal(s.section('outbox').querySelectorAll('li').length,0);
});
test('successful discard clears local annotation even when host release fails',async t=>{
  const s=setup(t,{'evidence.release':()=>{throw new Error('access lost')}});await s.click('comment');
  s.get('text').value='discard this';s.get('text').dispatchEvent(new s.dom.window.Event('input'));await s.click('close');await s.click('close-discard');
  assert.equal(s.calls.filter(call=>call.method==='evidence.discard').length,1);assert.equal(s.section('editor').hidden,true);assert.equal(s.get('text').value,'');assert.equal(s.section('images').children.length,0);
});
test('discarding an uncertain still preserves retry and prevents switching saved selection',async t=>{
  const s=setup(t,{'evidence.comment':()=>pixels('uncertain',{stopped:false})});
  await s.click('comment');await s.click('shelf');
  s.section('shelf').querySelector('button').click();await tick();
  assert.equal(s.calls.some(call=>call.method==='evidence.reopen'),false);assert.equal(s.section('stop').hidden,false);
  await s.click('discard-still');assert.equal(s.section('stop').hidden,false);assert.equal(s.get('save-still').disabled,true);
  await s.click('retry');assert.equal(s.section('stop').hidden,true);assert.equal(s.section('editor').hidden,false);
});
test('access loss during history read cannot republish a captured annotation',async t=>{
  const pending=deferred(),s=setup(t,{'evidence.history':()=>pending.promise});
  await s.click('comment');s.view.setAvailable(false,false);pending.resolve({ok:true,value:{receipts:[]}});await tick();
  assert.equal(s.section('images').children.length,0);assert.equal(s.section('editor').hidden,true);assert.equal(s.section('saved').textContent,'Unsaved');
});
test('clearing a saved mark sends replacement semantics to the host',async t=>{
  const s=setup(t);await s.click('comment');
  s.section('images').querySelector('.spot-image-content').dispatchEvent(new s.dom.window.KeyboardEvent('keydown',{key:'ArrowRight',bubbles:true}));
  await s.click('save-comment');await s.click('clear-mark');await s.click('save-comment');
  assert.equal(s.calls.filter(call=>call.method==='evidence.edit').at(-1).params.mark,undefined);assert.equal(s.section('saved').textContent,'Saved');
});
test('a hung revoked action cannot block or unlock the replacement context',async t=>{
  const old=deferred(),next=deferred(),s=setup(t,{'evidence.comment':()=>old.promise});
  await s.click('comment');s.view.setAvailable(false,false);s.view.setAvailable(true,true);
  s.handlers['evidence.comment']=()=>next.promise;await s.click('comment');
  assert.equal(s.calls.filter(call=>call.method==='evidence.comment').length,2);
  old.resolve(pixels('old',{stopped:true}));await tick();assert.equal(s.get('comment').disabled,true);
  next.resolve(pixels('next',{stopped:true}));await tick();assert.equal(s.section('editor').hidden,false);
});
for(const fail of [false,true])test(`replacement capture ${fail?'failure':'cancel'} clears released annotation`,async t=>{
  const s=setup(t);await s.click('comment');await s.click('save-comment');
  s.handlers['evidence.comment']=()=>{if(fail)throw new Error('capture failed');return {ok:true,value:{cancelled:true}}};await s.click('comment');
  assert.equal(s.section('editor').hidden,true);assert.equal(s.section('images').children.length,0);assert.equal(s.get('prepare').disabled,true);
});
test('closing an annotation leaves loaded shelf actions usable',async t=>{
  const s=setup(t);await s.click('comment');await s.click('save-comment');await s.click('shelf');await s.click('close');
  const before=s.calls.filter(call=>call.method==='evidence.retainSaved').length;
  Array.from(s.section('shelf').querySelectorAll('button')).find(button=>button.textContent==='Use as Before').click();await tick();
  assert.equal(s.calls.filter(call=>call.method==='evidence.retainSaved').length,before+1);assert.equal(s.section('editor').hidden,false);
});
test('a stale recording refresh cannot overwrite a newer off/on choice',async t=>{
  const s=setup(t),pending=deferred();s.get('record').checked=true;s.handlers['evidence.history']=p=>'enabled'in p?{ok:true,value:{recording:p.enabled}}:pending.promise;
  const refresh=s.view.refresh();
  for(const enabled of [false,true]){s.get('record').checked=enabled;s.get('record').dispatchEvent(new s.dom.window.Event('change'));await tick()}
  pending.resolve({ok:true,value:{recording:false}});await refresh;assert.equal(s.get('record').checked,true);
});
test('close-save preserves a frame-only document kind',async t=>{
  const s=setup(t);await s.click('frame');await s.click('close');await s.click('close-save');
  assert.equal(s.calls.find(call=>call.method==='evidence.begin').params.kind,'frame');assert.equal(s.section('editor').hidden,true);
});
test('failed close-save cannot make a later still save release the current selection',async t=>{
  const s=setup(t);await s.click('comment');const save=s.handlers['evidence.save'];s.handlers['evidence.save']=()=>{throw new Error('disk full')};
  await s.click('close');await s.click('close-save');await s.click('close-discard');s.handlers['evidence.save']=save;
  s.handlers['evidence.comment']=()=>pixels('uncertain',{stopped:false});await s.click('comment');await s.click('save-still');
  assert.equal(s.get('save-still').disabled,false);assert.equal(s.calls.filter(call=>call.method==='evidence.release'&&call.params.id==='uncertain').length,0);
});
test('stopped game invalidates a positive pending recording reply',async t=>{
  const s=setup(t),pending=deferred();s.get('record').checked=true;s.handlers['evidence.history']=()=>pending.promise;
  const refresh=s.view.refresh();s.view.setAvailable(true,false);pending.resolve({ok:true,value:{recording:true}});await refresh;
  assert.equal(s.get('record').checked,false);
});
test('opening saved evidence removes the previous capture history slider',async t=>{
  const s=setup(t,{'evidence.history':()=>({ok:true,value:{recording:false,receipts:[receipt('history')]}}),
    'evidence.reopen':()=>({ok:true,value:{opened:true,draft:{document:{id:'saved',kind:'frame',text:'',attachments:[receipt('saved')]},revision:1,saved:true}}})});
  await s.click('comment');assert.equal(s.section('history').hidden,false);await s.click('save-comment');await s.click('shelf');
  s.section('shelf').querySelector('button').click();await tick();assert.equal(s.section('history').hidden,true);
});
test('a failed previous history release leaves the new selection rendered with a valid URL',async t=>{
  const s=setup(t,{'evidence.history':()=>({ok:true,value:{recording:false,receipts:[receipt('history-one'),receipt('history-two')]}}),
    'evidence.release':p=>{if(p.id==='history-one')throw new Error('release failed');return {ok:true,value:{}}}});let created=0;
  s.dom.window.URL.createObjectURL=()=>`blob:frame-${++created}`;await s.click('comment');
  for(const index of [0,1]){s.get('scrub').value=String(index);s.get('scrub').dispatchEvent(new s.dom.window.Event('change'));await tick()}
  assert.equal(s.section('images').querySelector('img').src,'blob:frame-3');assert.match(s.section('problem').textContent,/release failed/);
});
test('historical comments retain a labelled sampled film sheet while frame and comparison actions stay distinct',async t=>{
  const historical={...receipt('old-a'),representation:'history-thumbnail',gameClock:{timeMs:500}};
  const sheet={...receipt('sheet-a'),representation:'film-sheet',film:{basis:'game-reported',pickedId:'old-a',frames:[{id:'old-a',offsetMs:0}]}};
  const s=setup(t,{
    'evidence.history':()=>({ok:true,value:{recording:false,receipts:[historical]}}),
    'evidence.select':p=>({...pixels(p.id),receipt:historical}),
    'evidence.film':()=>({...pixels('sheet-a'),receipt:sheet}),
  });
  await s.click('comment');s.get('scrub').value='0';s.get('scrub').dispatchEvent(new s.dom.window.Event('change'));await tick();
  assert.equal(s.section('images').querySelectorAll('img').length,2);assert.match(s.section('history-label').textContent,/0.50 s game-reported.*replay unavailable/);
  assert.match(s.section('images').querySelector('.spot-film-sheet').textContent,/1 retained frames.*game-reported/);
  assert.equal(s.get('save-comparison').disabled,true);assert.equal(s.section('mark-tools').hidden,false);
  await s.click('save-comment');assert.deepEqual(s.calls.find(c=>c.method==='evidence.begin').params.ids,['old-a','sheet-a']);
  await s.click('save-frame');const begins=s.calls.filter(c=>c.method==='evidence.begin');
  assert.equal(begins.at(-1).params.kind,'frame');assert.deepEqual(begins.at(-1).params.ids,['old-a']);
});
test('a failed sampled film sheet leaves the selected historical frame usable',async t=>{
  const historical={...receipt('old-a'),representation:'history-thumbnail'};
  const s=setup(t,{
    'evidence.history':()=>({ok:true,value:{recording:false,receipts:[historical]}}),
    'evidence.select':()=>({...pixels('old-a'),receipt:historical}),
    'evidence.film':()=>({ok:false,error:{message:'Sheet encoding failed'}}),
  });
  await s.click('comment');s.get('scrub').value='0';s.get('scrub').dispatchEvent(new s.dom.window.Event('change'));await tick();
  assert.match(s.section('problem').textContent,/Sheet encoding failed/);assert.match(s.section('images').querySelector('figcaption').textContent,/history-thumbnail/);
  assert.equal(s.section('images').querySelectorAll('img').length,1);assert.equal(s.get('save-comment').disabled,false);
});
