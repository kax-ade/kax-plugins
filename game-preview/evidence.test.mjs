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
test('historical comment includes a labelled sheet while unmarked frame and comparison actions stay distinct',async t=>{
  const historical={...receipt('old-a'),representation:'history-thumbnail',gameClock:{timeMs:500}};
  const sheet={...receipt('sheet-a'),representation:'film-sheet',film:{basis:'game-reported',pickedId:'old-a',frames:[{id:'old-a',offsetMs:0}]}};
  const {click,get,section,dom,calls}=setup(t,{
    'evidence.history':()=>({ok:true,value:{recording:false,receipts:[historical]}}),
    'evidence.select':p=>({...pixels(p.id),receipt:historical}),
    'evidence.film':()=>({...pixels('sheet-a'),receipt:sheet}),
  });
  await click('comment');get('scrub').value='0';get('scrub').dispatchEvent(new dom.window.Event('change'));await tick();
  assert.equal(section('images').querySelectorAll('img').length,2);assert.match(section('history-label').textContent,/0.50 s game-reported.*replay unavailable/);
  assert.match(section('images').querySelector('.spot-film-sheet').textContent,/1 retained frames.*game-reported/);
  assert.equal(get('save-comparison').disabled,true);assert.equal(section('mark-tools').hidden,false);
  await click('save-comment');assert.deepEqual(calls.find(c=>c.method==='evidence.begin').params.ids,['old-a','sheet-a']);
  assert.equal(calls.find(c=>c.method==='evidence.begin').params.kind,'comment');
  await click('save-frame');const begins=calls.filter(c=>c.method==='evidence.begin');
  assert.equal(begins.at(-1).params.kind,'frame');assert.deepEqual(begins.at(-1).params.ids,['old-a']);
});
test('a failed sheet keeps the newly selected frame visible and usable',async t=>{
  const historical={...receipt('old-a'),representation:'history-thumbnail'};
  const {click,get,section,dom}=setup(t,{
    'evidence.history':()=>({ok:true,value:{recording:false,receipts:[historical]}}),
    'evidence.select':()=>({...pixels('old-a'),receipt:historical}),
    'evidence.film':()=>({ok:false,error:{message:'Sheet encoding failed'}}),
  });
  await click('comment');get('scrub').value='0';get('scrub').dispatchEvent(new dom.window.Event('change'));await tick();
  assert.match(section('problem').textContent,/Sheet encoding failed/);assert.match(section('images').querySelector('figcaption').textContent,/history-thumbnail/);
  assert.equal(section('images').querySelectorAll('img').length,1);assert.equal(get('save-comment').disabled,false);
});
test('late captured pixels never allocate a URL or reopen an invalidated editor',async t=>{
  const pending=deferred(),{view,click,dom,section}=setup(t,{'evidence.comment':()=>pending.promise});let created=0;
  dom.window.URL.createObjectURL=()=>{created++;return 'blob:late'};
  await click('comment');view.setAvailable(false,false);pending.resolve(pixels('late',{stopped:true}));await tick();
  assert.equal(created,0);assert.equal(section('editor').hidden,true);assert.equal(section('images').querySelectorAll('img').length,0);
});
test('late sampling refresh never replaces the new authorization status',async t=>{
  const pending=deferred(),{view,get,section}=setup(t,{'evidence.history':()=>pending.promise});
  get('record').checked=true;const refresh=view.refresh();view.setAvailable(false,false,'New workspace is unavailable');
  pending.resolve({ok:true,value:{recording:true}});await refresh;
  assert.equal(section('status').textContent,'New workspace is unavailable');assert.equal(get('record').checked,false);
});
test('Close then Save preserves the frame kind',async t=>{
  const {click,calls}=setup(t);await click('frame');await click('close');await click('close-save');
  assert.equal(calls.find(c=>c.method==='evidence.begin').params.kind,'frame');
});
test('opening unrelated saved evidence clears the current stop warning and enables historical preparation',async t=>{
  const draft={document:{id:'saved',kind:'comment',text:'historical',attachments:[receipt('saved-frame')]},revision:1,saved:true};
  const {click,section,get}=setup(t,{'evidence.comment':()=>pixels('still-a',{stopped:false}),'evidence.reopen':()=>({ok:true,value:{opened:true,draft}})});
  await click('comment');assert.equal(section('stop').hidden,false);await click('shelf');
  section('shelf').querySelector('button').click();await tick();
  assert.equal(section('stop').hidden,true);assert.equal(section('editor').hidden,false);assert.equal(get('prepare').disabled,false);
});
test('typing away and back during save agrees with the actual stored document',async t=>{
  const state=deferred(),saving=deferred(),{click,get,section,dom,handlers}=setup(t);await click('comment');
  const input=value=>{get('text').value=value;get('text').dispatchEvent(new dom.window.Event('input'))};
  const originalSave=handlers['evidence.save'];let saved;
  handlers['evidence.state']=()=>state.promise;handlers['evidence.save']=async()=>{await saving.promise;saved=originalSave();return saved};
  input('A');await click('save-comment');input('B');state.resolve({ok:true,value:{}});await tick();input('A');saving.resolve();await tick();
  assert.equal(saved.value.draft.document.text,'A');assert.equal(get('text').value,'A');assert.equal(section('saved').textContent,'Saved');
});
test('saved comparisons clear a current capture stop warning',async t=>{
  const {click,section,get}=setup(t,{'evidence.comment':()=>pixels('still-a',{stopped:false})});
  await click('comment');await click('shelf');const rows=section('shelf').querySelectorAll('li');
  for(const [row,label] of [[rows[0],'Use as Before'],[rows[1],'Use as After']]){Array.from(row.querySelectorAll('button')).find(b=>b.textContent===label).click();await tick()}
  assert.equal(section('stop').hidden,true);assert.equal(section('editor').hidden,false);assert.equal(get('prepare').disabled,false);
});
test('failed or cancelled replacement captures clear the released editor selection',async t=>{
  for(const cancel of [false,true]){
    const {click,section,get,handlers}=setup(t);await click('comment');await click('save-comment');
    handlers['evidence.comment']=()=>cancel?{ok:true,value:{cancelled:true}}:Promise.reject(new Error('Replacement failed'));
    await click('comment');assert.equal(section('editor').hidden,true);assert.equal(section('images').querySelectorAll('img').length,0);assert.equal(get('prepare').disabled,true);
    if(!cancel)assert.match(section('problem').textContent,/Replacement failed/);
  }
});
test('failed historical selection preserves the previously retained frame and sheet',async t=>{
  const historical=['old-a','old-b'].map(id=>({...receipt(id),representation:'history-thumbnail'}));
  const sheet={...receipt('sheet-a'),representation:'film-sheet',film:{basis:'host-elapsed',pickedId:'old-a',frames:[{id:'old-a',offsetMs:0}]}};
  const {click,get,section,dom,calls}=setup(t,{
    'evidence.history':()=>({ok:true,value:{recording:false,receipts:historical}}),
    'evidence.select':p=>p.id==='old-b'?{ok:false,error:{message:'Frame expired'}}:{...pixels('old-a'),receipt:historical[0]},
    'evidence.film':()=>({...pixels('sheet-a'),receipt:sheet}),
  });
  await click('comment');get('scrub').value='0';get('scrub').dispatchEvent(new dom.window.Event('change'));await tick();
  const prior=Array.from(section('images').querySelectorAll('img')).map(image=>image.src);
  get('scrub').value='1';get('scrub').dispatchEvent(new dom.window.Event('change'));await tick();
  assert.match(section('problem').textContent,/Frame expired/);assert.deepEqual(Array.from(section('images').querySelectorAll('img')).map(image=>image.src),prior);
  assert.equal(calls.filter(call=>call.method==='evidence.release').length,0);
  await click('save-comment');assert.deepEqual(calls.find(call=>call.method==='evidence.begin').params.ids,['old-a','sheet-a']);
});
test('reopening a frame preserves frame controls and Close Save kind',async t=>{
  const draft={document:{id:'saved',kind:'frame',text:'',attachments:[receipt('saved-frame')]},revision:1,saved:true};
  const {click,section,get,dom,calls}=setup(t,{'evidence.reopen':()=>({ok:true,value:{opened:true,draft}})});
  await click('shelf');section('shelf').querySelector('button').click();await tick();
  assert.equal(get('prepare').hidden,true);assert.equal(section('mark-tools').hidden,true);
  get('text').dispatchEvent(new dom.window.Event('input'));await click('close');await click('close-save');
  assert.equal(calls.find(call=>call.method==='evidence.begin').params.kind,'frame');
});
test('failed shelf image loading preserves the displayed saved selection',async t=>{
  const opened={document:{id:'other',kind:'comment',text:'other text',attachments:[receipt('other-a'),{...receipt('sheet-other'),representation:'film-sheet'}]},revision:1,saved:true};
  const {click,section,get,calls}=setup(t,{
    'evidence.reopen':()=>({ok:true,value:{opened:true,draft:opened}}),
    'evidence.select':p=>p.id==='sheet-other'?{ok:false,error:{message:'Saved sheet unavailable'}}:pixels(p.id),
  });
  await click('comment');await click('save-comment');const prior=section('images').querySelector('img').src;
  await click('shelf');section('shelf').querySelector('button').click();await tick();
  assert.match(section('problem').textContent,/Saved sheet unavailable/);assert.equal(section('images').querySelector('img').src,prior);assert.equal(get('text').value,'');
  assert.deepEqual(calls.filter(call=>call.method==='evidence.release').map(call=>call.params.id),['other-a']);
});
test('failed Close Save never arms a later ordinary Save to close the editor',async t=>{
  const {click,get,section,dom,handlers}=setup(t);await click('comment');get('text').value='keep editing';get('text').dispatchEvent(new dom.window.Event('input'));
  const original=handlers['evidence.save'];handlers['evidence.save']=()=>{throw new Error('Disk unavailable')};
  await click('close');await click('close-save');assert.match(section('problem').textContent,/Disk unavailable/);
  await click('close-keep');handlers['evidence.save']=original;await click('save-comment');
  assert.equal(section('saved').textContent,'Saved');assert.equal(section('editor').hidden,false);
});
test('opening saved evidence hides the previous sampled history slider',async t=>{
  const historical={...receipt('old-a'),representation:'history-thumbnail'};
  const draft={document:{id:'saved',kind:'comment',text:'',attachments:[receipt('saved-frame')]},revision:1,saved:true};
  const {click,section}=setup(t,{'evidence.history':()=>({ok:true,value:{recording:false,receipts:[historical]}}),'evidence.reopen':()=>({ok:true,value:{opened:true,draft}})});
  await click('comment');assert.equal(section('history').hidden,false);await click('save-comment');await click('shelf');section('shelf').querySelector('button').click();await tick();
  assert.equal(section('history').hidden,true);
});
test('partial shelf failure revokes new URLs even when host release rejects',async t=>{
  const opened={document:{id:'other',kind:'comment',text:'',attachments:[receipt('other-a'),{...receipt('sheet-other'),representation:'film-sheet'}]},revision:1,saved:true};
  const revoked=[];let created=0;
  const {click,section,dom}=setup(t,{
    'evidence.reopen':()=>({ok:true,value:{opened:true,draft:opened}}),
    'evidence.select':p=>p.id==='sheet-other'?{ok:false,error:{message:'Saved sheet unavailable'}}:pixels(p.id),
    'evidence.release':()=>{throw new Error('Host release unavailable')},
  });
  dom.window.URL.createObjectURL=()=>`blob:cleanup-${created++}`;dom.window.URL.revokeObjectURL=url=>revoked.push(url);
  await click('comment');await click('save-comment');await click('shelf');section('shelf').querySelector('button').click();await tick();
  assert.match(section('problem').textContent,/Saved sheet unavailable/);assert.deepEqual(revoked,['blob:cleanup-1']);
  assert.equal(section('images').querySelector('img').src,'blob:cleanup-0');
});
