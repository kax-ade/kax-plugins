import {test} from 'node:test';
import assert from 'node:assert/strict';
import {validateBoards,localizedBoardTitle,previewScore,formatBoardScore} from './runtime-boards.mjs';
const board={id:'score',title:'Default name',titles:{' EN ':'  English  ',ZH:'简体', 'zh-hant':'繁體',ja:'日本語',xx:'Ignored',ko:' '.repeat(5)},order:'desc',max:10000};
const read=(patch={},rest={})=>validateBoards(JSON.stringify({version:1,boards:[{...board,...patch}],...rest}));
test('runtime contract defaults and Unicode names follow language, base, English, default fallbacks',()=>{
 const b=read().boards[0];assert.equal(b.format,'points');assert.equal(b.min,0);assert.equal(b.maxPerSecond,null);assert.equal(localizedBoardTitle(b,'zh-Hant'),'繁體');assert.equal(localizedBoardTitle(b,'zh-SG'),'简体');assert.equal(localizedBoardTitle(b,'es'),'English');assert.deepEqual(Object.keys(b.titles).sort(),['en','ja','zh','zh-Hant']);assert.equal(localizedBoardTitle({...b,titles:{}},'en'),'Default name');
 assert.equal(read({title:'🎮'.repeat(40)}).problem,null);assert.ok(read({title:'🎮'.repeat(41)}).problem);
});
test('invalid declarations identify fields, duplicate boards, ambiguous JSON and bounded inputs',()=>{
 for(const patch of [{id:'-wrong'},{id:'Bad'},{id:'a'.repeat(33)},{title:'  '},{order:'higher'},{format:'seconds'},{min:4,max:4},{max:1.5},{max:Number.MAX_SAFE_INTEGER+1},{maxPerSecond:0},{maxPerSecond:1e9+1}])assert.ok(read(patch).problem,JSON.stringify(patch));
 assert.ok(read({}, {version:2}).problem);assert.ok(read({}, {boards:[]}).problem);assert.ok(read({}, {boards:Array(6).fill(board)}).problem);assert.equal(read({}, {boards:[board,board]}).board,1);
 assert.ok(validateBoards('{"version":1,"version":1,"boards":[]}').problem);assert.ok(validateBoards(' '.repeat(16385)).problem);assert.ok(read({future:{unsafe:9007199254740992}}).problem);
 assert.equal(read({format:'time',min:-10,maxPerSecond:0.5}).problem,null);
});
test('local score contract covers inclusive bounds, rate floor, time slack and malformed scores',()=>{
 const b=read({min:10,max:100,maxPerSecond:20}).boards;
 for(const [score,time,expected] of [[10,0,null],[100,5000,null],[9,5000,'below-min'],[101,5000,'above-max'],[21,0,'too-fast'],[20,0,null],[10.5,5000,'not-integer'],[NaN,1000,'not-integer'],[10,-1,'invalid-elapsed']])assert.equal(previewScore(b,'score',score,time),expected);
 assert.equal(previewScore(b,'missing',10,1000),'unknown-board');
 const timed=read({format:'time',max:100000}).boards;assert.equal(previewScore(timed,'score',6000,1000),null);assert.equal(previewScore(timed,'score',6001,1000),'longer-than-run');assert.equal(formatBoardScore(61234,'time'),'1:01.23');assert.equal(formatBoardScore(1234,'points'),'1,234');
});
