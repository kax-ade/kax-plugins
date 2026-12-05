import test from 'node:test';
import assert from 'node:assert/strict';
import {runProgram,DEFAULT_PROGRAM,touchKeys} from './program.mjs';
function harness(starts=['intro','boss','win','lose','extra']){
 let now=0;const events=[];
 return {events,port:{now:()=>now,alive(){},wait:async ms=>{assert(ms>=0);now+=ms;},starts:async()=>starts,keys:async()=>['KeyZ'],begin:async(start,seed)=>{events.push({kind:'begin',at:now,start,seed});return {accepted:true,appliedSeed:seed};},mark:async p=>events.push({event:'phase',...p}),input:async action=>{events.push({event:'input',at:now,...action});if(action.kind==='key')now+=action.holdMs;},sample:async s=>events.push({kind:'sample',at:now,...s}),capture:async index=>events.push({kind:'capture',at:now,index})}};
}
test('full program leaves opening untouched, dispatches four named starts and seeded long play, captures live frames',async()=>{
 const {port,events}=harness();const result=await runProgram(port);
 const phases=events.filter(e=>e.event==='phase');assert.deepEqual(phases.map(p=>p.kind),['opening','play','start','start','start','start','long']);
 assert(events.filter(e=>e.event==='input').every(e=>e.at>=15000));
 assert.deepEqual(events.filter(e=>e.kind==='begin').map(e=>[e.start,e.seed]),[[null,7],['intro',7],['boss',7],['win',7],['lose',7],['intro',7]]);
 assert.equal(result.longPlayMs,90000);assert.equal(result.growthEligible,true);assert.deepEqual(result.inputKeys,['KeyZ']);
 assert(events.some(e=>e.kind==='sample'&&e.phase==='long'&&e.phaseMs>=90000));
 assert(events.filter(e=>e.kind==='capture').length>30);
});
test('same seed repeats actual actions; different seed changes dispatch; short programs cannot claim growth',async()=>{
 const options={...DEFAULT_PROGRAM,openingMs:1000,playMs:2000,startMs:1000,longMs:1000,settleMs:0};
 const play=async seed=>{const h=harness(['boss']);const result=await runProgram(h.port,{...options,seed});return{result,actions:h.events.filter(e=>e.event==='input')};};
 const first=await play(42),second=await play(42),third=await play(43);
 assert.deepEqual(first.actions,second.actions);assert.notDeepEqual(first.actions,third.actions);assert.equal(first.result.growthEligible,false);
});
test('missing starts never invents named dispatch; actual touch keys are bounded',async()=>{
 const h=harness([]);const result=await runProgram(h.port,{...DEFAULT_PROGRAM,openingMs:1000,playMs:1000,longMs:1000,settleMs:0});
 assert.deepEqual(h.events.filter(e=>e.kind==='begin').map(e=>e.start),[null,null]);assert.deepEqual(result.phaseMarks.map(p=>p.kind),['opening','play','long']);
 assert.deepEqual(touchKeys({buttons:[{key:'KeyZ'},{key:'Space'},{key:'arbitrary()'},{key:'KeyZ'}]}),['KeyZ','Space']);
});
