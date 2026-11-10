import {test} from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,writeFileSync,readFileSync,mkdirSync,rmSync,symlinkSync,linkSync,existsSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {RuntimeBoardStore} from './runtime-board-store.mjs';
import {handlers} from './service.mjs';
const text=JSON.stringify({version:1,boards:[{id:'score',title:'Points',titles:{en:'Points',ja:'得点'},order:'desc',max:1000}],future:{keep:true}},null,2)+'\n';
function fixture(t){const root=mkdtempSync(join(tmpdir(),'cadre-runtime-board-'));t.after(()=>rmSync(root,{force:true,recursive:true}));writeFileSync(join(root,'.cadre-game.json'),JSON.stringify({version:1,id:'game',title:'Game',engine:'web',notes:'NOTES.md',references:[],design:{version:1,leaderboards:[{id:'plan',names:{en:'Unchanged plan'},order:'higher',aggregation:'total',min:0,max:2}]}}));return {root,store:new RuntimeBoardStore(root)};}
const params=(s,path='gear-zero-leaderboards.json',body=text)=>({path,text:body,expectedGameId:s.gameId,expectedFiles:s.files.map(({path,version})=>({path,version}))});
test('explicit saves retain raw unknown data, keep design plans unchanged and root/public precedence visible',t=>{
 const {root,store}=fixture(t),manifest=readFileSync(join(root,'.cadre-game.json'),'utf8'),before=store.boardsRead();assert.equal(before.activePath,null);assert.throws(()=>store.boardsSave(params(before),false),/read-only/);assert.equal(existsSync(join(root,'gear-zero-leaderboards.json')),false);
 const publicSaved=store.boardsSave(params(before,'public/gear-zero-leaderboards.json'),true);assert.equal(publicSaved.activePath,'public/gear-zero-leaderboards.json');assert.equal(readFileSync(join(root,'public/gear-zero-leaderboards.json'),'utf8'),text);
 const rootSaved=store.boardsSave(params(publicSaved),true);assert.equal(rootSaved.activePath,'gear-zero-leaderboards.json');assert.equal(rootSaved.files.filter(file=>file.text).length,2);assert.equal(readFileSync(join(root,'.cadre-game.json'),'utf8'),manifest);
});
test('concurrent changes to either path and changed game identity refuse without overwriting',t=>{
 const {root,store}=fixture(t),before=store.boardsRead();mkdirSync(join(root,'public'));writeFileSync(join(root,'public/gear-zero-leaderboards.json'),text);assert.throws(()=>store.boardsSave(params(before),true),/changed/);assert.equal(existsSync(join(root,'gear-zero-leaderboards.json')),false);
 const current=store.boardsRead();writeFileSync(join(root,'gear-zero-leaderboards.json'),text);assert.throws(()=>store.boardsSave(params(current,'public/gear-zero-leaderboards.json'),true),/changed/);
 const latest=store.boardsRead(),manifest=JSON.parse(readFileSync(join(root,'.cadre-game.json'),'utf8'));manifest.id='another';writeFileSync(join(root,'.cadre-game.json'),JSON.stringify(manifest));assert.throws(()=>store.boardsSave(params(latest),true),/identity/);assert.equal(readFileSync(join(root,'gear-zero-leaderboards.json'),'utf8'),text);
});
test('invalid and oversized files stay readable for repair but cannot be saved; unsafe paths and links refuse',t=>{
 const {root,store}=fixture(t);writeFileSync(join(root,'gear-zero-leaderboards.json'),'not JSON');const before=store.boardsRead();assert.equal(before.files[0].text,'not JSON');for(const body of ['not JSON',' '.repeat(16385)])assert.throws(()=>store.boardsSave(params(before,undefined,body),true));assert.equal(readFileSync(join(root,'gear-zero-leaderboards.json'),'utf8'),'not JSON');assert.throws(()=>store.boardsSave(params(before,'../elsewhere'),true),/supported/);assert.throws(()=>store.boardsRead({game:'../'}),/relative/);
 const valid=store.boardsSave(params(before),true);linkSync(join(root,'gear-zero-leaderboards.json'),join(root,'alias'));assert.throws(()=>store.boardsSave(params(valid),true),/Hardlinked/);rmSync(join(root,'gear-zero-leaderboards.json'));symlinkSync(join(root,'alias'),join(root,'gear-zero-leaderboards.json'));assert.throws(()=>store.boardsRead(),/Linked/);assert.equal(readFileSync(join(root,'alias'),'utf8'),text);
});
test('service authority uses trusted workspace and write bit for board methods',t=>{
 const {root,store}=fixture(t),h=handlers(),before=h['boards.read']({workspace:root,can_write:false,body:{params:{}}})[0];assert.equal(before.gameId,'game');assert.throws(()=>h['boards.save']({workspace:root,can_write:false,body:{params:{...params(before),can_write:true,workspace:'/tmp'}}}),/read-only/);h['boards.save']({workspace:root,can_write:true,body:{params:params(store.boardsRead())}});assert.equal(readFileSync(join(root,'gear-zero-leaderboards.json'),'utf8'),text);
});
test('identity and both paths are rechecked after staging immediately before replacement',t=>{
 for(const kind of ['precedence','identity']){
  const {root,store}=fixture(t),before=store.boardsRead(),check=store.check.bind(store);
  store.check=(...args)=>{check(...args);if(kind==='precedence')writeFileSync(join(root,'gear-zero-leaderboards.json'),text);else{const path=join(root,'.cadre-game.json'),manifest=JSON.parse(readFileSync(path,'utf8'));manifest.id='replacement';writeFileSync(path,JSON.stringify(manifest));}};
  assert.throws(()=>store.boardsSave(params(before,'public/gear-zero-leaderboards.json'),true),/changed/);assert.equal(existsSync(join(root,'public/gear-zero-leaderboards.json')),false);
 }
});
